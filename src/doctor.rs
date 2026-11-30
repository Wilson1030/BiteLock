use crate::adapters::{
    ensure_gitignore, install_pre_commit_hook, pre_commit_hook_path, sha256_hex,
    write_managed_copy, GITIGNORE_ENTRY, MANAGED_HEADER_PREFIX, MANAGED_HEADER_SUFFIX,
};
use crate::cli::{DoctorArgs, OutputFormat};
use crate::git;
use crate::policy::{list_files_posix, normalize_posix_path, GateReport, GateStatus, RiskPolicy, Violation};
use crate::templates;
use crate::{EXIT_BLOCK, EXIT_ERROR, EXIT_PASS};
use std::fs;
use std::path::Path;

/// CLI entrypoint for `bitelock doctor [--fix]`.
pub fn run_doctor(args: &DoctorArgs) -> u8 {
    let dir = match std::env::current_dir() {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock doctor: failed to determine current directory: {err}");
            return EXIT_ERROR;
        }
    };

    let report = match run_doctor_in(&dir, args.fix) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("bitelock doctor: {err}");
            return EXIT_ERROR;
        }
    };

    match args.format {
        OutputFormat::Json => match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("bitelock doctor: failed to serialize report: {err}");
                return EXIT_ERROR;
            }
        },
        OutputFormat::Text => {
            if report.status == GateStatus::Pass {
                println!("bitelock doctor: PASS (0 issues)");
            } else {
                println!(
                    "bitelock doctor: ISSUES FOUND ({} violation(s))",
                    report.violations.len()
                );
                for v in &report.violations {
                    println!(
                        "  [{}] {}: {} (fix: {})",
                        v.rule_id, v.file, v.reason, v.fix_hint
                    );
                }
            }
        }
    }

    if report.status == GateStatus::Pass {
        EXIT_PASS
    } else {
        EXIT_BLOCK
    }
}

fn parse_managed_copy_sha256(content: &str) -> Option<(&str, &str)> {
    let first_newline = content.find('\n')?;
    let first_line = content[..first_newline].trim_end_matches('\r');
    let rest = first_line.strip_prefix(MANAGED_HEADER_PREFIX)?;
    let hex = rest.strip_suffix(MANAGED_HEADER_SUFFIX)?.trim();
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some((hex, &content[first_newline + 1..]))
    } else {
        None
    }
}

fn check_template_file(
    dir: &Path,
    rel_path: &str,
    expected_content: &str,
    missing_rule: &str,
    drift_rule: &str,
    violations: &mut Vec<Violation>,
) {
    let full_path = dir.join(rel_path);
    if !full_path.is_file() {
        violations.push(Violation {
            rule_id: missing_rule.to_string(),
            file: rel_path.to_string(),
            line: None,
            reason: format!("missing required bitelock template {rel_path}"),
            fix_hint: "Run `bitelock doctor --fix` or `bitelock init`".to_string(),
        });
        return;
    }

    match fs::read(&full_path) {
        Ok(bytes) => {
            let actual_sha = sha256_hex(&bytes);
            let expected_sha = sha256_hex(expected_content.as_bytes());
            if actual_sha != expected_sha {
                violations.push(Violation {
                    rule_id: drift_rule.to_string(),
                    file: rel_path.to_string(),
                    line: None,
                    reason: format!(
                        "{rel_path} SHA-256 ({actual_sha}) differs from embedded template ({expected_sha})"
                    ),
                    fix_hint: "Run `bitelock doctor --fix` to restore embedded template".to_string(),
                });
            }
        }
        Err(err) => {
            violations.push(Violation {
                rule_id: drift_rule.to_string(),
                file: rel_path.to_string(),
                line: None,
                reason: format!("failed to read {rel_path}: {err}"),
                fix_hint: "Check file permissions and run `bitelock doctor --fix`".to_string(),
            });
        }
    }
}

