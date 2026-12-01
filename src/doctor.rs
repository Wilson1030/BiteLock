use crate::adapters::{
    ensure_gitignore, install_pre_commit_hook, pre_commit_hook_path, sha256_hex,
    write_managed_copy, GITIGNORE_ENTRY, MANAGED_HEADER_PREFIX, MANAGED_HEADER_SUFFIX,
};
use crate::cli::{DoctorArgs, OutputFormat};
use crate::dispatch::{
    self, save_binding_atomic, scan_run_bindings, RepoLock, RunState, TaskBindingRecord,
};
use crate::git::{self, WorktreeEntry};
use crate::merge;
use crate::policy::{list_files_posix, normalize_posix_path, GateReport, GateStatus, RiskPolicy, Violation};
use crate::routing;
use crate::templates;
use crate::{EXIT_BLOCK, EXIT_ERROR, EXIT_PASS};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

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

    // 6. Managed run records, interrupted publications, CLEANUP_PENDING, and owned worktrees
    if git::is_git_repo(dir) {
        audit_git_run_state(dir, &mut violations)?;
    }

    Ok(violations)
}

struct GitContext {
    git_exe: PathBuf,
    repo: PathBuf,
    common_dir: PathBuf,
}

fn open_git_context(dir: &Path) -> Result<GitContext, String> {
    let repo = match routing::repo_root(dir) {
        Ok(r) => git::strip_verbatim(r),
        Err(_) => git::repo_root(dir)
            .map_err(|e| e.to_string())?
            .canonicalize()
            .map(git::strip_verbatim)
            .map_err(|e| format!("failed to canonicalize repo root: {e}"))?,
    };
    let git_exe = dispatch::resolve_executable("git", &[&repo])?;
    let common_dir = git::common_git_dir(&git_exe, &repo)?;
    Ok(GitContext {
        git_exe,
        repo,
        common_dir,
    })
}

fn current_base_head(git_exe: &Path, repo: &Path) -> (Option<String>, Option<String>) {
    let sym = git::run_git_sanitized(git_exe, repo, &["symbolic-ref", "--quiet", "HEAD"])
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let oid = git::run_git_sanitized(git_exe, repo, &["rev-parse", "--verify", "HEAD^{commit}"])
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    (sym, oid)
}

fn non_terminal_task_counts(records: &[TaskBindingRecord]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for rec in records {
        if matches!(
            rec.state,
            RunState::Preparing
                | RunState::Running
                | RunState::ReadyToMerge
                | RunState::CleanupPending
        ) {
            *counts.entry(rec.task_id.clone()).or_insert(0) += 1;
        }
    }
    counts
}

fn check_owned_worktree_integrity(
    ctx: &GitContext,
    rec: &TaskBindingRecord,
    worktrees: &[WorktreeEntry],
) -> Option<(String, String)> {
    let wt_abs = ctx.repo.join(&rec.worktree_path);
    let meta = match fs::symlink_metadata(&wt_abs) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(err) => {
            return Some((
                "doctor.worktree.replaced".to_string(),
                format!("failed to inspect worktree: {err}"),
            ))
        }
    };
    if routing::is_link(&meta) || !meta.is_dir() {
        return Some((
            "doctor.worktree.replaced".to_string(),
            "owned worktree was replaced with a symlink or non-directory".to_string(),
        ));
    }
    let wt_canon = match wt_abs.canonicalize().map(git::strip_verbatim) {
        Ok(c) => c,
        Err(err) => {
            return Some((
                "doctor.worktree.replaced".to_string(),
                format!("cannot canonicalize owned worktree: {err}"),
            ))
        }
    };
    let wt_entry = worktrees.iter().find(|w| w.path == wt_canon);
    if let Err(err) = merge::verify_worktree_owned_inactive_and_clean(
        &ctx.git_exe,
        &ctx.repo,
        &ctx.common_dir,
        &wt_canon,
        wt_entry,
        &rec.worker_ref,
        rec.candidate_oid.as_deref(),
        &rec.scope_files,
        rec.state == RunState::CleanupPending,
    ) {
        let rule = if err.contains("outside owned paths") {
            "doctor.worktree.dirty_outside_scope"
        } else if err.contains("index.lock") || err.contains("in-progress git") {
            "doctor.worktree.active"
        } else {
            "doctor.worktree.replaced"
        };
        return Some((rule.to_string(), err));
    }
    None
}

