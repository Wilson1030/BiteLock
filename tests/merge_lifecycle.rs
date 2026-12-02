use serde_json::{json, Value};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use tempfile::TempDir;

const BITELOCK_BIN: &str = env!("CARGO_BIN_EXE_bitelock");

const MOCK_SRC: &str = r#"
use std::env;
use std::fs;
use std::path::Path;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("");
    match mode {
        "worker-write" => {
            let tid = env::var("BITELOCK_TASK_ID").unwrap();
            match tid.as_str() {
                "T01" => {
                    fs::create_dir_all("src").unwrap();
                    fs::write("src/a.rs", "pub fn alpha() -> i32 { 10 }\n").unwrap();
                }
                "T02" => {
                    fs::create_dir_all("src").unwrap();
                    fs::write("src/b.rs", "pub fn beta() -> i32 { 20 }\n").unwrap();
                }
                "T03" => {
                    fs::create_dir_all("src").unwrap();
                    fs::write("src/a.rs", "pub fn alpha_conflict() -> i32 { 30 }\n").unwrap();
                }
                "T04" => {
                    // Deletes a tracked file
                    if Path::new("src/obsolete.rs").exists() {
                        fs::remove_file("src/obsolete.rs").unwrap();
                    }
                }
                _ => {
                    fs::create_dir_all("src").unwrap();
                    fs::write(format!("src/{tid}.rs"), "pub fn gen() -> i32 { 1 }\n").unwrap();
                }
            }
        }
        "check-ok" => {
            if let Some(marker) = args.get(1) {
                let p = Path::new(marker);
                if let Some(parent) = p.parent() {
                    fs::create_dir_all(parent).unwrap();
                }
                let prev = fs::read_to_string(p).unwrap_or_default();
                fs::write(p, format!("{prev}ran\n")).unwrap();
            }
        }
        "check-reject-combined" => {
            // Passes when only one of src/a.rs (10) or src/b.rs (20) was updated, fails when both are updated.
            let a = fs::read_to_string("src/a.rs").unwrap_or_default();
            let b = fs::read_to_string("src/b.rs").unwrap_or_default();
            if a.contains("10") && b.contains("20") {
                eprintln!("combined integration incompatibility between alpha and beta");
                std::process::exit(7);
            }
        }
        _ => panic!("unknown mock mode: {mode}"),
    }
}
"#;

