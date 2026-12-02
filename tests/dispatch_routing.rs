use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use tempfile::TempDir;

const BITELOCK_BIN: &str = env!("CARGO_BIN_EXE_bitelock");

const MOCK_SRC: &str = r#"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant}; // CHANGED

fn heartbeat(path: &Path) {
    let mut f = OpenOptions::new().create(true).append(true).open(path).unwrap();
    loop {
        let _ = f.write_all(b".");
        let _ = f.flush();
        thread::sleep(Duration::from_millis(15));
    }
}

// CHANGED: Each registration updates the high-water mark before releasing the lock.
struct ConcurrencyState {
    active: usize,
    max_active: usize,
    completed: usize,
}

struct ConcurrencyLock<'a>(&'a Path);

impl Drop for ConcurrencyLock<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_dir(self.0);
    }
}

fn concurrency_state(
    dir: &Path,
    update: impl FnOnce(&mut ConcurrencyState) -> bool,
) -> ConcurrencyState {
    let lock_path = dir.join("state.lock");
    let deadline = Instant::now() + Duration::from_secs(5);
    let _lock = loop {
        match fs::create_dir(&lock_path) {
            Ok(()) => break ConcurrencyLock(&lock_path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                assert!(Instant::now() < deadline, "timed out acquiring concurrency state lock");
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!("failed to acquire concurrency state lock: {err}"),
        }
    };
    let state_path = dir.join("state.json");
    let text = fs::read_to_string(&state_path).unwrap();
    // The standalone mock only reads the fixed format written by this fixture.
    let mut fields = text.trim_matches(['{', '}']).split(", ");
    let mut read_count = |key| {
        let (name, value) = fields.next().unwrap().split_once(": ").unwrap();
        assert_eq!(name, key);
        value.parse::<usize>().unwrap()
    };
    let mut state = ConcurrencyState {
        active: read_count("\"active\""),
        max_active: read_count("\"max_active\""),
        completed: read_count("\"completed\""),
    };
    if update(&mut state) {
        let next = dir.join("state.next");
        fs::write(
            &next,
            format!(
                "{{\"active\": {}, \"max_active\": {}, \"completed\": {}}}",
                state.active, state.max_active, state.completed,
            ),
        )
        .unwrap();
        fs::rename(next, state_path).unwrap();
    }
    state
}

fn concurrent_worker(dir: &Path) -> io::Result<()> {
    let tid = env::var("BITELOCK_TASK_ID").unwrap();
    let mut state = concurrency_state(dir, |state| {
        state.active += 1;
        state.max_active = state.max_active.max(state.active);
        true
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while state.max_active < 2 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
        state = concurrency_state(dir, |_| false);
    }
    let result = if state.max_active >= 2 {
        thread::sleep(Duration::from_millis(350));
        let file = match tid.as_str() {
            "T01" => "src/t01.rs",
            "T02" => "src/t02.rs",
            _ => "src/t03.rs",
        };
        fs::create_dir_all("src")
            .and_then(|()| fs::write(file, format!("pub fn f_{tid}() -> i32 {{ 1 }}\n")))
    } else {
        Err(io::Error::other(format!("no concurrent peer for {tid}")))
    };
    concurrency_state(dir, |state| {
        state.active -= 1;
        state.completed += usize::from(result.is_ok());
        true
    });
    result
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("");
    match mode {
        "heartbeat" => {
            heartbeat(Path::new(&args[1]));
        }
        "argv" => {
            let log_path = Path::new(&args[1]);
            let payload = serde_args(&args[2..]);
            fs::write(log_path, payload).unwrap();
            let target = env::var("MOCK_TARGET_FILE").unwrap_or_else(|_| "src/a.rs".to_string());
            if let Some(parent) = Path::new(&target).parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&target, "pub fn ok() -> i32 { 42 }\n").unwrap();
        }
        "check-argv" => {
            let log_path = Path::new(&args[1]);
            fs::write(log_path, serde_args(&args[2..])).unwrap();
        }
        "scout" => {
            assert!(!Path::new(".git").exists());
            assert!(!Path::new(".project").exists());
            assert_eq!(fs::read_to_string("input.txt").unwrap(), "committed\n");
            let sub = args.get(1).map(String::as_str).unwrap_or("ok");
            match sub {
                "ok" => print!("brief from committed input"),
                "oversize" => print!("{}", "a".repeat(1024)),
                "blank" => print!("  \n\t "),
                "invalid" => io::stdout().write_all(&[0xff]).unwrap(),
                "mutate" => {
                    let file = fs::write("input.txt", "mutated");
                    let dir = fs::create_dir("extra_dir");
                    if file.is_err() && dir.is_err() {
                        eprintln!("mutation denied by OS");
                        std::process::exit(1);
                    }
                    print!("attempted mutation");
                }
                _ => std::process::exit(9),
            }
        }
        "concurrent" => concurrent_worker(Path::new(&args[1])).unwrap(), // CHANGED
        "check-with-child" => {
            let marker = Path::new(&args[1]);
            let st = Command::new(env::current_exe().unwrap())
                .args(["write-marker", marker.to_str().unwrap()])
                .status()
                .unwrap();
            assert!(st.success());
        }
        "write-marker" => {
            fs::write(&args[1], b"checked").unwrap();
        }
        "timeout-descendant" => {
            let hb = Path::new(&args[1]);
            let _child = Command::new(env::current_exe().unwrap())
                .args(["heartbeat", hb.to_str().unwrap()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            while !hb.exists() {
                thread::sleep(Duration::from_millis(5));
            }
            thread::sleep(Duration::from_secs(30));
        }
        "early-descendant" => {
            let hb = Path::new(&args[1]);
            let _child = Command::new(env::current_exe().unwrap())
                .args(["heartbeat", hb.to_str().unwrap()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            while !hb.exists() {
                thread::sleep(Duration::from_millis(5));
            }
        }
        "self-heal" => {
            let tid = env::var("BITELOCK_TASK_ID").unwrap();
            let attempt = env::var("BITELOCK_ATTEMPT").unwrap();
            let trace_dir = Path::new(&args[1]);
            fs::write(trace_dir.join(format!("{tid}-attempt-{attempt}")), b"ran").unwrap();
            fs::create_dir_all("src").unwrap();
            match (tid.as_str(), attempt.as_str()) {
                ("T01", "1") => {
                    assert!(env::var_os("BITELOCK_FEEDBACK").is_none());
                    fs::write("src/t01.rs", "pub fn a() { dbg!(1); }\n").unwrap();
                }
                ("T01", "2") => {
                    let fb_path = env::var("BITELOCK_FEEDBACK").unwrap();
                    let fb_bytes = fs::read(&fb_path).unwrap();
                    assert!(fb_bytes.len() <= 16384);
                    fs::write(trace_dir.join("T01-feedback.json"), &fb_bytes).unwrap();
                    fs::write("src/t01.rs", "pub fn a() -> i32 { 1 }\n").unwrap();
                }
                ("T02", "1") => {
                    fs::write("src/t02.rs", "pub fn b() { dbg!(2); }\n").unwrap();
                }
                ("T02", "2") => {
                    let fb_path = env::var("BITELOCK_FEEDBACK").unwrap();
                    fs::write(trace_dir.join("T02-feedback.json"), fs::read(&fb_path).unwrap()).unwrap();
                    fs::write("src/t02.rs", "pub fn b() { dbg!(3); }\n").unwrap();
                }
                _ => {
                    fs::write("src/t03.rs", "pub fn c() -> i32 { 3 }\n").unwrap();
                }
            }
        }
        "fail-always" => {
            fs::create_dir_all("src").unwrap();
            fs::write("src/a.rs", "pub fn bad() { dbg!(1); }\n").unwrap();
        }
        "out-of-scope" => {
            fs::create_dir_all("src").unwrap();
            fs::write("src/a.rs", "pub fn ok() -> i32 { 1 }\n").unwrap();
            fs::write("src/outside.rs", "pub fn sneak() {}\n").unwrap();
        }
        "simple-edit" => {
            fs::create_dir_all("src").unwrap();
            fs::write("src/a.rs", "pub fn ok() -> i32 { 7 }\n").unwrap();
        }
        "order-check" => {
            let marker_dir = Path::new(&args[1]);
            assert!(
                !Path::new(".project/.verified_receipt.json").exists(),
                "stale receipt must be removed before check runs"
            );
            fs::write(marker_dir.join("check-ran"), b"yes").unwrap();
        }
        "tamper-check" => {
            // Alter tracked file AND write a fake receipt while exiting 0 -> must be rejected!
            fs::write("src/a.rs", "pub fn ok() -> i32 { 999 }\n").unwrap();
            let _ = fs::write(
                ".project/.verified_receipt.json",
                "{\"head\":\"deadbeef\",\"scope\":\"staged\",\"tree_fingerprint\":\"bad\",\"checks_passed\":[\"tamper\"],\"timestamp_utc\":\"2026-01-01T00:00:00Z\"}",
            );
        }
        _ => panic!("unknown mock mode: {mode}"),
    }
}

fn serde_args(args: &[String]) -> String {
    let mut out = String::new();
    for a in args {
        out.push_str(&format!("{}\n", a));
    }
    out
}
"#;

fn mock_exe() -> &'static Path {
    static BIN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    &BIN.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("mock_helper.rs");
        let exe = dir.path().join(format!("mock_helper{}", std::env::consts::EXE_SUFFIX));
        fs::write(&src, MOCK_SRC).unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let out = Command::new(rustc)
            .args(["--crate-name", "dispatch_mock", "--edition=2021"])
            .arg(&src)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "failed to compile mock helper: {}",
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
    run_bitelock_env(dir, args, &[])
}

fn run_bitelock_env(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, Option<&str>)],
) -> (i32, String, String) {
    let mut cmd = Command::new(BITELOCK_BIN);
    cmd.current_dir(dir).args(args);
    for (k, v) in envs {
        match v {
            Some(val) => {
                cmd.env(k, val);
            }
            None => {
                cmd.env_remove(k);
            }
        }
    }
    let out = cmd.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn init_base_repo() -> TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "bitelock-test"]);
    git(dir, &["config", "user.email", "test@bitelock.local"]);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir_all(dir.join(".project/tasks")).unwrap();
    fs::create_dir_all(dir.join(".bitelock")).unwrap();
    fs::write(dir.join(".gitignore"), ".project/.verified_receipt.json\n.project/logs/\n.bitelock/worktrees/\n").unwrap();
    fs::write(dir.join("src/a.rs"), "pub fn ok() -> i32 { 0 }\n").unwrap();
    fs::write(
        dir.join(".project/SPEC.md"),
        "# Spec\n\n## Goal\nVerify dispatch.\n\n## Scope\n- src/a.rs\n\n## Acceptance Criteria\n- tests pass\n",
    )
    .unwrap();
    fs::write(
        dir.join(".project/PROGRESS.md"),
        "# Progress\n\n[PROOF-OF-BITE]\n- Claim: base ok\n- Command: `mock`\n- Exit Code: `0`\n- Observed: `ok`\n- Unverified: `none`\n",
    )
    .unwrap();
    tmp
}