fn audit_git_run_state(dir: &Path, violations: &mut Vec<Violation>) -> Result<(), String> {
    let ctx = open_git_context(dir)?;
    let scanned = scan_run_bindings(&ctx.common_dir)?;
    let worktrees = git::list_worktrees(&ctx.git_exe, &ctx.repo)?;
    let bitelock_refs = git::list_refs_with_prefix(&ctx.git_exe, &ctx.repo, "refs/heads/bitelock/")?;
    let (base_ref, base_oid) = current_base_head(&ctx.git_exe, &ctx.repo);

    let mut records = Vec::new();
    for item in scanned {
        match item {
            Ok((_, rec)) => records.push(rec),
            Err((path, err)) => {
                let rel = path.to_string_lossy().into_owned();
                let task_hint = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("unknown");
                violations.push(Violation {
                    rule_id: "doctor.run.malformed_record".to_string(),
                    file: rel.clone(),
                    line: None,
                    reason: format!(
                        "task={task_hint} path={rel} ref=unknown malformed binding record: {err}"
                    ),
                    fix_hint: "Inspect or manually remove the corrupted binding record after verifying no active work remains.".to_string(),
                });
            }
        }
    }

    let counts = non_terminal_task_counts(&records);
    let mut known_wt_rels = BTreeSet::new();
    let mut known_refs = BTreeSet::new();

    for rec in &records {
        known_wt_rels.insert(normalize_posix_path(&rec.worktree_path).to_ascii_lowercase());
        known_refs.insert(rec.worker_ref.clone());

        let is_non_terminal = matches!(
            rec.state,
            RunState::Preparing
                | RunState::Running
                | RunState::ReadyToMerge
                | RunState::CleanupPending
        );
        if is_non_terminal && counts.get(&rec.task_id).copied().unwrap_or(0) > 1 {
            violations.push(Violation {
                rule_id: "doctor.run.ambiguous".to_string(),
                file: rec.worktree_path.clone(),
                line: None,
                reason: format!(
                    "task={} path={} ref={} ambiguous: multiple non-terminal records exist across runs",
                    rec.task_id, rec.worktree_path, rec.worker_ref
                ),
                fix_hint: "Inspect run records in .git/bitelock/runs and resolve the duplicate task state manually.".to_string(),
            });
            continue;
        }

        let wt_exists = fs::symlink_metadata(ctx.repo.join(&rec.worktree_path)).is_ok();
        let ref_exists = bitelock_refs.iter().any(|(r, _)| r == &rec.worker_ref);
        let integrity_issue = check_owned_worktree_integrity(&ctx, rec, &worktrees);

        match rec.state {
            RunState::CleanupPending => {
                let integ = rec.integration_oid.as_deref().unwrap_or("none");
                let extra = rec
                    .error
                    .as_deref()
                    .unwrap_or("post-publication cleanup incomplete");
                let integ_detail = integrity_issue
                    .as_ref()
                    .map(|(_, e)| format!("; {e}"))
                    .unwrap_or_default();
                violations.push(Violation {
                    rule_id: "doctor.run.cleanup_pending".to_string(),
                    file: rec.worktree_path.clone(),
                    line: None,
                    reason: format!(
                        "task={} path={} ref={} CLEANUP_PENDING (integration_oid={integ}): {extra}{integ_detail}",
                        rec.task_id, rec.worktree_path, rec.worker_ref
                    ),
                    fix_hint: "Run `bitelock doctor --fix` to complete validated post-publication cleanup without re-merging.".to_string(),
                });
            }
            RunState::ReadyToMerge if rec.integration_oid.is_some() => {
                let integ = rec.integration_oid.as_deref().unwrap_or("none");
                let integ_detail = integrity_issue
                    .as_ref()
                    .map(|(_, e)| format!("; {e}"))
                    .unwrap_or_default();
                violations.push(Violation {
                    rule_id: "doctor.run.interrupted_publication".to_string(),
                    file: rec.worktree_path.clone(),
                    line: None,
                    reason: format!(
                        "task={} path={} ref={} interrupted publication (intended integration_oid={integ}){integ_detail}",
                        rec.task_id, rec.worktree_path, rec.worker_ref
                    ),
                    fix_hint: "Run `bitelock doctor --fix` to reconcile matching published integration OID or clean scratch state.".to_string(),
                });
            }
            RunState::ReadyToMerge => {
                if let Some((rule, err)) = integrity_issue {
                    violations.push(Violation {
                        rule_id: rule,
                        file: rec.worktree_path.clone(),
                        line: None,
                        reason: format!(
                            "task={} path={} ref={} {err}",
                            rec.task_id, rec.worktree_path, rec.worker_ref
                        ),
                        fix_hint: "Resolve unsafe or dirty worktree state manually before running `bitelock merge`.".to_string(),
                    });
                } else if base_ref.as_deref() == Some(rec.base_ref.as_str())
                    && base_oid.as_deref() != Some(rec.base_oid.as_str())
                {
                    violations.push(Violation {
                        rule_id: "doctor.run.stale_record".to_string(),
                        file: rec.worktree_path.clone(),
                        line: None,
                        reason: format!(
                            "task={} path={} ref={} stale READY_TO_MERGE record (base {} moved to {})",
                            rec.task_id,
                            rec.worktree_path,
                            rec.worker_ref,
                            rec.base_oid,
                            base_oid.as_deref().unwrap_or("unknown")
                        ),
                        fix_hint: "Run `bitelock doctor --fix` to clean up stale owned resources and redispatch from the new base.".to_string(),
                    });
                } else if !wt_exists || !ref_exists {
                    violations.push(Violation {
                        rule_id: "doctor.run.stale_record".to_string(),
                        file: rec.worktree_path.clone(),
                        line: None,
                        reason: format!(
                            "task={} path={} ref={} READY_TO_MERGE record is missing its worktree or worker ref",
                            rec.task_id, rec.worktree_path, rec.worker_ref
                        ),
                        fix_hint: "Run `bitelock doctor --fix` to clean up incomplete state.".to_string(),
                    });
                }
            }
            RunState::Preparing | RunState::Running => {
                let integ_detail = integrity_issue
                    .as_ref()
                    .map(|(_, e)| format!("; {e}"))
                    .unwrap_or_default();
                violations.push(Violation {
                    rule_id: "doctor.run.stale_record".to_string(),
                    file: rec.worktree_path.clone(),
                    line: None,
                    reason: format!(
                        "task={} path={} ref={} stale or interrupted dispatch in state {:?}{integ_detail}",
                        rec.task_id, rec.worktree_path, rec.worker_ref, rec.state
                    ),
                    fix_hint: "Run `bitelock doctor --fix` once no active worker is running.".to_string(),
                });
            }
            RunState::Blocked | RunState::Merged => {
                if wt_exists || ref_exists {
                    let integ_detail = integrity_issue
                        .as_ref()
                        .map(|(_, e)| format!("; {e}"))
                        .unwrap_or_default();
                    violations.push(Violation {
                        rule_id: "doctor.run.stale_worktree".to_string(),
                        file: rec.worktree_path.clone(),
                        line: None,
                        reason: format!(
                            "task={} path={} ref={} leftover owned worktree or ref for {:?} record{integ_detail}",
                            rec.task_id, rec.worktree_path, rec.worker_ref, rec.state
                        ),
                        fix_hint: "Run `bitelock doctor --fix` to remove verified inactive residue.".to_string(),
                    });
                }
            }
        }
    }

    // Check managed scratch worktrees & refs.
    let wt_root = ctx.repo.join(".bitelock").join("worktrees");
    if let Ok(rd) = fs::read_dir(&wt_root) {
        for entry in rd.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let rel = format!(".bitelock/worktrees/{name}");
            if name.starts_with(merge::MERGE_SCRATCH_WT_PREFIX) {
                violations.push(Violation {
                    rule_id: "doctor.merge.scratch_leftover".to_string(),
                    file: rel.clone(),
                    line: None,
                    reason: format!(
                        "task=merge path={rel} ref=bitelock/{} leftover managed integration scratch worktree",
                        name.trim_start_matches('_')
                    ),
                    fix_hint: "Run `bitelock doctor --fix` to clean up verified inactive scratch state.".to_string(),
                });
            } else if !known_wt_rels.contains(&rel.to_ascii_lowercase()) {
                violations.push(Violation {
                    rule_id: "doctor.worktree.unknown".to_string(),
                    file: rel.clone(),
                    line: None,
                    reason: format!(
                        "task=unknown path={rel} ref=unknown unknown or unowned entry under .bitelock/worktrees"
                    ),
                    fix_hint: "Inspect manually; `bitelock doctor --fix` refuses to remove unknown state.".to_string(),
                });
            }
        }
    }

    for (ref_name, _) in &bitelock_refs {
        if ref_name.starts_with(merge::MERGE_SCRATCH_REF_PREFIX) {
            violations.push(Violation {
                rule_id: "doctor.merge.scratch_leftover".to_string(),
                file: ".bitelock/worktrees".to_string(),
                line: None,
                reason: format!(
                    "task=merge path=.bitelock/worktrees ref={ref_name} leftover managed scratch branch"
                ),
                fix_hint: "Run `bitelock doctor --fix` to remove leftover scratch ref.".to_string(),
            });
        } else if !known_refs.contains(ref_name) {
            violations.push(Violation {
                rule_id: "doctor.ref.unknown".to_string(),
                file: ".bitelock/worktrees".to_string(),
                line: None,
                reason: format!(
                    "task=unknown path=none ref={ref_name} unknown or unowned bitelock branch ref"
                ),
                fix_hint: "Inspect manually; `bitelock doctor --fix` refuses to delete unknown refs.".to_string(),
            });
        }
    }

    Ok(())
}