fn mock_exe() -> &'static Path {
    static BIN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    &BIN.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("merge_mock.rs");
        let exe = dir
            .path()
            .join(format!("merge_mock{}", env::consts::EXE_SUFFIX));
        fs::write(&src, MOCK_SRC).unwrap();
        let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let out = Command::new(rustc)
            .args(["--crate-name", "merge_mock", "--edition=2021"])
            .arg(&src)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "failed to compile merge mock: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        (dir, exe)
    })
    .1
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: stdout={} stderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn run_bitelock(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let bin_dir = Path::new(BITELOCK_BIN).parent().unwrap();
    let old_path = env::var_os("PATH").unwrap_or_default();
    let mut joined = vec![bin_dir.to_path_buf()];
    joined.extend(env::split_paths(&old_path));
    let new_path = env::join_paths(joined).unwrap();

    let out = Command::new(BITELOCK_BIN)
        .current_dir(dir)
        .args(args)
        .env("PATH", new_path)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn common_git_dir(repo: &Path) -> PathBuf {
    let raw = git(repo, &["rev-parse", "--git-common-dir"]);
    let p = PathBuf::from(raw.trim());
    if p.is_absolute() {
        p
    } else {
        repo.join(p)
    }
}

fn commit_all(dir: &Path, msg: &str) -> String {
    git(dir, &["add", "-A"]);
    // Commit without triggering pre-commit hook on setup commits (before receipt exists).
    git(dir, &["commit", "--no-verify", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"]).trim().to_string()
}

fn init_base_repo(check_args: Value) -> TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "bitelock-test"]);
    git(dir, &["config", "user.email", "test@bitelock.local"]);

    let (c, out, err) = run_bitelock(dir, &["init"]);
    assert_eq!(c, 0, "init failed: {out}\n{err}");

    // Replace init's placeholder templates in .project/ with populated SPEC.md & PROGRESS.md
    // while keeping .bitelock/, .gitignore, and .git/hooks/pre-commit installed by `init`.
    for stale in ["00_PRD.md", "01_VERIFY_SPEC.md", "02_PROGRESS.md"] {
        let p = dir.join(".project").join(stale);
        if p.exists() {
            fs::remove_file(p).unwrap();
        }
    }

    let mock = mock_exe().to_string_lossy().into_owned();
    fs::create_dir_all(dir.join(".project/tasks")).unwrap();
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/a.rs"), "pub fn alpha() -> i32 { 0 }\n").unwrap();
    fs::write(dir.join("src/b.rs"), "pub fn beta() -> i32 { 0 }\n").unwrap();
    fs::write(dir.join("src/obsolete.rs"), "pub fn old() {}\n").unwrap();

    fs::write(
        dir.join(".project/SPEC.md"),
        "# Merge Fixture\n\n## Goal\nVerify merge lifecycle.\n\n## Scope\nIn-scope merge test.\n\n## Acceptance Criteria\n- cargo test passes.\n",
    )
    .unwrap();
    fs::write(
        dir.join(".project/PROGRESS.md"),
        "# Progress\n\n[PROOF-OF-BITE]\n- Claim: fixture verified.\n- Command: `mock check`\n- Exit Code: `0`\n- Observed: `fixture checks passed.`\n- Unverified: `none.`\n",
    )
    .unwrap();
    fs::write(
        dir.join(".bitelock/runners.json"),
        json!({
            "version": "0.2",
            "routing_mode": "user_locked",
            "default_worker": "w",
            "max_parallel_workers": 2,
            "max_self_heal_retries": 0,
            "runners": [{
                "id": "w",
                "cmd": mock,
                "args": ["worker-write"],
                "tier": "standard",
                "capabilities": ["worker"],
                "write_access": true,
                "allow_orchestrator_select": false
            }]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        dir.join(".project/RISK_POLICY.json"),
        json!({
            "checks": [{
                "name": "c",
                "cmd": mock,
                "args": check_args
            }]
        })
        .to_string(),
    )
    .unwrap();

    commit_all(dir, "base");
    tmp
}

fn find_task_record_path(repo: &Path, task_id: &str) -> PathBuf {
    let runs_root = common_git_dir(repo).join("bitelock/runs");
    let mut found = Vec::new();
    for run_entry in fs::read_dir(&runs_root).unwrap() {
        let p = run_entry.unwrap().path().join(format!("{task_id}.json"));
        if p.is_file() {
            found.push(p);
        }
    }
    assert_eq!(found.len(), 1, "expected 1 binding for {task_id}, got {found:?}");
    found.pop().unwrap()
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn write_json(path: &Path, val: &Value) {
    fs::write(path, serde_json::to_string_pretty(val).unwrap()).unwrap();
}

#[test]
fn merge_cli_validation_and_prepublication_rejections_leave_base_untouched() {
    // 1. CLI selector errors (missing or both or invalid task ID) -> exit 2
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        assert_eq!(run_bitelock(d, &["merge"]).0, 2);
        assert_eq!(run_bitelock(d, &["merge", "--all", "--task", "T01"]).0, 2);
        assert_eq!(run_bitelock(d, &["merge", "--task", "bad"]).0, 2);
        // Empty ready selection -> exit 1
        assert_eq!(run_bitelock(d, &["merge", "--all"]).0, 1);
        assert_eq!(run_bitelock(d, &["merge", "--task", "T99"]).0, 1);
    }

    // 2. Moved destination base rejected (base untouched)
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        commit_all(d, "add T01");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        fs::write(d.join("README.tmp"), "moved base\n").unwrap();
        let moved_oid = commit_all(d, "move base");

        let (code, _, err) = run_bitelock(d, &["merge", "--all"]);
        assert_eq!(code, 1, "{err}");
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), moved_oid);

        let (doc_code, doc_out, _) = run_bitelock(d, &["doctor", "--format", "json"]);
        assert_eq!(doc_code, 1);
        let doc_json: Value = serde_json::from_str(&doc_out).unwrap();
        assert!(doc_json["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["rule_id"] == "doctor.run.stale_record"));
    }

    // 3. Tampered worker ref or dirty candidate worktree rejected (base untouched)
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        let base_oid = commit_all(d, "add T01");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        let wt = d.join(".bitelock/worktrees/T01");
        // Dirty candidate worktree
        fs::write(wt.join("src/a.rs"), "pub fn alpha() -> i32 { 999 }\n").unwrap();
        assert_eq!(run_bitelock(d, &["merge", "--task", "T01"]).0, 1);
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), base_oid);

        // Restore clean worktree, then tamper worker ref to base_oid
        git(&wt, &["checkout", "--", "src/a.rs"]);
        let rec_path = find_task_record_path(d, "T01");
        let rec = read_json(&rec_path);
        let worker_ref = rec["worker_ref"].as_str().unwrap().to_string();
        git(d, &["update-ref", &worker_ref, &base_oid]);
        assert_eq!(run_bitelock(d, &["merge", "--task", "T01"]).0, 1);
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), base_oid);
    }

    // 4. Missing/malformed/mismatched receipt rejected (base untouched)
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        let base_oid = commit_all(d, "add T01");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        let rec_path = find_task_record_path(d, "T01");
        let orig = read_json(&rec_path);

        // Missing receipt
        let mut missing = orig.clone();
        missing["receipt_bytes"] = Value::Null;
        missing["receipt_sha256"] = Value::Null;
        write_json(&rec_path, &missing);
        assert_eq!(run_bitelock(d, &["merge", "--task", "T01"]).0, 1);
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), base_oid);

        // Malformed receipt JSON
        let mut malformed = orig.clone();
        malformed["receipt_bytes"] = json!("{not json");
        write_json(&rec_path, &malformed);
        assert_eq!(run_bitelock(d, &["merge", "--task", "T01"]).0, 1);
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), base_oid);

        // Mismatched receipt field
        let mut mismatched = orig;
        let mut parsed_rec: Value =
            serde_json::from_str(mismatched["receipt_bytes"].as_str().unwrap()).unwrap();
        parsed_rec["checks_passed"] = json!(["other"]);
        mismatched["receipt_bytes"] = json!(parsed_rec.to_string());
        write_json(&rec_path, &mismatched);
        assert_eq!(run_bitelock(d, &["merge", "--task", "T01"]).0, 1);
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), base_oid);
    }

    // 5. Changed effective policy rejected (base untouched)
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        let base_oid = commit_all(d, "add T01");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        // Change policy check_names/digest in binding vs current base policy
        let rec_path = find_task_record_path(d, "T01");
        let mut drifted = read_json(&rec_path);
        drifted["policy_sha256"] = json!("0".repeat(64));
        write_json(&rec_path, &drifted);
        assert_eq!(run_bitelock(d, &["merge", "--task", "T01"]).0, 1);
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), base_oid);

        // Also test untracked higher-precedence .bitelock/RISK_POLICY.json shadow
        let shadow_dir = d.join(".bitelock");
        fs::write(
            shadow_dir.join("RISK_POLICY.json"),
            json!({"checks": [{"name": "c", "cmd": mock_exe(), "args": ["check-ok"]}]}).to_string(),
        )
        .unwrap();
        assert_eq!(run_bitelock(d, &["merge", "--task", "T01"]).0, 1);
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), base_oid);
    }

    // 6. Overlapping scope rejected (base untouched) & mixed-base rejected
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        let base_oid = commit_all(d, "add T01");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        // Disable T01 opt-in in working tree? No, dispatch T03 alone by removing T01 frontmatter would move base.
        // Instead clone T01 record as T03 in another run with overlapping scope_files ["src/a.rs"] and same base_oid
        // by dispatching T03 with a separate task after temporarily opting out? Wait: let's test real dispatch of T03
        // by creating a second task worktree via dispatch on a new repo or duplicating a valid record + worktree:
        let runs_root = common_git_dir(d).join("bitelock/runs");
        let r1 = fs::read_dir(&runs_root).unwrap().next().unwrap().unwrap().path();
        let rec1 = read_json(&r1.join("T01.json"));
        let wt3 = d.join(".bitelock/worktrees/T03");
        let run2 = runs_root.join("run-overlap-2");
        fs::create_dir_all(&run2).unwrap();
        let ref3 = "refs/heads/bitelock/run-overlap-2/T03";
        git(
            d,
            &[
                "worktree",
                "add",
                "-b",
                "bitelock/run-overlap-2/T03",
                wt3.to_str().unwrap(),
                rec1["candidate_oid"].as_str().unwrap(),
            ],
        );
        let mut rec3 = rec1;
        rec3["run_id"] = json!("run-overlap-2");
        rec3["task_id"] = json!("T03");
        rec3["worker_ref"] = json!(ref3);
        rec3["worktree_path"] = json!(".bitelock/worktrees/T03");
        rec3["scope_files"] = json!(["SRC/a.rs"]); // case-folded overlap!
        write_json(&run2.join("T03.json"), &rec3);

        let (code, _, err) = run_bitelock(d, &["merge", "--all"]);
        assert_eq!(code, 1, "{err}");
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), base_oid);
    }

    // 7. Mixed-base records rejected (base untouched)
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        commit_all(d, "add T01");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        // Disable T01 opt-in, advance base, and dispatch T02 from the new base
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: false\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        fs::write(
            d.join(".project/tasks/T02.md"),
            "---\ndispatch: true\nscope_files: [\"src/b.rs\"]\n---\n# T02\n",
        )
        .unwrap();
        let moved_base = commit_all(d, "add T02 on newer base");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        let (code, _, err) = run_bitelock(d, &["merge", "--all"]);
        assert_eq!(code, 1, "{err}");
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), moved_base);
    }
}