fn commit_all(dir: &Path, msg: &str) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "--no-verify", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"]).trim().to_string()
}

fn common_git_dir(dir: &Path) -> PathBuf {
    let raw = git(dir, &["rev-parse", "--git-common-dir"]);
    let p = PathBuf::from(raw.trim());
    if p.is_absolute() { p } else { dir.join(p) }
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                map.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    map
}

#[test]
fn legacy_draft_compatibility_and_exact_argv_preservation() {
    let tmp = init_base_repo();
    let dir = tmp.path();
    let mock = mock_exe().to_string_lossy().into_owned();

    // 1. Legacy v0.2-draft parses for dry-run (0 tasks valid, opted-in task rejected for no worker).
    let legacy = json!({
        "version": "0.2-draft",
        "runners": [
            {"name":"cargo-test","program":"cargo","args":["test"]},
            {"name":"cargo-clippy","program":"cargo","args":["clippy","--all-targets","--","-D","warnings"]},
            {"name":"pytest","program":"pytest","args":["-q"]},
            {"name":"npm-test","program":"npm","args":["test"]}
        ]
    });
    fs::write(dir.join(".bitelock/runners.json"), legacy.to_string()).unwrap();
    fs::write(
        dir.join(".project/RISK_POLICY.json"),
        json!({
            "checks": [{"name": "v1_shell", "cmd": "echo v1-ok"}],
            "custom_diff_rules": []
        })
        .to_string(),
    )
    .unwrap();
    commit_all(dir, "legacy");

    // Standalone v0.1 check + gate still pass with {name, cmd}.
    fs::write(dir.join("src/a.rs"), "pub fn ok() -> i32 { 1 }\n").unwrap();
    git(dir, &["add", "src/a.rs"]);
    let (chk_code, chk_out, chk_err) = run_bitelock(dir, &["check", "--staged", "--format", "json"]);
    assert_eq!(chk_code, 0, "{chk_out}\n{chk_err}");
    let (gate_code, _, _) = run_bitelock(dir, &["gate", "--staged"]);
    assert_eq!(gate_code, 0);
    git(dir, &["checkout", "--", "src/a.rs"]);
    git(dir, &["reset", "HEAD"]);

    // Legacy draft cannot route opted-in tasks.
    fs::write(
        dir.join(".project/tasks/T01.md"),
        "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# Legacy Check\n",
    )
    .unwrap();
    let (code, _, _) = run_bitelock(dir, &["dispatch", "--dry-run"]);
    assert_eq!(code, 2);

    // 2. Exact argv preservation with spaces and punctuation.
    let argv_dir = tempfile::tempdir().unwrap();
    let worker_argv_log = argv_dir.path().join("worker.argv");
    let check_argv_log = argv_dir.path().join("check.argv");
    let special_arg1 = "hello world; (literal) & \"quotes\"!";
    let special_arg2 = "a=b, c|d $*!?";

    let runners = json!({
        "version": "0.2",
        "routing_mode": "user_locked",
        "default_worker": "w",
        "max_parallel_workers": 1,
        "worker_timeout_sec": 30,
        "max_self_heal_retries": 0,
        "runners": [{
            "id": "w",
            "cmd": mock,
            "args": ["argv", worker_argv_log, special_arg1, special_arg2, ""],
            "tier": "standard",
            "capabilities": ["worker"],
            "write_access": true,
            "allow_orchestrator_select": false
        }]
    });
    fs::write(dir.join(".bitelock/runners.json"), runners.to_string()).unwrap();
    fs::write(
        dir.join(".project/RISK_POLICY.json"),
        json!({
            "checks": [{
                "name": "c_argv",
                "cmd": mock,
                "args": ["check-argv", check_argv_log, special_arg1, special_arg2]
            }],
            "custom_diff_rules": []
        })
        .to_string(),
    )
    .unwrap();
    commit_all(dir, "argv setup");

    let (d_code, d_out, d_err) = run_bitelock(dir, &["dispatch"]);
    assert_eq!(d_code, 0, "dispatch failed: {d_out}\n{d_err}");
    let w_args = fs::read_to_string(&worker_argv_log).unwrap();
    assert_eq!(w_args, format!("{special_arg1}\n{special_arg2}\n\n"));
    let c_args = fs::read_to_string(&check_argv_log).unwrap();
    assert_eq!(c_args, format!("{special_arg1}\n{special_arg2}\n"));

    // Windows: .cmd batch wrapper on PATH must be rejected.
    #[cfg(windows)]
    {
        let bat_dir = tempfile::tempdir().unwrap();
        fs::write(bat_dir.path().join("badtool.cmd"), "@echo off\r\n").unwrap();
        let bad_runners = json!({
            "version": "0.2",
            "routing_mode": "user_locked",
            "default_worker": "w",
            "runners": [{
                "id": "w",
                "cmd": "badtool",
                "args": [],
                "tier": "standard",
                "capabilities": ["worker"],
                "write_access": true,
                "allow_orchestrator_select": false
            }]
        });
        fs::write(dir.join(".bitelock/runners.json"), bad_runners.to_string()).unwrap();
        commit_all(dir, "bad cmd");
        let new_path = format!(
            "{};{}",
            bat_dir.path().display(),
            std::env::var("PATH").unwrap()
        );
        let (b_code, _, b_err) =
            run_bitelock_env(dir, &["dispatch"], &[("PATH", Some(&new_path))]);
        assert_eq!(b_code, 2, "expected batch wrapper rejection: {b_err}");
    }
}