fn repair_git_run_state(dir: &Path) -> Result<(), String> {
    let ctx = open_git_context(dir)?;
    let lock = match RepoLock::acquire(&ctx.common_dir) {
        Ok(l) => l,
        Err(msg) if msg.contains("another bitelock operation holds the repository lock") => {
            // Active bitelock operation in progress: refuse cleanup silently so audit reports state.
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    let common_dir = lock.common_dir().to_path_buf();

    // Refuse run/worktree recovery if base checkout has an active git op or index.lock.
    if let Ok(base_git_dir) = git::git_dir(&ctx.git_exe, &ctx.repo) {
        if base_git_dir.join("index.lock").exists()
            || git::has_in_progress_git_op(&base_git_dir).is_some()
        {
            return Ok(());
        }
    }

    // Best-effort cleanup of verified inactive managed scratch worktrees/refs.
    let _ = merge::cleanup_all_managed_scratch(&ctx.git_exe, &ctx.repo, &common_dir);

    let scanned = scan_run_bindings(&common_dir)?;
    let mut records: Vec<TaskBindingRecord> = scanned.into_iter().flatten().map(|(_, r)| r).collect();
    let counts = non_terminal_task_counts(&records);
    let (base_ref, base_oid) = current_base_head(&ctx.git_exe, &ctx.repo);
    let mut worktrees = git::list_worktrees(&ctx.git_exe, &ctx.repo)?;

    for rec in &mut records {
        let is_non_terminal = matches!(
            rec.state,
            RunState::Preparing
                | RunState::Running
                | RunState::ReadyToMerge
                | RunState::CleanupPending
        );
        if is_non_terminal && counts.get(&rec.task_id).copied().unwrap_or(0) > 1 {
            // Refuse ambiguous state.
            continue;
        }

        match rec.state {
            RunState::CleanupPending => {
                let Some(cur_base_ref) = base_ref.as_deref() else {
                    continue;
                };
                let Some(cur_base_oid) = base_oid.as_deref() else {
                    continue;
                };
                if rec.base_ref != cur_base_ref {
                    continue;
                }
                let (Some(integ), Some(cand)) =
                    (rec.integration_oid.as_deref(), rec.candidate_oid.as_deref())
                else {
                    continue;
                };
                if merge::verify_published_integration_commit(
                    &ctx.git_exe,
                    &ctx.repo,
                    cur_base_oid,
                    integ,
                    &rec.base_oid,
                    cand,
                )
                .is_err()
                {
                    continue;
                }
                if merge::verify_and_cleanup_task_worktree_and_ref(
                    &ctx.git_exe,
                    &ctx.repo,
                    &common_dir,
                    rec,
                    cand,
                    &worktrees,
                )
                .is_ok()
                {
                    rec.state = RunState::Merged;
                    rec.error = None;
                    let _ = save_binding_atomic(&common_dir, rec);
                }
            }
            RunState::ReadyToMerge if rec.integration_oid.is_some() => {
                let (Some(cur_base_ref), Some(cur_base_oid)) =
                    (base_ref.as_deref(), base_oid.as_deref())
                else {
                    continue;
                };
                if rec.base_ref != cur_base_ref {
                    continue;
                }
                let (Some(integ), Some(cand)) =
                    (rec.integration_oid.clone(), rec.candidate_oid.clone())
                else {
                    continue;
                };
                if merge::verify_published_integration_commit(
                    &ctx.git_exe,
                    &ctx.repo,
                    cur_base_oid,
                    &integ,
                    &rec.base_oid,
                    &cand,
                )
                .is_ok()
                {
                    if merge::verify_and_cleanup_task_worktree_and_ref(
                        &ctx.git_exe,
                        &ctx.repo,
                        &common_dir,
                        rec,
                        &cand,
                        &worktrees,
                    )
                    .is_ok()
                    {
                        rec.state = RunState::Merged;
                        rec.error = None;
                        let _ = save_binding_atomic(&common_dir, rec);
                    }
                } else if cur_base_oid == rec.base_oid {
                    // Interrupted before publication; restore clean READY_TO_MERGE if worktree is intact.
                    if check_owned_worktree_integrity(&ctx, rec, &worktrees).is_none() {
                        rec.integration_oid = None;
                        rec.selected_task_ids = None;
                        let _ = save_binding_atomic(&common_dir, rec);
                    }
                } else {
                    // Base moved elsewhere; clean stale owned resources if verified inactive & clean.
                    if merge::verify_and_cleanup_task_worktree_and_ref(
                        &ctx.git_exe,
                        &ctx.repo,
                        &common_dir,
                        rec,
                        &cand,
                        &worktrees,
                    )
                    .is_ok()
                    {
                        rec.state = RunState::Blocked;
                        rec.error = Some(
                            "interrupted publication became stale after base moved; cleaned by doctor --fix"
                                .to_string(),
                        );
                        let _ = save_binding_atomic(&common_dir, rec);
                    }
                }
            }
            RunState::ReadyToMerge => {
                let stale_moved = base_ref.as_deref() == Some(rec.base_ref.as_str())
                    && base_oid.as_deref() != Some(rec.base_oid.as_str());
                let wt_exists = fs::symlink_metadata(ctx.repo.join(&rec.worktree_path)).is_ok();
                let ref_oid = git::resolve_ref_optional(&ctx.git_exe, &ctx.repo, &rec.worker_ref)
                    .ok()
                    .flatten();
                if stale_moved || !wt_exists || ref_oid.is_none() {
                    let cand = rec.candidate_oid.clone().unwrap_or_default();
                    if merge::verify_and_cleanup_task_worktree_and_ref(
                        &ctx.git_exe,
                        &ctx.repo,
                        &common_dir,
                        rec,
                        &cand,
                        &worktrees,
                    )
                    .is_ok()
                    {
                        rec.state = RunState::Blocked;
                        rec.error = Some(
                            "stale READY_TO_MERGE record cleaned by doctor --fix".to_string(),
                        );
                        let _ = save_binding_atomic(&common_dir, rec);
                    }
                }
            }
            RunState::Preparing | RunState::Running => {
                let expected_oid = git::resolve_ref_optional(&ctx.git_exe, &ctx.repo, &rec.worker_ref)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| rec.base_oid.clone());
                if merge::verify_and_cleanup_task_worktree_and_ref(
                    &ctx.git_exe,
                    &ctx.repo,
                    &common_dir,
                    rec,
                    &expected_oid,
                    &worktrees,
                )
                .is_ok()
                {
                    rec.state = RunState::Blocked;
                    rec.error =
                        Some("stale interrupted run cleaned by doctor --fix".to_string());
                    let _ = save_binding_atomic(&common_dir, rec);
                }
            }
            RunState::Blocked | RunState::Merged => {
                let wt_exists = fs::symlink_metadata(ctx.repo.join(&rec.worktree_path)).is_ok();
                let ref_oid = git::resolve_ref_optional(&ctx.git_exe, &ctx.repo, &rec.worker_ref)
                    .ok()
                    .flatten();
                if wt_exists || ref_oid.is_some() {
                    let expected_oid = rec
                        .candidate_oid
                        .clone()
                        .or(ref_oid)
                        .unwrap_or_else(|| rec.base_oid.clone());
                    let _ = merge::verify_and_cleanup_task_worktree_and_ref(
                        &ctx.git_exe,
                        &ctx.repo,
                        &common_dir,
                        rec,
                        &expected_oid,
                        &worktrees,
                    );
                }
            }
        }
        worktrees = git::list_worktrees(&ctx.git_exe, &ctx.repo)?;
    }

    Ok(())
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

    // Repair verified inactive owned worktrees, scratch state, and pending cleanups
    if git::is_git_repo(dir) {
        repair_git_run_state(dir)?;
    }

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
        assert_eq!(report.status, GateStatus::Fail);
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
        assert_eq!(drifted.status, GateStatus::Fail);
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
        assert_eq!(report.status, GateStatus::Fail);
        assert!(report
            .violations
            .iter()
            .any(|v| v.rule_id == "doctor.policy.invalid"));
    }
}