#[test]
fn two_disjoint_tasks_merge_with_combined_verification_and_clean_state() {
    let marker_dir = tempfile::tempdir().unwrap();
    let marker = marker_dir.path().join("checks.txt");
    let tmp = init_base_repo(json!(["check-ok", marker]));
    let d = tmp.path();

    fs::write(
        d.join(".project/tasks/T01.md"),
        "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# Alpha\n",
    )
    .unwrap();
    fs::write(
        d.join(".project/tasks/T02.md"),
        "---\ndispatch: true\nscope_files: [\"src/b.rs\"]\n---\n# Beta\n",
    )
    .unwrap();
    fs::write(
        d.join(".project/tasks/T04.md"),
        "---\ndispatch: true\nscope_files: [\"src/obsolete.rs\"]\n---\n# DeleteObsolete\n",
    )
    .unwrap();
    let base_oid = commit_all(d, "add tasks");

    let (d_code, d_out, d_err) = run_bitelock(d, &["dispatch"]);
    assert_eq!(d_code, 0, "{d_out}\n{d_err}");

    let c1 = read_json(&find_task_record_path(d, "T01"))["candidate_oid"]
        .as_str()
        .unwrap()
        .to_string();
    let c2 = read_json(&find_task_record_path(d, "T02"))["candidate_oid"]
        .as_str()
        .unwrap()
        .to_string();
    let c4 = read_json(&find_task_record_path(d, "T04"))["candidate_oid"]
        .as_str()
        .unwrap()
        .to_string();

    // Clear check marker before merge so we prove combined verification executed.
    let _ = fs::remove_file(&marker);

    let (m_code, m_out, m_err) = run_bitelock(d, &["merge", "--all"]);
    assert_eq!(m_code, 0, "{m_out}\n{m_err}");
    assert!(marker.exists(), "combined check must run during merge");

    let integ_oid = git(d, &["rev-parse", "HEAD"]).trim().to_string();
    assert_ne!(integ_oid, base_oid);
    assert!(m_out.contains(&integ_oid), "{m_out}");

    // Verify expected bytes and deletion on main (normalize CRLF if host git uses core.autocrlf)
    assert_eq!(
        fs::read_to_string(d.join("src/a.rs")).unwrap().replace("\r\n", "\n"),
        "pub fn alpha() -> i32 { 10 }\n"
    );
    assert_eq!(
        fs::read_to_string(d.join("src/b.rs")).unwrap().replace("\r\n", "\n"),
        "pub fn beta() -> i32 { 20 }\n"
    );
    assert_eq!(
        git(d, &["cat-file", "blob", &format!("{integ_oid}:src/a.rs")]),
        "pub fn alpha() -> i32 { 10 }\n"
    );
    assert_eq!(
        git(d, &["cat-file", "blob", &format!("{integ_oid}:src/b.rs")]),
        "pub fn beta() -> i32 { 20 }\n"
    );
    assert!(!d.join("src/obsolete.rs").exists());

    // Verify ancestry: base_oid + all 3 candidates
    let parents_line = git(d, &["rev-list", "--parents", "-n", "1", &integ_oid]);
    let tokens: Vec<&str> = parents_line.split_whitespace().collect();
    assert_eq!(
        tokens,
        vec![integ_oid.as_str(), base_oid.as_str(), c1.as_str(), c2.as_str(), c4.as_str()]
    );

    // Zero owned orphan worktrees or bitelock refs
    for tid in ["T01", "T02", "T04"] {
        assert!(!d.join(".bitelock/worktrees").join(tid).exists());
        let r = read_json(&find_task_record_path(d, tid));
        assert_eq!(r["state"], "MERGED");
        assert_eq!(r["integration_oid"], integ_oid);
        assert_eq!(r["selected_task_ids"], json!(["T01", "T02", "T04"]));
    }
    let refs = git(d, &["for-each-ref", "refs/heads/bitelock/"]);
    assert!(refs.trim().is_empty(), "leftover bitelock refs: {refs}");
    let wt_list = git(d, &["worktree", "list"]);
    assert!(!wt_list.contains(".bitelock"), "leftover worktree: {wt_list}");

    // Doctor reports clean PASS
    let (doc_code, doc_out, doc_err) = run_bitelock(d, &["doctor"]);
    assert_eq!(doc_code, 0, "{doc_out}\n{doc_err}");
}