fn audit_repo(dir: &Path) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();

    // 1. RISK_POLICY.json exists, parses, and validates
    match RiskPolicy::find_policy_path(dir) {
        None => {
            violations.push(Violation {
                rule_id: "doctor.policy.missing".to_string(),
                file: ".project/RISK_POLICY.json".to_string(),
                line: None,
                reason: "no RISK_POLICY.json found in .bitelock/, .project/, or repo root"
                    .to_string(),
                fix_hint: "Run `bitelock init` or create .project/RISK_POLICY.json".to_string(),
            });
        }
        Some(policy_path) => {
            if let Err(err) = RiskPolicy::from_file(&policy_path) {
                let rel = policy_path
                    .strip_prefix(dir)
                    .map(|p| normalize_posix_path(&p.to_string_lossy()))
                    .unwrap_or_else(|_| policy_path.to_string_lossy().into_owned());
                violations.push(Violation {
                    rule_id: "doctor.policy.invalid".to_string(),
                    file: rel,
                    line: None,
                    reason: err.to_string(),
                    fix_hint: "Fix JSON syntax or invalid globs/regexes in RISK_POLICY.json"
                        .to_string(),
                });
            }
        }
    }

    // 2. .bitelock/PROTOCOL.md and 4 embedded skills match embedded template SHA-256
    check_template_file(
        dir,
        ".bitelock/PROTOCOL.md",
        templates::PROTOCOL_MD,
        "doctor.protocol.missing",
        "doctor.protocol.drift",
        &mut violations,
    );

    for (name, body) in templates::SKILLS {
        let rel = format!(".bitelock/skills/{name}");
        check_template_file(
            dir,
            &rel,
            body,
            "doctor.skill.missing",
            "doctor.skill.drift",
            &mut violations,
        );
    }

    // 3. Any managed copy file containing `<!-- bitelock:managed sha256=... -->` has no drift
    // against `.bitelock/PROTOCOL.md`.
    let protocol_path = dir.join(".bitelock/PROTOCOL.md");
    let protocol_sha = if protocol_path.is_file() {
        fs::read(&protocol_path)
            .map(|b| sha256_hex(&b))
            .unwrap_or_else(|_| sha256_hex(templates::PROTOCOL_MD.as_bytes()))
    } else {
        sha256_hex(templates::PROTOCOL_MD.as_bytes())
    };

    for rel_file in list_files_posix(dir) {
        let full = dir.join(&rel_file);
        if let Ok(content) = fs::read_to_string(&full) {
            if let Some((header_hex, body)) = parse_managed_copy_sha256(&content) {
                let body_sha = sha256_hex(body.as_bytes());
                if !header_hex.eq_ignore_ascii_case(&protocol_sha) || body_sha != protocol_sha {
                    violations.push(Violation {
                        rule_id: "doctor.managed_copy.drift".to_string(),
                        file: rel_file,
                        line: Some(1),
                        reason: "managed copy header or body has drifted from .bitelock/PROTOCOL.md"
                            .to_string(),
                        fix_hint: "Run `bitelock doctor --fix` to refresh managed copies"
                            .to_string(),
                    });
                }
            }
        }
    }

    // 4. Git pre-commit hook check (when inside a Git repo)
    if git::is_git_repo(dir) {
        let hook_path = pre_commit_hook_path(dir);
        let hook_ok = hook_path.is_file()
            && fs::read_to_string(&hook_path)
                .map(|c| c.contains("bitelock gate --staged"))
                .unwrap_or(false);
        if !hook_ok {
            violations.push(Violation {
                rule_id: "doctor.hook.missing".to_string(),
                file: ".git/hooks/pre-commit".to_string(),
                line: None,
                reason: ".git/hooks/pre-commit is missing or does not invoke `bitelock gate --staged`"
                    .to_string(),
                fix_hint: "Run `bitelock doctor --fix` to install the pre-commit hook".to_string(),
            });
        }
    }

    // 5. .gitignore contains .project/.verified_receipt.json
    let gitignore_path = dir.join(".gitignore");
    let gitignore_ok = gitignore_path.is_file()
        && fs::read_to_string(&gitignore_path)
            .map(|c| {
                c.lines().any(|line| {
                    let t = line.trim();
                    t == GITIGNORE_ENTRY || t == "/.project/.verified_receipt.json"
                })
            })
            .unwrap_or(false);
    if !gitignore_ok {
        violations.push(Violation {
            rule_id: "doctor.gitignore.missing".to_string(),
            file: ".gitignore".to_string(),
            line: None,
            reason: format!(".gitignore does not contain {GITIGNORE_ENTRY}"),
            fix_hint: "Run `bitelock doctor --fix` to update .gitignore".to_string(),
        });
    }

    Ok(violations)
}

fn write_template(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
    }
    fs::write(path, content).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

fn repair_repo(dir: &Path) -> Result<(), String> {
    // Restore embedded .bitelock/ templates
    let protocol_path = dir.join(".bitelock/PROTOCOL.md");
    write_template(&protocol_path, templates::PROTOCOL_MD)?;

    let runners_path = dir.join(".bitelock/runners.json");
    if !runners_path.is_file() {
        write_template(&runners_path, templates::RUNNERS_JSON)?;
    }

    for (name, body) in templates::SKILLS {
        write_template(&dir.join(".bitelock/skills").join(name), body)?;
    }

    // Refresh any managed copy files
    for rel_file in list_files_posix(dir) {
        let full = dir.join(&rel_file);
        if let Ok(content) = fs::read_to_string(&full) {
            if parse_managed_copy_sha256(&content).is_some() {
                write_managed_copy(&protocol_path, &full)?;
            }
        }
    }

    // Repair git hook if inside a git repo
    if git::is_git_repo(dir) {
        install_pre_commit_hook(dir, false)?;
    }

    // Repair .gitignore
    ensure_gitignore(dir, false)?;

    Ok(())
}

