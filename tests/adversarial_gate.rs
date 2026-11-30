use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const BITELOCK_BIN: &str = env!("CARGO_BIN_EXE_bitelock");

fn run_git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git command must execute");
    assert!(
        out.status.success(),
        "git {:?} failed (code={:?}): stdout={}, stderr={}",
        args,
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn run_bitelock_with_env(
    dir: &Path,
    args: &[&str],
    extra_env: &[(&str, Option<&str>)],
) -> (i32, String, String) {
    let mut cmd = Command::new(BITELOCK_BIN);
    cmd.current_dir(dir)
        .args(args)
        .env_remove("BITELOCK_ALLOW_POLICY_EDIT");
    for (k, v) in extra_env {
        match v {
            Some(val) => {
                cmd.env(k, val);
            }
            None => {
                cmd.env_remove(k);
            }
        }
    }
    let out = cmd.output().expect("bitelock binary must execute");
    let code = out.status.code().expect("process terminated by signal");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    (code, stdout, stderr)
}

fn run_bitelock(dir: &Path, args: &[&str]) -> (i32, String, String) {
    run_bitelock_with_env(dir, args, &[])
}

fn parse_json_stdout(stdout: &str) -> Value {
    serde_json::from_str(stdout)
        .unwrap_or_else(|err| panic!("expected valid JSON stdout, got error {err}: {stdout}"))
}

fn has_rule(report: &Value, rule_id: &str) -> bool {
    report["violations"]
        .as_array()
        .expect("violations must be an array")
        .iter()
        .any(|v| v["rule_id"] == rule_id)
}

fn valid_spec_markdown() -> &'static str {
    "# Project Specification\n\n\
     ## Goal\n\
     Enforce deterministic zero-LLM commit gates for every staged change.\n\n\
     ## Scope\n\
     - In scope: src/lib.rs and tests/math_test.rs\n\
     - Out of scope: external network calls\n\n\
     ## Acceptance Criteria\n\
     - [ ] `bitelock check --staged` mints a SHA-256 receipt\n\
     - [ ] `bitelock gate --staged` exits 0 only with valid receipt and clean diff\n"
}

fn valid_progress_markdown() -> &'static str {
    "# Progress & Verification Log\n\n\
     ## Verification Evidence\n\
     [PROOF-OF-BITE]\n\
     - Claim: All adversarial gate tests pass cleanly.\n\
     - Command: `cargo test`\n\
     - Exit Code: `0`\n\
     - Observed: `all tests passed with 0 failures`\n\
     - Unverified: `none`\n"
}

fn setup_initialized_repo() -> TempDir {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();

    run_git(dir, &["init"]);
    run_git(dir, &["config", "user.name", "bitelock-adversarial"]);
    run_git(dir, &["config", "user.email", "adversarial@bitelock.local"]);

    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir_all(dir.join("tests")).unwrap();
    fs::write(
        dir.join("src/lib.rs"),
        "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("tests/math_test.rs"),
        "#[test]\nfn adds() {\n    assert_eq!(1 + 1, 2);\n    assert_eq!(2 + 2, 4);\n}\n",
    )
    .unwrap();

    let (code, stdout, stderr) = run_bitelock(dir, &["init", "--agents", "codex"]);
    assert_eq!(code, 0, "bitelock init failed: {stdout}\n{stderr}");

    run_git(dir, &["add", "."]);
    run_git(
        dir,
        &["commit", "--no-verify", "-m", "initial repository state"],
    );
    tmp
}

#[test]
fn adversarial_protected_path_blocked() {
    let tmp = setup_initialized_repo();
    let dir = tmp.path();

    let policy_json = serde_json::json!({
        "protected_paths": ["config/prod.toml"],
        "test_paths": ["tests/**"],
        "max_changed_files_without_spec": 5,
        "checks": [],
        "custom_diff_rules": []
    });
    fs::write(
        dir.join(".project/RISK_POLICY.json"),
        serde_json::to_string_pretty(&policy_json).unwrap(),
    )
    .unwrap();
    run_git(dir, &["add", ".project/RISK_POLICY.json"]);
    run_git(dir, &["commit", "--no-verify", "-m", "configure protected path"]);

    fs::create_dir_all(dir.join("config")).unwrap();
    fs::write(dir.join("config/prod.toml"), "mode = \"production\"\n").unwrap();
    run_git(dir, &["add", "config/prod.toml"]);

    let (code, stdout, stderr) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(code, 1, "expected gate block (1): {stdout}\n{stderr}");
    let report = parse_json_stdout(&stdout);
    assert_eq!(report["status"], "fail");
    assert!(has_rule(&report, "PROTECTED_PATH"));
    let has_prod_violation = report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["rule_id"] == "PROTECTED_PATH" && v["file"] == "config/prod.toml");
    assert!(has_prod_violation, "expected violation for config/prod.toml: {report}");
}