#[test]
fn combined_integration_check_failure_leaves_base_untouched() {
    let tmp = init_base_repo(json!(["check-reject-combined"]));
    let d = tmp.path();

    fs::write(
        d.join(".project/tasks/T01.md"),
        "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# Alpha\n",
    )
    .unwrap();
    fs::write(
        d.join(".project/tasks/T02.md"),
        "---\ndispatch: true\nscope_files: [\"src/b.rs\"]\n---\n# Beta\n",
    )
    .unwrap();
    let base_oid = commit_all(d, "add tasks");

    // Both individual candidates pass check-reject-combined in isolation!
    let (d_code, d_out, d_err) = run_bitelock(d, &["dispatch"]);
    assert_eq!(d_code, 0, "{d_out}\n{d_err}");

    // Combined merge fails check-reject-combined -> base untouched, scratch removed, ready worktrees preserved
    let (m_code, m_out, m_err) = run_bitelock(d, &["merge", "--all"]);
    assert_eq!(m_code, 1, "{m_out}\n{m_err}");
    assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), base_oid);
    assert_eq!(
        fs::read_to_string(d.join("src/a.rs")).unwrap(),
        "pub fn alpha() -> i32 { 0 }\n"
    );
    assert_eq!(
        fs::read_to_string(d.join("src/b.rs")).unwrap(),
        "pub fn beta() -> i32 { 0 }\n"
    );
    assert!(d.join(".bitelock/worktrees/T01").exists());
    assert!(d.join(".bitelock/worktrees/T02").exists());
    let wt_list = git(d, &["worktree", "list"]);
    assert!(!wt_list.contains("_merge-"), "leftover scratch worktree: {wt_list}");
}