/// Audits `dir` for bitelock installation health and drift, optionally repairing issues when
/// `fix` is `true`.
pub fn run_doctor_in(dir: &Path, fix: bool) -> Result<GateReport, String> {
    if fix {
        repair_repo(dir)?;
    }
    let violations = audit_repo(dir)?;
    Ok(GateReport::from_violations(violations))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::init_repo;
    use crate::cli::InitArgs;
    use std::process::Command;

    fn git_init(dir: &Path) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .arg("init")
            .output()
            .expect("git init must execute");
        assert!(
            out.status.success(),
            "git init failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn setup_initialized_repo() -> tempfile::TempDir {
        let tmp = tempfile::TempDir::new().unwrap();
        git_init(tmp.path());
        let args = InitArgs {
            agents: "all".to_string(),
            dry_run: false,
            allow_non_git: false,
        };
        init_repo(tmp.path(), &args).unwrap();
        tmp
    }

    #[test]
    fn healthy_repo_passes_doctor() {
        let tmp = setup_initialized_repo();
        let report = run_doctor_in(tmp.path(), false).unwrap();
        assert_eq!(report.status, GateStatus::Pass, "{:?}", report.violations);
        assert!(report.violations.is_empty());
    }

    #[test]
    fn doctor_detects_drifted_protocol_and_missing_hook_and_fix_repairs_both() {
        let tmp = setup_initialized_repo();

        // Drift .bitelock/PROTOCOL.md and delete pre-commit hook
        fs::write(tmp.path().join(".bitelock/PROTOCOL.md"), "# tampered\n").unwrap();
        let hook_path = pre_commit_hook_path(tmp.path());
        fs::remove_file(&hook_path).unwrap();

        let report = run_doctor_in(tmp.path(), false).unwrap();
        assert_eq!(report.status, GateStatus::Block);
        assert!(report
            .violations
            .iter()
            .any(|v| v.rule_id == "doctor.protocol.drift"));
        assert!(report
            .violations
            .iter()
            .any(|v| v.rule_id == "doctor.hook.missing"));

        let fixed = run_doctor_in(tmp.path(), true).unwrap();
        assert_eq!(fixed.status, GateStatus::Pass, "{:?}", fixed.violations);
        assert!(fixed.violations.is_empty());
        assert_eq!(
            fs::read_to_string(tmp.path().join(".bitelock/PROTOCOL.md")).unwrap(),
            templates::PROTOCOL_MD
        );
        assert!(hook_path.is_file());
    }

    #[test]
    fn doctor_detects_and_repairs_drifted_managed_copy() {
        let tmp = setup_initialized_repo();
        let copy_path = tmp.path().join("AGENTS.bitelock.md");
        write_managed_copy(&tmp.path().join(".bitelock/PROTOCOL.md"), &copy_path).unwrap();

        // Healthy right after creation
        let report = run_doctor_in(tmp.path(), false).unwrap();
        assert_eq!(report.status, GateStatus::Pass, "{:?}", report.violations);

        // Tamper with managed copy body
        let stale = format!(
            "{MANAGED_HEADER_PREFIX}{}{MANAGED_HEADER_SUFFIX}\n# stale\n",
            "0".repeat(64)
        );
        fs::write(&copy_path, stale).unwrap();

        let drifted = run_doctor_in(tmp.path(), false).unwrap();
        assert_eq!(drifted.status, GateStatus::Block);
        assert!(drifted
            .violations
            .iter()
            .any(|v| v.rule_id == "doctor.managed_copy.drift"));

        let fixed = run_doctor_in(tmp.path(), true).unwrap();
        assert_eq!(fixed.status, GateStatus::Pass, "{:?}", fixed.violations);
    }

    #[test]
    fn doctor_reports_invalid_policy_even_with_fix() {
        let tmp = setup_initialized_repo();
        fs::write(tmp.path().join(".project/RISK_POLICY.json"), "{ not valid json").unwrap();

        let report = run_doctor_in(tmp.path(), true).unwrap();
        assert_eq!(report.status, GateStatus::Block);
        assert!(report
            .violations
            .iter()
            .any(|v| v.rule_id == "doctor.policy.invalid"));
    }
}