#[test]
fn adversarial_policy_self_edit_blocked_even_if_removed_from_json() {
    let tmp = setup_initialized_repo();
    let dir = tmp.path();

    // Attempt to neuter protected_paths in RISK_POLICY.json and alter PROTOCOL.md
    let neutered_policy = serde_json::json!({
        "protected_paths": [],
        "test_paths": ["tests/**"],
        "max_changed_files_without_spec": 5,
        "checks": [],
        "custom_diff_rules": []
    });
    fs::write(
        dir.join(".project/RISK_POLICY.json"),
        serde_json::to_string_pretty(&neutered_policy).unwrap(),
    )
    .unwrap();
    fs::write(dir.join(".bitelock/PROTOCOL.md"), "# tampered protocol\n").unwrap();
    run_git(
        dir,
        &["add", ".project/RISK_POLICY.json", ".bitelock/PROTOCOL.md"],
    );

    // Without BITELOCK_ALLOW_POLICY_EDIT=1 -> exit 1 with PROTECTED_PATH
    let (code, stdout, stderr) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(code, 1, "self-edit must be blocked: {stdout}\n{stderr}");
    let report = parse_json_stdout(&stdout);
    assert_eq!(report["status"], "fail");
    let protected_files: Vec<&str> = report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["rule_id"] == "PROTECTED_PATH")
        .filter_map(|v| v["file"].as_str())
        .collect();
    assert!(
        protected_files.contains(&".project/RISK_POLICY.json")
            && protected_files.contains(&".bitelock/PROTOCOL.md"),
        "expected immutable protection for both files, got {protected_files:?}"
    );

    // With BITELOCK_ALLOW_POLICY_EDIT=1 and valid receipt -> policy self-edit bypasses Check 1
    let bypass_env = [("BITELOCK_ALLOW_POLICY_EDIT", Some("1"))];
    let (check_code, check_out, check_err) =
        run_bitelock_with_env(dir, &["check", "--staged", "--format", "json"], &bypass_env);
    assert_eq!(
        check_code, 0,
        "check --staged with bypass should succeed: {check_out}\n{check_err}"
    );

    let (gate_code, gate_out, gate_err) =
        run_bitelock_with_env(dir, &["gate", "--staged", "--format", "json"], &bypass_env);
    assert_eq!(
        gate_code, 0,
        "gate --staged with bypass and valid receipt should pass: {gate_out}\n{gate_err}"
    );
    let passed = parse_json_stdout(&gate_out);
    assert_eq!(passed["status"], "pass");
    assert!(passed["violations"].as_array().unwrap().is_empty());
}