#[cfg(windows)]
fn inject_worktree_cleanup_block(wt: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(wt.join("src/a.rs"))
        .unwrap()
}

#[cfg(unix)]
struct UnixPermsGuard(PathBuf, fs::Permissions);

#[cfg(unix)]
impl Drop for UnixPermsGuard {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, self.1.clone());
    }
}

#[cfg(unix)]
fn inject_worktree_cleanup_block(wt: &Path) -> UnixPermsGuard {
    use std::os::unix::fs::PermissionsExt;
    let src_dir = wt.join("src");
    let orig = fs::metadata(&src_dir).unwrap().permissions();
    fs::set_permissions(&src_dir, fs::Permissions::from_mode(0o555)).unwrap();
    UnixPermsGuard(src_dir, orig)
}

#[test]
fn cleanup_pending_and_doctor_fix_recovery_preserves_unrelated_worktree() {
    let tmp = init_base_repo(json!(["check-ok"]));
    let d = tmp.path();

    // Create an unrelated Git worktree outside .bitelock/worktrees/
    let unrelated_parent = tempfile::tempdir().unwrap();
    let unrelated_wt = unrelated_parent.path().join("unrelated-wt");
    git(
        d,
        &[
            "worktree",
            "add",
            "-b",
            "unrelated-branch",
            unrelated_wt.to_str().unwrap(),
            "HEAD",
        ],
    );
    fs::write(unrelated_wt.join("keep.txt"), "do not touch\n").unwrap();

    fs::write(
        d.join(".project/tasks/T01.md"),
        "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
    )
    .unwrap();
    commit_all(d, "add T01");
    assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

    let wt = d.join(".bitelock/worktrees/T01");
    let lock_guard = inject_worktree_cleanup_block(&wt);

    let (m_code, m_out, m_err) = run_bitelock(d, &["merge", "--task", "T01"]);
    assert_eq!(m_code, 1, "expected cleanup failure block: {m_out}\n{m_err}");
    assert!(m_out.contains("CLEANUP_PENDING"), "{m_out}");

    let integ_oid = git(d, &["rev-parse", "HEAD"]).trim().to_string();
    assert!(m_out.contains(&integ_oid), "{m_out}");

    let rec_path = find_task_record_path(d, "T01");
    let rec = read_json(&rec_path);
    assert_eq!(rec["state"], "CLEANUP_PENDING");
    assert_eq!(rec["integration_oid"], integ_oid);

    // Doctor reports CLEANUP_PENDING with task, path, ref, and reason
    let (doc_code, doc_out, _) = run_bitelock(d, &["doctor", "--format", "json"]);
    assert_eq!(doc_code, 1, "{doc_out}");
    let doc_json: Value = serde_json::from_str(&doc_out).unwrap();
    let cp = doc_json["violations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["rule_id"] == "doctor.run.cleanup_pending")
        .expect("expected doctor.run.cleanup_pending violation");
    let reason = cp["reason"].as_str().unwrap();
    assert!(reason.contains("T01"), "{reason}");
    assert!(reason.contains(".bitelock/worktrees/T01"), "{reason}");
    assert!(reason.contains("refs/heads/bitelock/"), "{reason}");

    // Release cleanup blocker and run doctor --fix
    drop(lock_guard);
    let (fix_code, fix_out, fix_err) = run_bitelock(d, &["doctor", "--fix"]);
    assert_eq!(fix_code, 0, "{fix_out}\n{fix_err}");

    // Verify no second merge occurred and cleanup completed
    assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), integ_oid);
    assert!(!wt.exists());
    assert_eq!(read_json(&rec_path)["state"], "MERGED");
    assert!(git(d, &["for-each-ref", "refs/heads/bitelock/"]).trim().is_empty());

    // Unrelated Git worktree must remain completely untouched
    assert!(unrelated_wt.exists());
    assert_eq!(
        fs::read_to_string(unrelated_wt.join("keep.txt")).unwrap(),
        "do not touch\n"
    );
    let wt_list = git(d, &["worktree", "list"]);
    assert!(wt_list.contains("unrelated-branch"), "{wt_list}");
}

