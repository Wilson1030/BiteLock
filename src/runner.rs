use crate::cli::{CheckArgs, OutputFormat};
use crate::dispatch;
use crate::gate::{self, VerifiedReceipt};
use crate::git;
use crate::policy::{CheckCommand, RiskPolicy, Violation};
use crate::process::{self, Invocation, Outcome, Output, PendingTree};
use crate::{EXIT_BLOCK, EXIT_ERROR, EXIT_PASS};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_TAIL_LINES: usize = 20;
const MAX_TAIL_CHARS: usize = 2000;

/// Failure details from a single `policy.checks` command.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckFailure {
    pub name: String,
    pub exit_code: Option<i32>,
    pub tail: String,
}

/// Structured outcome of `bitelock check`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckReport {
    pub passed: bool,
    pub scope: String,
    pub checks_passed: Vec<String>,
    pub failed_check: Option<CheckFailure>,
    pub violations: Vec<Violation>,
    pub receipt: Option<VerifiedReceipt>,
}

fn format_utc_timestamp(now: SystemTime) -> String {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn bounded_failure_tail(stdout: &[u8], stderr: &[u8]) -> String {
    let out_str = String::from_utf8_lossy(stdout);
    let err_str = String::from_utf8_lossy(stderr);
    let combined = match (out_str.trim().is_empty(), err_str.trim().is_empty()) {
        (true, true) => String::new(),
        (false, true) => out_str.into_owned(),
        (true, false) => err_str.into_owned(),
        (false, false) => format!("{}\n{}", out_str.trim_end(), err_str.trim_end()),
    };

    let lines: Vec<&str> = combined.lines().collect();
    let start = lines.len().saturating_sub(MAX_TAIL_LINES);
    let tail = lines[start..].join("\n");
    if tail.len() <= MAX_TAIL_CHARS {
        tail
    } else {
        let mut idx = tail.len().saturating_sub(MAX_TAIL_CHARS);
        while idx < tail.len() && !tail.is_char_boundary(idx) {
            idx += 1;
        }
        tail[idx..].to_string()
    }
}

fn run_single_check_command(repo: &Path, check: &CheckCommand) -> Result<Option<CheckFailure>, String> {
    let output = if let Some(ref args) = check.args {
        let program = dispatch::resolve_executable(&check.cmd, &[repo])?;
        let mut command = Command::new(&program);
        command.args(args).current_dir(repo).stdin(Stdio::null());
        for (k, v) in dispatch::sanitized_child_env(&[]) {
            match v {
                Some(val) => {
                    command.env(k, val);
                }
                None => {
                    command.env_remove(k);
                }
            }
        }
        command.output()
    } else if cfg!(windows) {
        Command::new("cmd")
            .args(["/C", &check.cmd])
            .current_dir(repo)
            .output()
    } else {
        Command::new("sh")
            .args(["-c", &check.cmd])
            .current_dir(repo)
            .output()
    }
    .map_err(|err| format!("failed to spawn check '{}': {err}", check.name))?;

    if output.status.success() {
        Ok(None)
    } else {
        Ok(Some(CheckFailure {
            name: check.name.clone(),
            exit_code: output.status.code(),
            tail: bounded_failure_tail(&output.stdout, &output.stderr),
        }))
    }
}

pub(crate) enum SupervisedCheckError {
    SetupOrIo(String),
    Cleanup {
        source: String,
        pending: Box<PendingTree>,
    },
}

pub(crate) fn remove_stale_receipt(repo: &Path) -> Result<(), String> {
    let path = gate::receipt_path(repo);
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if crate::routing::is_link(&meta) || !meta.is_file() {
                return Err(format!("unsafe receipt path {}", path.display()));
            }
            fs::remove_file(&path)
                .map_err(|err| format!("failed to remove stale receipt {}: {err}", path.display()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("failed to inspect receipt {}: {err}", path.display())),
    }
}

fn safe_log_segment(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_staged_checks_supervised(
    repo: &Path,
    git_exe: &Path,
    policy: &RiskPolicy,
    resolved_programs: &[PathBuf],
    env: &[(OsString, Option<OsString>)],
    log_dir: &Path,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Result<CheckReport, SupervisedCheckError> {
    policy
        .validate_for_dispatch()
        .map_err(|e| SupervisedCheckError::SetupOrIo(e.to_string()))?;
    if resolved_programs.len() != policy.checks.len() {
        return Err(SupervisedCheckError::SetupOrIo(
            "resolved check program count mismatch".to_string(),
        ));
    }
    let repo_canon = repo
        .canonicalize()
        .map(git::strip_verbatim)
        .map_err(|e| SupervisedCheckError::SetupOrIo(format!("canonicalize repo: {e}")))?;
    remove_stale_receipt(&repo_canon).map_err(SupervisedCheckError::SetupOrIo)?;

    let mut checks_passed = Vec::new();
    for (idx, (check, program)) in policy.checks.iter().zip(resolved_programs).enumerate() {
        let prog_canon = program
            .canonicalize()
            .map(git::strip_verbatim)
            .map_err(|e| SupervisedCheckError::SetupOrIo(format!("check '{}': {e}", check.name)))?;
        if prog_canon.starts_with(&repo_canon) {
            return Err(SupervisedCheckError::SetupOrIo(format!(
                "check '{}' executable '{}' cannot reside inside candidate worktree",
                check.name,
                program.display()
            )));
        }
        let args: Vec<OsString> = check
            .args
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(OsString::from)
            .collect();
        let safe_name = safe_log_segment(&check.name);
        let stdout_log = log_dir.join(format!("check-{idx}-{safe_name}.stdout.log"));
        let stderr_log = log_dir.join(format!("check-{idx}-{safe_name}.stderr.log"));
        let report = process::run(
            Invocation {
                program,
                cwd: &repo_canon,
                args: &args,
                env,
            },
            Output::Logs {
                stdout: &stdout_log,
                stderr: &stderr_log,
            },
            timeout,
            cancelled,
        )
        .map_err(|err| match err {
            process::Error::Setup(e) => {
                SupervisedCheckError::SetupOrIo(format!("check '{}' setup failed: {e}", check.name))
            }
            process::Error::Cleanup {
                source, pending, ..
            } => SupervisedCheckError::Cleanup {
                source: format!("check '{}' cleanup unconfirmed: {source}", check.name),
                pending,
            },
        })?;

        if !matches!(report.outcome, Outcome::Exited(s) if s.success()) {
            let exit_code = match report.outcome {
                Outcome::Exited(s) => s.code(),
                _ => None,
            };
            let mut tail = bounded_failure_tail(&report.stdout, &report.stderr);
            if exit_code.is_none() {
                let prefix = format!("supervisor outcome: {}", report.outcome);
                tail = if tail.is_empty() {
                    prefix
                } else {
                    format!("{prefix}\n{tail}")
                };
            }
            return Ok(CheckReport {
                passed: false,
                scope: "staged".to_string(),
                checks_passed,
                failed_check: Some(CheckFailure {
                    name: check.name.clone(),
                    exit_code,
                    tail,
                }),
                violations: Vec::new(),
                receipt: None,
            });
        }
        checks_passed.push(check.name.clone());
    }

    let violations = gate::run_static_checks(&repo_canon, policy, true)
        .map_err(SupervisedCheckError::SetupOrIo)?;
    if !violations.is_empty() {
        return Ok(CheckReport {
            passed: false,
            scope: "staged".to_string(),
            checks_passed,
            failed_check: None,
            violations,
            receipt: None,
        });
    }

    let head = git::run_git_sanitized_checked(
        git_exe,
        &repo_canon,
        &["rev-parse", "--verify", "HEAD^{commit}"],
    )
    .map_err(|e| SupervisedCheckError::SetupOrIo(e.to_string()))?
    .trim()
    .to_string();
    let diff = git::run_git_sanitized_checked(
        git_exe,
        &repo_canon,
        &["diff", "--cached", "--unified=0", "--no-color"],
    )
    .map_err(|e| SupervisedCheckError::SetupOrIo(e.to_string()))?;
    let tree_fingerprint = git::canonical_diff_sha256(&diff);
    let receipt = VerifiedReceipt {
        head,
        scope: "staged".to_string(),
        tree_fingerprint,
        checks_passed: checks_passed.clone(),
        timestamp_utc: format_utc_timestamp(SystemTime::now()),
    };
    write_receipt_atomic(&repo_canon, &receipt).map_err(SupervisedCheckError::SetupOrIo)?;

    Ok(CheckReport {
        passed: true,
        scope: "staged".to_string(),
        checks_passed,
        failed_check: None,
        violations: Vec::new(),
        receipt: Some(receipt),
    })
}

fn write_receipt_atomic(repo: &Path, receipt: &VerifiedReceipt) -> Result<(), String> {
    let target = gate::receipt_path(repo);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }

    let json = serde_json::to_string_pretty(receipt)
        .map_err(|err| format!("failed to serialize receipt: {err}"))?;
    let tmp_name = format!(".verified_receipt.json.tmp.{}", std::process::id());
    let tmp_path = target.with_file_name(tmp_name);

    fs::write(&tmp_path, format!("{json}\n"))
        .map_err(|err| format!("failed to write temp receipt: {err}"))?;

    if let Err(err) = fs::rename(&tmp_path, &target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("failed to finalize receipt {}: {err}", target.display()));
    }

    Ok(())
}

/// Executes all configured policy checks and static gate Checks 1-4 on `repo`,
/// minting `.project/.verified_receipt.json` only when all checks pass cleanly.
pub fn execute_check(repo: &Path, policy: &RiskPolicy, force_staged: bool) -> Result<CheckReport, String> {
    let staged = force_staged || git::has_staged_changes(repo).map_err(|e| e.to_string())?;
    let scope = if staged { "staged" } else { "working" }.to_string();

    let mut checks_passed = Vec::new();
    for check in &policy.checks {
        if let Some(failure) = run_single_check_command(repo, check)? {
            return Ok(CheckReport {
                passed: false,
                scope,
                checks_passed,
                failed_check: Some(failure),
                violations: Vec::new(),
                receipt: None,
            });
        }
        checks_passed.push(check.name.clone());
    }

    let violations = gate::run_static_checks(repo, policy, staged)?;
    if !violations.is_empty() {
        return Ok(CheckReport {
            passed: false,
            scope,
            checks_passed,
            failed_check: None,
            violations,
            receipt: None,
        });
    }

    let head = git::head_sha(repo).map_err(|e| e.to_string())?;
    let diff = if staged {
        git::diff_staged(repo).map_err(|e| e.to_string())?
    } else {
        git::diff_working(repo).map_err(|e| e.to_string())?
    };
    let tree_fingerprint = git::canonical_diff_sha256(&diff);
    let receipt = VerifiedReceipt {
        head,
        scope: scope.clone(),
        tree_fingerprint,
        checks_passed: checks_passed.clone(),
        timestamp_utc: format_utc_timestamp(SystemTime::now()),
    };

    write_receipt_atomic(repo, &receipt)?;

    Ok(CheckReport {
        passed: true,
        scope,
        checks_passed,
        failed_check: None,
        violations: Vec::new(),
        receipt: Some(receipt),
    })
}

/// CLI entrypoint for `bitelock check`.
pub fn run_check(args: &CheckArgs) -> u8 {
    let repo = match git::repo_root(Path::new(".")) {
        Ok(root) => root,
        Err(err) => {
            eprintln!("bitelock check error: {err}");
            return EXIT_ERROR;
        }
    };

    let policy = match RiskPolicy::load(&repo) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("bitelock check error: {err}");
            return EXIT_ERROR;
        }
    };

    let report = match execute_check(&repo, &policy, args.staged) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("bitelock check error: {err}");
            return EXIT_ERROR;
        }
    };

    match args.format {
        OutputFormat::Json => match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("bitelock check error: failed to serialize report: {err}");
                return EXIT_ERROR;
            }
        },
        OutputFormat::Text => {
            if report.passed {
                let fp = report
                    .receipt
                    .as_ref()
                    .map(|r| r.tree_fingerprint.as_str())
                    .unwrap_or("");
                println!(
                    "PASS: {} check(s) passed for {} scope; minted receipt ({}).",
                    report.checks_passed.len(),
                    report.scope,
                    &fp[..fp.len().min(12)]
                );
            } else if let Some(ref failure) = report.failed_check {
                println!(
                    "BLOCKED: check '{}' failed (exit {:?}):",
                    failure.name, failure.exit_code
                );
                if !failure.tail.is_empty() {
                    println!("{}", failure.tail);
                }
            } else {
                println!(
                    "BLOCKED: static gate found {} violation(s):",
                    report.violations.len()
                );
                for v in &report.violations {
                    let loc = match v.line {
                        Some(l) => format!("{}:{}", v.file, l),
                        None => v.file.clone(),
                    };
                    println!("  [{}] {} - {} | fix: {}", v.rule_id, loc, v.reason, v.fix_hint);
                }
            }
        }
    }

    if report.passed {
        EXIT_PASS
    } else {
        EXIT_BLOCK
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate;
    use crate::policy::{GateStatus, RiskPolicy};
    use tempfile::TempDir;

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_repo() -> TempDir {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        git(dir, &["init"]);
        git(dir, &["config", "user.name", "bitelock-test"]);
        git(dir, &["config", "user.email", "test@bitelock.local"]);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-m", "init"]);
        tmp
    }

    #[test]
    fn check_mints_receipt_and_selects_working_or_staged_scope() {
        let tmp = init_repo();
        let dir = tmp.path();

        fs::write(dir.join("src/main.rs"), "fn main() { let _x = 1; }\n").unwrap();

        let policy = RiskPolicy {
            checks: vec![CheckCommand {
                name: "pass_cmd".to_string(),
                cmd: "echo check-ok".to_string(),
                args: None,
            }],
            ..RiskPolicy::default()
        };

        let working_report = execute_check(dir, &policy, false).unwrap();
        assert!(working_report.passed);
        assert_eq!(working_report.scope, "working");
        assert_eq!(working_report.checks_passed, vec!["pass_cmd"]);
        let receipt = working_report.receipt.unwrap();
        assert!(receipt.timestamp_utc.ends_with('Z'));
        assert!(gate::receipt_path(dir).is_file());

        // Stage the change and verify scope switches to staged
        git(dir, &["add", "src/main.rs"]);
        let staged_report = execute_check(dir, &policy, false).unwrap();
        assert!(staged_report.passed);
        assert_eq!(staged_report.scope, "staged");
        assert_eq!(
            gate::evaluate_gate(dir, &policy, true, false)
                .unwrap()
                .status,
            GateStatus::Pass
        );
    }

    #[test]
    fn check_does_not_mint_receipt_when_command_fails() {
        let tmp = init_repo();
        let dir = tmp.path();

        let fail_cmd = if cfg!(windows) {
            "echo boom 1>&2 && exit /b 3"
        } else {
            "echo boom >&2; exit 3"
        };

        let policy = RiskPolicy {
            checks: vec![CheckCommand {
                name: "failing".to_string(),
                cmd: fail_cmd.to_string(),
                args: None,
            }],
            ..RiskPolicy::default()
        };

        let report = execute_check(dir, &policy, false).unwrap();
        assert!(!report.passed);
        let failure = report.failed_check.unwrap();
        assert_eq!(failure.name, "failing");
        assert_eq!(failure.exit_code, Some(3));
        assert!(failure.tail.contains("boom"));
        assert!(report.receipt.is_none());
        assert!(!gate::receipt_path(dir).exists());
    }

    #[test]
    fn check_does_not_mint_receipt_when_static_gate_blocks() {
        let tmp = init_repo();
        let dir = tmp.path();

        let aws = format!("AKIA{}", "1234567890ABCDEF");
        fs::write(
            dir.join("src/main.rs"),
            format!("fn main() {{ let _k = \"{aws}\"; }}\n"),
        )
        .unwrap();
        git(dir, &["add", "src/main.rs"]);

        let policy = RiskPolicy {
            checks: vec![CheckCommand {
                name: "pass_cmd".to_string(),
                cmd: "echo ok".to_string(),
                args: None,
            }],
            ..RiskPolicy::default()
        };

        let report = execute_check(dir, &policy, true).unwrap();
        assert!(!report.passed);
        assert!(report.failed_check.is_none());
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].rule_id, "SECRET_AWS_KEY");
        assert!(report.receipt.is_none());
        assert!(!gate::receipt_path(dir).exists());

        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains(&aws));
    }
}