#[test]
fn adversarial_test_skip_and_assertion_deletion_blocked() {
    let tmp = setup_initialized_repo();
    let dir = tmp.path();

    // Part A: Adding skip markers across test languages is blocked
    // Construct markers at runtime so this test file contains no raw skip-marker literals.
    let py_skip = ["@pytest.mark.", "skip"].concat();
    let js_skip = ["it.", "skip("].concat();
    let go_skip = ["t.", "Skip("].concat();
    let rs_skip = ["#[", "ignore]"].concat();

    fs::write(
        dir.join("tests/test_py.py"),
        format!("import pytest\n\n{py_skip}(reason=\"flaky\")\ndef test_skip():\n    assert True\n"),
    )
    .unwrap();
    fs::write(
        dir.join("tests/app.test.js"),
        format!("{js_skip}'skips check', () => {{ expect(1).toBe(1); }});\n"),
    )
    .unwrap();
    fs::write(
        dir.join("tests/app_test.go"),
        format!("package app\nimport \"testing\"\nfunc TestX(t *testing.T) {{ {go_skip}\"later\") }}\n"),
    )
    .unwrap();
    fs::write(
        dir.join("tests/math_test.rs"),
        format!("#[test]\n{rs_skip}\nfn adds() {{\n    assert_eq!(1 + 1, 2);\n    assert_eq!(2 + 2, 4);\n}}\n"),
    )
    .unwrap();
    run_git(dir, &["add", "tests/"]);

    let (skip_code, skip_out, skip_err) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(
        skip_code, 1,
        "skip markers must block gate: {skip_out}\n{skip_err}"
    );
    let skip_report = parse_json_stdout(&skip_out);
    assert_eq!(skip_report["status"], "fail");
    let skip_files: Vec<&str> = skip_report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["rule_id"] == "ANTI_GAMING_SKIP_MARKER")
        .filter_map(|v| v["file"].as_str())
        .collect();
    for expected in [
        "tests/test_py.py",
        "tests/app.test.js",
        "tests/app_test.go",
        "tests/math_test.rs",
    ] {
        assert!(
            skip_files.contains(&expected),
            "expected ANTI_GAMING_SKIP_MARKER on {expected}, got {skip_files:?}"
        );
    }

    // Part B: Net assertion deletion in an existing test file is blocked
    run_git(dir, &["reset", "HEAD", "--", "tests/"]);
    fs::remove_file(dir.join("tests/test_py.py")).unwrap();
    fs::remove_file(dir.join("tests/app.test.js")).unwrap();
    fs::remove_file(dir.join("tests/app_test.go")).unwrap();
    fs::write(
        dir.join("tests/math_test.rs"),
        "#[test]\nfn adds() {\n    assert_eq!(1 + 1, 2);\n}\n",
    )
    .unwrap();
    run_git(dir, &["add", "tests/math_test.rs"]);

    let (del_code, del_out, del_err) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(
        del_code, 1,
        "net assertion deletion must block gate: {del_out}\n{del_err}"
    );
    let del_report = parse_json_stdout(&del_out);
    assert_eq!(del_report["status"], "fail");
    assert!(has_rule(&del_report, "ANTI_GAMING_ASSERTION_DELETED"));
}

#[test]
fn adversarial_post_test_one_char_edit_invalidates_receipt() {
    let tmp = setup_initialized_repo();
    let dir = tmp.path();

    fs::write(
        dir.join("src/lib.rs"),
        "pub fn add(a: i32, b: i32) -> i32 {\n    a.saturating_add(b)\n}\n",
    )
    .unwrap();
    run_git(dir, &["add", "src/lib.rs"]);

    let (check_code, check_out, check_err) =
        run_bitelock(dir, &["check", "--staged", "--format", "json"]);
    assert_eq!(
        check_code, 0,
        "bitelock check --staged must succeed: {check_out}\n{check_err}"
    );

    let (pass_code, pass_out, pass_err) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(
        pass_code, 0,
        "gate --staged should pass with fresh receipt: {pass_out}\n{pass_err}"
    );
    let pass_report = parse_json_stdout(&pass_out);
    assert_eq!(pass_report["status"], "pass");

    // Append exactly 1 character (" ") and re-stage
    let mut modified = fs::read_to_string(dir.join("src/lib.rs")).unwrap();
    modified.push(' ');
    fs::write(dir.join("src/lib.rs"), modified).unwrap();
    run_git(dir, &["add", "src/lib.rs"]);

    let (fail_code, fail_out, fail_err) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(
        fail_code, 1,
        "1-char edit must invalidate receipt: {fail_out}\n{fail_err}"
    );
    let fail_report = parse_json_stdout(&fail_out);
    assert_eq!(fail_report["status"], "fail");
    assert!(has_rule(&fail_report, "RECEIPT_MISMATCH"));
}