// CHANGED: Reproduce the locked managed scratch fixture from T14 verification.
#[test]
fn doctor_fix_preserves_git_locked_managed_scratch() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-b", "main"]);
    git(
        d,
        &[
            "-c",
            "user.name=bitelock-test",
            "-c",
            "user.email=test@bitelock.local",
            "commit",
            "--allow-empty",
            "-m",
            "base",
        ],
    );
    let (code, out, err) = run_bitelock(d, &["init"]);
    assert_eq!(code, 0, "{out}\n{err}");

    let rel = ".bitelock/worktrees/_merge-locked";
    let scratch = d.join(rel);
    let branch = "refs/heads/bitelock/merge-locked";
    git(d, &["worktree", "add", "-b", "bitelock/merge-locked", rel]);
    let before = git(d, &["rev-parse", "--verify", branch]);
    git(d, &["worktree", "lock", "--reason", "T14 verifier hold", rel]);
    let sentinel = scratch.join("untracked.txt");
    fs::write(&sentinel, b"keep this untracked file\n").unwrap();

    let (code, out, err) = run_bitelock(d, &["doctor", "--fix", "--format", "json"]);

    assert!(scratch.is_dir(), "locked scratch was removed: {out}\n{err}");
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep this untracked file\n");
    assert_eq!(git(d, &["rev-parse", "--verify", branch]), before);
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(code, 1, "{out}\n{err}");
    assert!(
        report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|violation| {
                violation["rule_id"] == "doctor.merge.scratch_leftover" && violation["file"] == rel
            }),
        "{out}"
    );
}