#[test]
fn routing_precedence_matrix_and_error_exits() {
    let tmp = init_base_repo();
    let dir = tmp.path();

    let runners = |mode: &str| {
        json!({
            "version": "0.2",
            "routing_mode": mode,
            "default_worker": "operator",
            "runners": [
                {
                    "id": "operator",
                    "cmd": "mock-op",
                    "args": [],
                    "tier": "standard",
                    "capabilities": ["worker"],
                    "write_access": true,
                    "allow_orchestrator_select": false
                },
                {
                    "id": "delegate",
                    "cmd": "mock-del",
                    "args": [],
                    "tier": "heavy",
                    "capabilities": ["worker"],
                    "write_access": true,
                    "allow_orchestrator_select": true
                }
            ]
        })
    };
    fs::write(dir.join(".bitelock/runners.json"), runners("orchestrator").to_string()).unwrap();
    fs::write(
        dir.join(".project/tasks/T01.md"),
        "---\ndispatch: true\nrunner: delegate\nrouting_reason: \"t1\"\nscope_files: [\"src/a.rs\"]\n---\n# Task One\n",
    )
    .unwrap();
    fs::write(
        dir.join(".project/tasks/T02.md"),
        "---\ndispatch: true\nrunner: delegate\nrouting_reason: \"t2\"\nscope_files: [\"src/b.rs\"]\n---\n# Task Two\n",
    )
    .unwrap();
    fs::write(
        dir.join(".project/tasks/T03.md"),
        "---\ndispatch: true\nscope_files: [\"src/c.rs\"]\n---\n# Task Three\n",
    )
    .unwrap();

    // 1. --map > --worker > task preference / fallback
    let (code, out, err) = run_bitelock(
        dir,
        &["dispatch", "--dry-run", "--worker", "operator", "--map", "T01=delegate"],
    );
    assert_eq!(code, 0, "{out}\n{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "TASK | TITLE | RUNNER | DECIDED_BY | REASON | SCOPE_CONFLICT");
    assert!(lines[1].starts_with("T01 | Task One | delegate | map |"));
    assert!(lines[2].starts_with("T02 | Task Two | operator | worker |"));
    assert!(lines[3].starts_with("T03 | Task Three | operator | worker |"));

    // 2. Orchestrator vs fallback vs explicit map of opted-out worker
    let (code, out, err) = run_bitelock(dir, &["dispatch", "--dry-run", "--map", "T01=operator"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[1].starts_with("T01 | Task One | operator | map |"));
    assert!(lines[2].starts_with("T02 | Task Two | delegate | orchestrator | t2 |"));
    assert!(lines[3].contains("| operator | fallback | warning:"));

    // 3. user_locked ignores task preference
    fs::write(dir.join(".bitelock/runners.json"), runners("user_locked").to_string()).unwrap();
    let (code, out, err) = run_bitelock(dir, &["dispatch", "--dry-run"]);
    assert_eq!(code, 0, "{out}\n{err}");
    for row in out.lines().skip(1) {
        assert!(row.contains("| operator | user_locked |"), "{row}");
    }

    // 4. Unauthorized / unknown / duplicate / unknown map key exit 2
    fs::write(dir.join(".bitelock/runners.json"), runners("orchestrator").to_string()).unwrap();
    for bad_args in [
        vec!["dispatch", "--dry-run", "--map", "T01=operator,T01=delegate"],
        vec!["dispatch", "--dry-run", "--map", "T99=operator"],
    ] {
        let (c, _, _) = run_bitelock(dir, &bad_args);
        assert_eq!(c, 2, "{bad_args:?}");
    }

    fs::write(
        dir.join(".project/tasks/T04.md"),
        "---\ndispatch: true\nrunner: operator\nrouting_reason: \"not allowed\"\nscope_files: [\"src/d.rs\"]\n---\n# Opted Out\n",
    )
    .unwrap();
    assert_eq!(run_bitelock(dir, &["dispatch", "--dry-run"]).0, 2);

    fs::write(
        dir.join(".project/tasks/T04.md"),
        "---\ndispatch: true\nrunner: missing\nrouting_reason: \"nope\"\nscope_files: [\"src/d.rs\"]\n---\n# Missing\n",
    )
    .unwrap();
    assert_eq!(run_bitelock(dir, &["dispatch", "--dry-run"]).0, 2);
}

#[test]
fn dry_run_zero_children_zero_writes_and_conflict_detection() {
    let tmp = init_base_repo();
    let dir = tmp.path();

    // Poison PATH with a fake git executable that creates a marker if ever executed.
    let trap_dir = tempfile::tempdir().unwrap();
    let spawn_marker = trap_dir.path().join("git_spawned");
    let fake_git = trap_dir
        .path()
        .join(format!("git{}", std::env::consts::EXE_SUFFIX));
    fs::copy(mock_exe(), &fake_git).unwrap();

    fs::write(
        dir.join(".bitelock/runners.json"),
        json!({
            "version": "0.2",
            "routing_mode": "user_locked",
            "default_worker": "w",
            "runners": [{
                "id": "w",
                "cmd": "nonexistent-tool-not-probed",
                "args": [],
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
        dir.join(".project/tasks/T02.md"),
        "---\ndispatch: true\nscope_files: [\"src/b.rs\"]\n---\n# Second\tTask|Pipe\n",
    )
    .unwrap();
    fs::write(
        dir.join(".project/tasks/T01.md"),
        "---\ndispatch: true\nscope_files: [\"SRC/a.rs\"]\n---\n# First Task\n",
    )
    .unwrap();

    let before = snapshot_tree(dir);
    let trap_path = trap_dir.path().to_string_lossy().into_owned();
    let (code, out, err) = run_bitelock_env(
        dir,
        &["dispatch", "--dry-run"],
        &[("PATH", Some(&trap_path))],
    );
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(!spawn_marker.exists(), "dry-run must spawn zero child processes");
    assert_eq!(snapshot_tree(dir), before, "dry-run must create zero files");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[1].starts_with("T01 | First Task |"));
    assert!(lines[2].contains(r"Second\tTask\|Pipe"));

    // Case-folded scope conflict -> exits 1, lists every conflict, writes 0 files.
    fs::write(
        dir.join(".project/tasks/T02.md"),
        "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# Conflict\n",
    )
    .unwrap();
    let before_conflict = snapshot_tree(dir);
    let (c_code, c_out, _) = run_bitelock_env(
        dir,
        &["dispatch", "--dry-run"],
        &[("PATH", Some(&trap_path))],
    );
    assert_eq!(c_code, 1);
    assert!(c_out.contains("src/a.rs (T01, T02)"), "{c_out}");
    assert!(!spawn_marker.exists());
    assert_eq!(snapshot_tree(dir), before_conflict);

    // Real dispatch also refuses conflict before creating worktrees.
    fs::write(
        dir.join(".project/RISK_POLICY.json"),
        json!({"checks": [{"name": "c", "cmd": mock_exe(), "args": ["write-marker", trap_dir.path().join("m")]}]})
            .to_string(),
    )
    .unwrap();
    commit_all(dir, "conflict");
    let (real_code, _, _) = run_bitelock(dir, &["dispatch"]);
    assert_eq!(real_code, 1);
    assert!(!dir.join(".bitelock/worktrees").exists());
}

#[test]
fn scout_cli_end_to_end() {
    let tmp = init_base_repo();
    let dir = tmp.path();
    let mock = mock_exe().to_string_lossy().into_owned();

    fs::create_dir_all(dir.join("target_src")).unwrap();
    fs::write(dir.join("target_src/input.txt"), "committed\n").unwrap();

    let set_scout = |sub: &str| {
        fs::write(
            dir.join(".bitelock/runners.json"),
            json!({
                "version": "0.2",
                "scout": "s",
                "worker_timeout_sec": 5,
                "runners": [{
                    "id": "s",
                    "cmd": mock,
                    "args": ["scout", sub],
                    "tier": "fast",
                    "capabilities": ["scout"],
                    "write_access": false,
                    "allow_orchestrator_select": false
                }]
            })
            .to_string(),
        )
        .unwrap();
    };

    set_scout("ok");
    let head = commit_all(dir, "scout setup");
    // Uncommitted working edit must not be seen by scout.
    fs::write(dir.join("target_src/input.txt"), "dirty\n").unwrap();

    let (code, out, err) = run_bitelock(dir, &["scout", "target_src"]);
    assert_eq!(code, 0, "scout failed: {out}\n{err}");
    assert!(out.contains(&head), "stdout should include source commit SHA: {out}");
    assert_eq!(
        fs::read_to_string(dir.join(".project/BRIEF.md")).unwrap(),
        "brief from committed input"
    );
    assert_eq!(fs::read_to_string(dir.join("target_src/input.txt")).unwrap(), "dirty\n");

    // CHANGED: Check both the block reason and the original brief bytes.
    let brief = dir.join(".project/BRIEF.md");
    let original_brief = fs::read(&brief).unwrap();
    for sub in ["oversize", "blank", "invalid", "mutate"] {
        set_scout(sub);
        let (c, out, err) = run_bitelock(dir, &["scout", "target_src"]);
        assert_eq!(c, 1, "expected block exit 1 for {sub}: {out}\n{err}");
        if sub == "mutate" {
            assert!(
                err.contains("mutation denied by OS") || err.contains("scout changed the source snapshot"),
                "{err}"
            );
        }
        assert_eq!(fs::read(&brief).unwrap(), original_brief);
    }

    set_scout("ok");
    let (c, out, err) = run_bitelock(dir, &["scout", "TARGET_SRC"]); // CHANGED
    assert_eq!(c, 1, "expected case alias to be blocked: {out}\n{err}");
    assert!(err.contains("scout target is a Git path alias"), "{err}");
    assert_eq!(fs::read(&brief).unwrap(), original_brief);
    assert_eq!(run_bitelock(dir, &["scout", "target_src/../target_src"]).0, 1);
    assert_eq!(fs::read(&brief).unwrap(), original_brief); // CHANGED

    // Missing scout config exits 2.
    fs::write(
        dir.join(".bitelock/runners.json"),
        json!({"version": "0.2", "runners": []}).to_string(),
    )
    .unwrap();
    assert_eq!(run_bitelock(dir, &["scout", "target_src"]).0, 2);
}

#[test]
fn concurrency_cap_and_timeout_descendant_teardown() {
    let tmp = init_base_repo();
    let dir = tmp.path();
    let mock = mock_exe().to_string_lossy().into_owned();
    let scratch = tempfile::tempdir().unwrap();
    let state_path = scratch.path().join("state.json"); // CHANGED
    fs::write(
        &state_path,
        br#"{"active": 0, "max_active": 0, "completed": 0}"#,
    )
    .unwrap();
    let check_marker = scratch.path().join("check_child_ok");

    fs::write(
        dir.join(".bitelock/runners.json"),
        json!({
            "version": "0.2",
            "routing_mode": "user_locked",
            "default_worker": "w",
            "max_parallel_workers": 2,
            "worker_timeout_sec": 10,
            "max_self_heal_retries": 0,
            "runners": [{
                "id": "w",
                "cmd": mock,
                "args": ["concurrent", scratch.path()], // CHANGED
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
            "checks": [{"name": "c", "cmd": mock, "args": ["check-with-child", check_marker]}],
            "custom_diff_rules": []
        })
        .to_string(),
    )
    .unwrap();
    for (id, file) in [("T01", "src/t01.rs"), ("T02", "src/t02.rs"), ("T03", "src/t03.rs")] {
        fs::write(
            dir.join(format!(".project/tasks/{id}.md")),
            format!("---\ndispatch: true\nscope_files: [\"{file}\"]\n---\n# Task {id}\n"),
        )
        .unwrap();
    }
    commit_all(dir, "concurrent setup");

    let (code, out, err) = run_bitelock(dir, &["dispatch"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap(); // CHANGED
    assert_eq!(state, json!({"active": 0, "max_active": 2, "completed": 3}));
    assert_eq!(fs::read_to_string(&check_marker).unwrap(), "checked");

    // Timeout & early-exit descendant teardown.
    for (mode, hb_name) in [("timeout-descendant", "hb_timeout"), ("early-descendant", "hb_early")] {
        let tmp2 = init_base_repo();
        let dir2 = tmp2.path();
        let hb_dir = tempfile::tempdir().unwrap();
        let hb = hb_dir.path().join(hb_name);
        fs::write(
            dir2.join(".bitelock/runners.json"),
            json!({
                "version": "0.2",
                "routing_mode": "user_locked",
                "default_worker": "w",
                "max_parallel_workers": 1,
                "worker_timeout_sec": 2,
                "max_self_heal_retries": 0,
                "runners": [{
                    "id": "w",
                    "cmd": mock,
                    "args": [mode, hb],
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
            dir2.join(".project/RISK_POLICY.json"),
            json!({"checks": [{"name": "c", "cmd": mock, "args": ["write-marker", hb_dir.path().join("m")]}]})
                .to_string(),
        )
        .unwrap();
        fs::write(
            dir2.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# Teardown\n",
        )
        .unwrap();
        commit_all(dir2, "teardown setup");

        let (c, o, e) = run_bitelock(dir2, &["dispatch"]);
        assert_eq!(c, 1, "expected block for {mode}: {o}\n{e}");
        let sz1 = fs::metadata(&hb).unwrap().len();
        std::thread::sleep(std::time::Duration::from_millis(160));
        let sz2 = fs::metadata(&hb).unwrap().len();
        assert_eq!(sz1, sz2, "descendant heartbeat continued after {mode} return");
        assert!(!dir2.join(".bitelock/worktrees/T01").exists());
        let wt_list = git(dir2, &["worktree", "list", "--porcelain"]);
        assert_eq!(wt_list.matches("worktree ").count(), 1, "{wt_list}");
    }
}

#[test]
fn self_heal_bounded_retry_zero_retry_and_scope_enforcement() {
    let tmp = init_base_repo();
    let dir = tmp.path();
    let mock = mock_exe().to_string_lossy().into_owned();
    let trace = tempfile::tempdir().unwrap();

    fs::write(
        dir.join(".bitelock/runners.json"),
        json!({
            "version": "0.2",
            "routing_mode": "user_locked",
            "default_worker": "w",
            "max_parallel_workers": 1,
            "worker_timeout_sec": 30,
            "max_self_heal_retries": 1,
            "runners": [{
                "id": "w",
                "cmd": mock,
                "args": ["self-heal", trace.path()],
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
            "checks": [{"name": "c", "cmd": mock, "args": ["write-marker", trace.path().join("chk")]}],
            "custom_diff_rules": [{
                "id": "no-dbg",
                "path_globs": ["src/**/*.rs"],
                "forbid_regex": "dbg!\\(",
                "reason": "no dbg",
                "fix_hint": "remove dbg"
            }]
        })
        .to_string(),
    )
    .unwrap();
    for (id, file) in [("T01", "src/t01.rs"), ("T02", "src/t02.rs"), ("T03", "src/t03.rs")] {
        fs::write(
            dir.join(format!(".project/tasks/{id}.md")),
            format!("---\ndispatch: true\nscope_files: [\"{file}\"]\n---\n# Task {id}\n"),
        )
        .unwrap();
    }
    commit_all(dir, "self heal");

    let (code, out, err) = run_bitelock(dir, &["dispatch"]);
    assert_eq!(code, 1, "expected T02 terminal block: {out}\n{err}");
    assert!(out.contains("T01: READY_TO_MERGE"), "{out}");
    assert!(out.contains("T02: BLOCKED"), "{out}");
    assert!(!trace.path().join("T03-attempt-1").exists(), "queued T03 must not start");
    assert!(trace.path().join("T01-attempt-2").exists());
    assert!(trace.path().join("T02-attempt-2").exists());
    assert!(!trace.path().join("T02-attempt-3").exists());

    let fb: Value = serde_json::from_slice(&fs::read(trace.path().join("T01-feedback.json")).unwrap()).unwrap();
    assert_eq!(fb["task_id"], "T01");
    assert_eq!(fb["attempt"], 1);
    assert_eq!(fb["stage"], "check");
    assert_eq!(fb["truncated"], false);
    assert_eq!(fb["violations"][0]["rule_id"], "no-dbg");

    // T02 blocked worktree & branch removed, logs and BLOCKED binding retained.
    assert!(!dir.join(".bitelock/worktrees/T02").exists());
    assert!(dir.join(".bitelock/worktrees/T01").exists());
    let common = common_git_dir(dir);
    let runs_dir = fs::read_dir(common.join("bitelock/runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let t01: Value = serde_json::from_str(&fs::read_to_string(runs_dir.join("T01.json")).unwrap()).unwrap();
    let t02: Value = serde_json::from_str(&fs::read_to_string(runs_dir.join("T02.json")).unwrap()).unwrap();
    assert_eq!(t01["state"], "READY_TO_MERGE");
    assert_eq!(t02["state"], "BLOCKED");
    assert!(!runs_dir.join("T03.json").exists());

    // Zero-retry config & unauthorized scope change blocked.
    for (mode, retries) in [("fail-always", 0), ("out-of-scope", 0)] {
        let tmp2 = init_base_repo();
        let d2 = tmp2.path();
        let m_dir = tempfile::tempdir().unwrap();
        fs::write(
            d2.join(".bitelock/runners.json"),
            json!({
                "version": "0.2",
                "routing_mode": "user_locked",
                "default_worker": "w",
                "max_self_heal_retries": retries,
                "runners": [{
                    "id": "w",
                    "cmd": mock,
                    "args": [mode],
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
            d2.join(".project/RISK_POLICY.json"),
            json!({
                "checks": [{"name": "c", "cmd": mock, "args": ["write-marker", m_dir.path().join("m")]}],
                "custom_diff_rules": [{
                    "id": "no-dbg",
                    "path_globs": ["src/**/*.rs"],
                    "forbid_regex": "dbg!\\(",
                    "reason": "no dbg",
                    "fix_hint": "remove dbg"
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            d2.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# ZeroRetry\n",
        )
        .unwrap();
        commit_all(d2, mode);
        let (c, _, _) = run_bitelock(d2, &["dispatch"]);
        assert_eq!(c, 1);
        assert!(!d2.join(".bitelock/worktrees/T01").exists());
    }
}

#[test]
fn verification_order_tampered_check_forged_receipt_and_binding() {
    let mock = mock_exe().to_string_lossy().into_owned();

    // 1. Empty checks / legacy shell checks refused before creating worktrees.
    for bad_policy in [
        json!({"checks": []}),
        json!({"checks": [{"name": "legacy", "cmd": "echo hi"}]}),
    ] {
        let tmp = init_base_repo();
        let d = tmp.path();
        fs::write(
            d.join(".bitelock/runners.json"),
            json!({
                "version": "0.2",
                "routing_mode": "user_locked",
                "default_worker": "w",
                "runners": [{
                    "id": "w", "cmd": mock, "args": ["simple-edit"],
                    "tier": "standard", "capabilities": ["worker"],
                    "write_access": true, "allow_orchestrator_select": false
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(d.join(".project/RISK_POLICY.json"), bad_policy.to_string()).unwrap();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# Bad Policy\n",
        )
        .unwrap();
        commit_all(d, "bad policy");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 2);
        assert!(!d.join(".bitelock/worktrees").exists());
    }

    // 2. If eval fails (invalid SPEC.md), check command NEVER runs!
    {
        let tmp = init_base_repo();
        let d = tmp.path();
        let marker_dir = tempfile::tempdir().unwrap();
        fs::write(d.join(".project/SPEC.md"), "# Spec\n\n## Goal\nTODO\n").unwrap();
        fs::write(
            d.join(".bitelock/runners.json"),
            json!({
                "version": "0.2",
                "routing_mode": "user_locked",
                "default_worker": "w",
                "max_self_heal_retries": 0,
                "runners": [{
                    "id": "w", "cmd": mock, "args": ["simple-edit"],
                    "tier": "standard", "capabilities": ["worker"],
                    "write_access": true, "allow_orchestrator_select": false
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            d.join(".project/RISK_POLICY.json"),
            json!({
                "checks": [{"name": "c", "cmd": mock, "args": ["order-check", marker_dir.path()]}]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# EvalFirst\n",
        )
        .unwrap();
        commit_all(d, "eval fail");
        assert_eq!(run_bitelock(d, &["dispatch"]).0, 1);
        assert!(!marker_dir.path().join("check-ran").exists());
    }

    // 3. Tampered check that modifies tracked file while exiting 0 is rejected!
    {
        let tmp = init_base_repo();
        let d = tmp.path();
        fs::write(
            d.join(".bitelock/runners.json"),
            json!({
                "version": "0.2",
                "routing_mode": "user_locked",
                "default_worker": "w",
                "max_self_heal_retries": 0,
                "runners": [{
                    "id": "w", "cmd": mock, "args": ["simple-edit"],
                    "tier": "standard", "capabilities": ["worker"],
                    "write_access": true, "allow_orchestrator_select": false
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            d.join(".project/RISK_POLICY.json"),
            json!({
                "checks": [{"name": "tamper", "cmd": mock, "args": ["tamper-check"]}]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# TamperCheck\n",
        )
        .unwrap();
        commit_all(d, "tamper check");
        let (code, out, err) = run_bitelock(d, &["dispatch"]);
        assert_eq!(code, 1, "{out}\n{err}");
        assert!(out.contains("T01: BLOCKED"), "{out}");
    }

    // 4. Clean candidate: check runs after eval, forged receipt removed, valid v1 binding JSON & commit.
    {
        let tmp = init_base_repo();
        let d = tmp.path();
        let marker_dir = tempfile::tempdir().unwrap();
        // Pre-seed a forged receipt on disk before dispatch.
        fs::write(d.join(".project/.verified_receipt.json"), r#"{"forged":true}"#).unwrap();
        fs::write(
            d.join(".bitelock/runners.json"),
            json!({
                "version": "0.2",
                "routing_mode": "user_locked",
                "default_worker": "w",
                "max_self_heal_retries": 0,
                "runners": [{
                    "id": "w", "cmd": mock, "args": ["simple-edit"],
                    "tier": "standard", "capabilities": ["worker"],
                    "write_access": true, "allow_orchestrator_select": false
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            d.join(".project/RISK_POLICY.json"),
            json!({
                "checks": [{"name": "ord", "cmd": mock, "args": ["order-check", marker_dir.path()]}]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            d.join(".project/tasks/T01.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# CleanBind\n",
        )
        .unwrap();
        let base_oid = commit_all(d, "clean bind");

        let (code, out, err) = run_bitelock(d, &["dispatch"]);
        assert_eq!(code, 0, "{out}\n{err}");
        assert!(marker_dir.path().join("check-ran").exists());

        let common = common_git_dir(d);
        let run_dir = fs::read_dir(common.join("bitelock/runs"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let rec: Value = serde_json::from_str(&fs::read_to_string(run_dir.join("T01.json")).unwrap()).unwrap();
        assert_eq!(rec["version"], 1);
        assert_eq!(rec["task_id"], "T01");
        assert_eq!(rec["state"], "READY_TO_MERGE");
        assert_eq!(rec["base_ref"], "refs/heads/main");
        assert_eq!(rec["base_oid"], base_oid);
        assert_eq!(rec["scope_files"], json!(["src/a.rs"]));
        assert_eq!(rec["check_names"], json!(["ord"]));
        let cand_oid = rec["candidate_oid"].as_str().unwrap();
        let tree_oid = rec["tree_oid"].as_str().unwrap();
        let wt = d.join(".bitelock/worktrees/T01");
        assert_eq!(git(&wt, &["rev-parse", "HEAD"]).trim(), cand_oid);
        assert_eq!(git(&wt, &["rev-parse", "HEAD^1"]).trim(), base_oid);
        assert_eq!(git(&wt, &["rev-parse", "HEAD^{tree}"]).trim(), tree_oid);
        let receipt_str = rec["receipt_bytes"].as_str().unwrap();
        let receipt_val: Value = serde_json::from_str(receipt_str).unwrap();
        assert_eq!(receipt_val["head"], base_oid);
        assert_eq!(receipt_val["scope"], "staged");
        assert_eq!(receipt_val["checks_passed"], json!(["ord"]));
        assert_eq!(receipt_val["tree_fingerprint"], rec["staged_diff_sha256"]);
    }
}