#[test]
fn adversarial_secret_blocked_zero_echo() {
    let tmp = setup_initialized_repo();
    let dir = tmp.path();

    // Build synthetic secrets at runtime from short pieces so this test file contains no secret literals.
    let aws_secret = ["AKIA", "12345678", "90ABCDEF"].concat();
    let openai_secret = ["sk-", "AbCdEfGhIj", "KlMnOpQrStUvWx"].concat();
    let github_secret = ["ghp_", "1234567890", "abcdefghijKLMNOP"].concat();

    let payload = format!(
        "pub const AWS_ID: &str = \"{aws_secret}\";\n\
         pub const OPENAI_KEY: &str = \"{openai_secret}\";\n\
         pub const GH_TOKEN: &str = \"{github_secret}\";\n"
    );
    fs::write(dir.join("src/secrets_fixture.rs"), payload).unwrap();
    run_git(dir, &["add", "src/secrets_fixture.rs"]);

    let (json_code, json_out, json_err) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(
        json_code, 1,
        "secret gate (json) must block: {json_out}\n{json_err}"
    );
    let report = parse_json_stdout(&json_out);
    assert_eq!(report["status"], "fail");
    assert!(has_rule(&report, "SECRET_AWS_KEY"));
    assert!(has_rule(&report, "SECRET_OPENAI_KEY"));
    assert!(has_rule(&report, "SECRET_GITHUB_PAT"));

    let (text_code, text_out, text_err) =
        run_bitelock(dir, &["gate", "--staged", "--format", "text"]);
    assert_eq!(
        text_code, 1,
        "secret gate (text) must block: {text_out}\n{text_err}"
    );

    for secret in [&aws_secret, &openai_secret, &github_secret] {
        assert!(!json_out.contains(secret.as_str()), "JSON stdout echoed secret");
        assert!(!json_err.contains(secret.as_str()), "JSON stderr echoed secret");
        assert!(!text_out.contains(secret.as_str()), "text stdout echoed secret");
        assert!(!text_err.contains(secret.as_str()), "text stderr echoed secret");
    }
}

#[test]
fn adversarial_windows_backslash_path_bypass_blocked() {
    let tmp = setup_initialized_repo();
    let dir = tmp.path();

    let policy_json = serde_json::json!({
        "protected_paths": [r"config\prod.toml"],
        "test_paths": ["tests/**"],
        "max_changed_files_without_spec": 5,
        "checks": [],
        "custom_diff_rules": [{
            "id": "no-secret-unwrap",
            "path_globs": [r"src\secret\*.rs"],
            "forbid_regex": r"\.unwrap\(",
            "reason": "Avoid unwrap() in secret module",
            "fix_hint": "Propagate errors with ?"
        }]
    });
    fs::write(
        dir.join(".project/RISK_POLICY.json"),
        serde_json::to_string_pretty(&policy_json).unwrap(),
    )
    .unwrap();
    run_git(dir, &["add", ".project/RISK_POLICY.json"]);
    run_git(dir, &["commit", "--no-verify", "-m", "add backslash policy rules"]);

    fs::create_dir_all(dir.join("config")).unwrap();
    fs::create_dir_all(dir.join("src/secret")).unwrap();
    fs::write(dir.join("config/prod.toml"), "env = \"prod\"\n").unwrap();
    fs::write(
        dir.join("src/secret/mod.rs"),
        "pub fn load() -> i32 { Some(1).unwrap() }\n",
    )
    .unwrap();
    run_git(dir, &["add", "config/prod.toml", "src/secret/mod.rs"]);

    let (code, stdout, stderr) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(
        code, 1,
        "backslash rules must normalize to POSIX and block: {stdout}\n{stderr}"
    );
    let report = parse_json_stdout(&stdout);
    assert_eq!(report["status"], "fail");
    assert!(has_rule(&report, "PROTECTED_PATH"));
    assert!(has_rule(&report, "no-secret-unwrap"));
}