#[test]
fn merge_retry_on_cleanup_pending_and_doctor_refusals() {
    // 1. Interrupted publication + leftover scratch worktree -> doctor reports & doctor --fix reconciles without re-merge
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        let base_oid = commit_all(d, "add T01");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        let rec_path = find_task_record_path(d, "T01");
        let orig = read_json(&rec_path);
        let cand_oid = orig["candidate_oid"].as_str().unwrap().to_string();

        // Simulate a published merge commit + leftover scratch worktree where record stayed READY_TO_MERGE with integration_oid set
        let scratch = d.join(".bitelock/worktrees/_merge-crash");
        git(
            d,
            &[
                "worktree",
                "add",
                "-b",
                "bitelock/merge-crash",
                scratch.to_str().unwrap(),
                &base_oid,
            ],
        );
        git(&scratch, &["merge", "--no-ff", "--no-verify", "-m", "crash pub", &cand_oid]);
        let integ_oid = git(&scratch, &["rev-parse", "HEAD"]).trim().to_string();
        git(d, &["merge", "--ff-only", &integ_oid]);

        let mut interrupted = orig;
        interrupted["integration_oid"] = json!(integ_oid);
        interrupted["selected_task_ids"] = json!(["T01"]);
        write_json(&rec_path, &interrupted);

        let (doc_code, doc_out, _) = run_bitelock(d, &["doctor", "--format", "json"]);
        assert_eq!(doc_code, 1, "{doc_out}");
        let v_rules: Vec<String> = serde_json::from_str::<Value>(&doc_out).unwrap()["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["rule_id"].as_str().unwrap().to_string())
            .collect();
        assert!(v_rules.contains(&"doctor.run.interrupted_publication".to_string()));
        assert!(v_rules.contains(&"doctor.merge.scratch_leftover".to_string()));

        let (fix_code, fix_out, fix_err) = run_bitelock(d, &["doctor", "--fix"]);
        assert_eq!(fix_code, 0, "{fix_out}\n{fix_err}");
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), integ_oid);
        assert!(!scratch.exists());
        assert!(!d.join(".bitelock/worktrees/T01").exists());
        assert_eq!(read_json(&rec_path)["state"], "MERGED");
    }

    // 2. Retry `bitelock merge` on CLEANUP_PENDING completes cleanup without re-merging
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        commit_all(d, "add T01");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        let wt = d.join(".bitelock/worktrees/T01");
        let lock_guard = inject_worktree_cleanup_block(&wt);
        assert_eq!(run_bitelock(d, &["merge", "--task", "T01"]).0, 1);
        let integ_oid = git(d, &["rev-parse", "HEAD"]).trim().to_string();
        drop(lock_guard);

        let (retry_code, retry_out, retry_err) = run_bitelock(d, &["merge", "--task", "T01"]);
        assert_eq!(retry_code, 0, "{retry_out}\n{retry_err}");
        assert_eq!(git(d, &["rev-parse", "HEAD"]).trim(), integ_oid);
        assert!(!wt.exists());
        assert_eq!(read_json(&find_task_record_path(d, "T01"))["state"], "MERGED");
    }

    // 3. doctor --fix refuses unknown worktree, dirty outside owned paths, replaced worktree, and ambiguous state
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        commit_all(d, "add T01");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        let wt = d.join(".bitelock/worktrees/T01");
        let lock_guard = inject_worktree_cleanup_block(&wt);
        assert_eq!(run_bitelock(d, &["merge", "--task", "T01"]).0, 1);
        drop(lock_guard);

        // Dirty outside owned paths in CLEANUP_PENDING worktree -> doctor --fix must refuse
        fs::write(wt.join("src/b.rs"), "dirty outside owned scope\n").unwrap();
        let unknown_dir = d.join(".bitelock/worktrees/unknown_orphan");
        fs::create_dir_all(&unknown_dir).unwrap();
        fs::write(unknown_dir.join("notes.txt"), "keep").unwrap();

        let (fix_code, fix_out, _) = run_bitelock(d, &["doctor", "--fix", "--format", "json"]);
        assert_eq!(fix_code, 1, "{fix_out}");
        assert!(wt.exists(), "dirty outside owned worktree must be preserved");
        assert!(unknown_dir.exists(), "unknown worktree must be preserved");
        assert_eq!(
            read_json(&find_task_record_path(d, "T01"))["state"],
            "CLEANUP_PENDING"
        );
    }

    // 4. doctor --fix refuses replaced worktree and ambiguous records
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        commit_all(d, "add T01");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        let rec_path = find_task_record_path(d, "T01");
        let mut orig = read_json(&rec_path);
        // Move base so T01 becomes stale, and replace .bitelock/worktrees/T01 with an independent git repo
        fs::write(d.join("move.txt"), "x").unwrap();
        commit_all(d, "move base");
        let wt = d.join(".bitelock/worktrees/T01");
        git(d, &["worktree", "remove", "--force", wt.to_str().unwrap()]);
        fs::create_dir_all(&wt).unwrap();
        git(&wt, &["init", "-b", "main"]);
        fs::write(wt.join("independent.txt"), "keep me").unwrap();

        let (fix_code, fix_out, _) = run_bitelock(d, &["doctor", "--fix", "--format", "json"]);
        assert_eq!(fix_code, 1, "{fix_out}");
        assert!(wt.join("independent.txt").exists(), "replaced repo must not be deleted");

        // Also test ambiguous records (two READY_TO_MERGE records for T01)
        let runs_root = common_git_dir(d).join("bitelock/runs");
        let dup_dir = runs_root.join("run-dup-ambiguous");
        fs::create_dir_all(&dup_dir).unwrap();
        orig["run_id"] = json!("run-dup-ambiguous");
        orig["worker_ref"] = json!("refs/heads/bitelock/run-dup-ambiguous/T01");
        write_json(&dup_dir.join("T01.json"), &orig);

        let (amb_code, amb_out, _) = run_bitelock(d, &["doctor", "--fix", "--format", "json"]);
        assert_eq!(amb_code, 1, "{amb_out}");
        assert!(amb_out.contains("doctor.run.ambiguous"), "{amb_out}");
    }

    // 5. doctor --fix refuses active index.lock inside an owned worktree
    {
        let tmp = init_base_repo(json!(["check-ok"]));
        let d = tmp.path();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
        )
        .unwrap();
        commit_all(d, "add T01");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

        // Move base so T01 becomes stale, then place index.lock in its worktree git dir
        fs::write(d.join("advance.txt"), "1").unwrap();
        commit_all(d, "advance base");
        let wt = d.join(".bitelock/worktrees/T01");
        let wt_git_dir = PathBuf::from(git(&wt, &["rev-parse", "--git-dir"]).trim());
        fs::write(wt_git_dir.join("index.lock"), b"busy").unwrap();

        let (fix_code, fix_out, _) = run_bitelock(d, &["doctor", "--fix", "--format", "json"]);
        assert_eq!(fix_code, 1, "{fix_out}");
        assert!(fix_out.contains("doctor.worktree.active"), "{fix_out}");
        assert!(wt.exists(), "active worktree with index.lock must not be removed");
    }
}