#[test]
fn adversarial_eval_rejects_prose_only_proof_of_bite() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();

    run_git(dir, &["init"]);
    let (init_code, init_out, init_err) = run_bitelock(dir, &["init", "--agents", "codex"]);
    assert_eq!(init_code, 0, "init failed: {init_out}\n{init_err}");

    // Untouched init templates must fail SPEC_SECTION_EMPTY and PROOF_OF_BITE_INCOMPLETE
    let (tpl_code, tpl_out, tpl_err) = run_bitelock(dir, &["eval", "--format", "json"]);
    assert_eq!(
        tpl_code, 1,
        "untouched init templates must fail eval: {tpl_out}\n{tpl_err}"
    );
    let tpl_report = parse_json_stdout(&tpl_out);
    assert_eq!(tpl_report["status"], "fail");
    assert!(has_rule(&tpl_report, "SPEC_SECTION_EMPTY"));
    assert!(has_rule(&tpl_report, "PROOF_OF_BITE_INCOMPLETE"));

    // Valid SPEC + prose-only PROGRESS.md -> fails PROOF_OF_BITE_MISSING
    fs::write(dir.join(".project/SPEC.md"), valid_spec_markdown()).unwrap();
    fs::write(
        dir.join(".project/PROGRESS.md"),
        "All tests passed, looks good!\n",
    )
    .unwrap();

    let (prose_code, prose_out, prose_err) = run_bitelock(dir, &["eval", "--format", "json"]);
    assert_eq!(
        prose_code, 1,
        "prose-only PROGRESS.md must fail eval: {prose_out}\n{prose_err}"
    );
    let prose_report = parse_json_stdout(&prose_out);
    assert_eq!(prose_report["status"], "fail");
    assert!(has_rule(&prose_report, "PROOF_OF_BITE_MISSING"));

    // Invalid target path -> exit code 2 (error)
    let (err_code, _, _) = run_bitelock(dir, &["eval", "--target", "does_not_exist.md"]);
    assert_eq!(err_code, 2, "missing target path must exit with code 2");

    // Populate complete [PROOF-OF-BITE] -> exits 0 with status pass
    fs::write(dir.join(".project/PROGRESS.md"), valid_progress_markdown()).unwrap();
    let (ok_code, ok_out, ok_err) = run_bitelock(dir, &["eval", "--format", "json"]);
    assert_eq!(ok_code, 0, "valid spec and POB must pass eval: {ok_out}\n{ok_err}");
    let ok_report = parse_json_stdout(&ok_out);
    assert_eq!(ok_report["status"], "pass");
    assert!(ok_report["violations"].as_array().unwrap().is_empty());
}

#[test]
fn adversarial_zero_network_cargo_lock_and_dogfooding() {
    let lock_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.lock");
    let lock_text = fs::read_to_string(&lock_path).expect("Cargo.lock must exist");

    let banned = ["reqwest", "hyper", "tokio", "ureq", "rustls", "openssl"];
    for line in lock_text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("name = \"") {
            if let Some(pkg_name) = rest.strip_suffix('"') {
                assert!(
                    !banned.contains(&pkg_name),
                    "banned network crate '{pkg_name}' found in Cargo.lock"
                );
            }
        }
    }

    // Running bitelock gate outside a git repo must exit 2 (EXIT_ERROR)
    let non_git = TempDir::new().expect("tempdir");
    let (non_git_code, _, _) = run_bitelock(non_git.path(), &["gate", "--staged"]);
    assert_eq!(non_git_code, 2, "gate outside git repo must exit 2");

    // End-to-end dogfooding workflow in a clean temp repo
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();
    run_git(dir, &["init"]);
    run_git(dir, &["config", "user.name", "dogfood"]);
    run_git(dir, &["config", "user.email", "dogfood@bitelock.local"]);

    let (init_code, init_out, init_err) = run_bitelock(dir, &["init", "--agents", "all"]);
    assert_eq!(init_code, 0, "init failed: {init_out}\n{init_err}");

    fs::write(dir.join(".project/SPEC.md"), valid_spec_markdown()).unwrap();
    fs::write(dir.join(".project/PROGRESS.md"), valid_progress_markdown()).unwrap();
    run_git(dir, &["add", "."]);
    run_git(dir, &["commit", "--no-verify", "-m", "bootstrap bitelock"]);

    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("src/lib.rs"),
        "pub fn double(x: i32) -> i32 { x * 2 }\n",
    )
    .unwrap();
    run_git(dir, &["add", "src/lib.rs"]);

    let (doc_code, doc_out, doc_err) = run_bitelock(dir, &["doctor", "--format", "json"]);
    assert_eq!(doc_code, 0, "doctor failed: {doc_out}\n{doc_err}");
    assert_eq!(parse_json_stdout(&doc_out)["status"], "pass");

    let (chk_code, chk_out, chk_err) = run_bitelock(dir, &["check", "--staged", "--format", "json"]);
    assert_eq!(chk_code, 0, "check failed: {chk_out}\n{chk_err}");
    assert_eq!(parse_json_stdout(&chk_out)["passed"], true);

    let (gate_code, gate_out, gate_err) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(gate_code, 0, "gate failed: {gate_out}\n{gate_err}");
    assert_eq!(parse_json_stdout(&gate_out)["status"], "pass");

    let (eval_code, eval_out, eval_err) = run_bitelock(dir, &["eval", "--format", "json"]);
    assert_eq!(eval_code, 0, "eval failed: {eval_out}\n{eval_err}");
    assert_eq!(parse_json_stdout(&eval_out)["status"], "pass");
}

#[test]
fn adversarial_git_mv_protected_and_immutable_paths_blocked() {
    let tmp = setup_initialized_repo();
    let dir = tmp.path();

    let policy_json = serde_json::json!({
        "protected_paths": ["config/prod.toml"],
        "test_paths": ["tests/**"],
        "max_changed_files_without_spec": 5,
        "checks": [],
        "custom_diff_rules": []
    });
    fs::write(
        dir.join(".project/RISK_POLICY.json"),
        serde_json::to_string_pretty(&policy_json).unwrap(),
    )
    .unwrap();
    fs::create_dir_all(dir.join("config")).unwrap();
    fs::write(dir.join("config/prod.toml"), "mode = \"production\"\n").unwrap();
    run_git(dir, &["add", ".project/RISK_POLICY.json", "config/prod.toml"]);
    run_git(dir, &["commit", "--no-verify", "-m", "commit protected config"]);

    run_git(dir, &["mv", ".bitelock/PROTOCOL.md", "moved_protocol.md"]);
    run_git(dir, &["mv", "config/prod.toml", "config/renamed.toml"]);

    let (code, stdout, stderr) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(
        code, 1,
        "git mv of protected/immutable paths must block: {stdout}\n{stderr}"
    );
    let report = parse_json_stdout(&stdout);
    assert_eq!(report["status"], "fail");
    let protected_files: Vec<&str> = report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["rule_id"] == "PROTECTED_PATH")
        .filter_map(|v| v["file"].as_str())
        .collect();
    assert!(
        protected_files.contains(&".bitelock/PROTOCOL.md"),
        "expected PROTECTED_PATH for .bitelock/PROTOCOL.md: {protected_files:?}"
    );
    assert!(
        protected_files.contains(&"config/prod.toml"),
        "expected PROTECTED_PATH for config/prod.toml: {protected_files:?}"
    );
}

#[test]
fn adversarial_git_rm_test_file_assertion_deletion_blocked() {
    let tmp = setup_initialized_repo();
    let dir = tmp.path();

    run_git(dir, &["rm", "tests/math_test.rs"]);

    let (code, stdout, stderr) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(
        code, 1,
        "git rm of test file with assertions must block: {stdout}\n{stderr}"
    );
    let report = parse_json_stdout(&stdout);
    assert_eq!(report["status"], "fail");
    assert!(
        report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["rule_id"] == "ANTI_GAMING_ASSERTION_DELETED"
                && v["file"] == "tests/math_test.rs"),
        "expected ANTI_GAMING_ASSERTION_DELETED for tests/math_test.rs: {report}"
    );
}

#[test]
fn adversarial_git_mv_test_file_with_deleted_assertion_blocked() {
    let tmp = setup_initialized_repo();
    let dir = tmp.path();

    run_git(dir, &["mv", "tests/math_test.rs", "src/helper.rs"]);
    fs::write(
        dir.join("src/helper.rs"),
        "#[test]\nfn adds() {\n    assert_eq!(1 + 1, 2);\n}\n",
    )
    .unwrap();
    run_git(dir, &["add", "src/helper.rs"]);

    let (code, stdout, stderr) =
        run_bitelock(dir, &["gate", "--staged", "--format", "json"]);
    assert_eq!(
        code, 1,
        "git mv of test file with deleted assertion must block: {stdout}\n{stderr}"
    );
    let report = parse_json_stdout(&stdout);
    assert_eq!(report["status"], "fail");
    assert!(
        report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["rule_id"] == "ANTI_GAMING_ASSERTION_DELETED"
                && v["file"] == "tests/math_test.rs"),
        "expected ANTI_GAMING_ASSERTION_DELETED for tests/math_test.rs: {report}"
    );
}