#[test] // CHANGED
fn doctor_checks_dirty_residue_with_stale_gitfile() {
    let tmp = init_base_repo(json!(["check-ok"]));
    let d = tmp.path();
    fs::write(
        d.join(".project/tasks/T01.md"),
        "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# T01\n",
    )
    .unwrap();
    commit_all(d, "add T01");
    assert_eq!(run_bitelock(d, &["dispatch"]).0, 0);

    let wt = d.join(".bitelock/worktrees/T01");
    let gitfile = wt.join(".git");
    let gitfile_bytes = fs::read(&gitfile).unwrap();
    let b_path = wt.join("src/b.rs");
    let clean_b = fs::read(&b_path).unwrap();
    let admin = PathBuf::from(git(&wt, &["rev-parse", "--absolute-git-dir"]).trim());
    let lock_guard = inject_worktree_cleanup_block(&wt);
    let (code, out, err) = run_bitelock(d, &["merge", "--task", "T01"]);
    assert_eq!(code, 1, "{out}\n{err}");
    drop(lock_guard);
    let record = find_task_record_path(d, "T01");
    assert_eq!(read_json(&record)["state"], "CLEANUP_PENDING");

    // Reproduce the residue where Git removed registration but left the gitfile.
    if admin.exists() {
        fs::remove_dir_all(admin).unwrap();
    }
    fs::write(&gitfile, gitfile_bytes).unwrap();
    let dirty_b = b"dirty outside owned scope\n";
    fs::write(&b_path, dirty_b).unwrap();

    let (code, out, err) = run_bitelock(d, &["doctor", "--fix", "--format", "json"]);
    assert_eq!(fs::read(&b_path).ok().as_deref(), Some(dirty_b.as_slice()));
    assert_eq!(code, 1, "{out}\n{err}");
    assert!(out.contains("dirty change outside owned paths"), "{out}");
    assert_eq!(read_json(&record)["state"], "CLEANUP_PENDING");

    fs::write(&b_path, clean_b).unwrap();
    let (code, out, err) = run_bitelock(d, &["doctor", "--fix", "--format", "json"]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(!wt.exists());
    assert_eq!(read_json(&record)["state"], "MERGED");
}
