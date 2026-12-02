use crate::adapters::sha256_hex;
use crate::cli::MergeArgs;
use crate::dispatch::{
    self, ensure_link_safe_subdir, is_hex_oid, load_policy_read_only, save_binding_atomic,
    scan_run_bindings, verify_clean_base_checkout, verify_pinned_policy, verify_staged_candidate,
    RepoLock, RunState, TaskBindingRecord,
};
use crate::gate::{self, VerifiedReceipt};
use crate::git::{self, WorktreeEntry};
use crate::policy::{is_immutable_protected_path, normalize_posix_path, compile_globset};
use crate::routing::{self, RoutingError, RunnerConfig};
use crate::runner;
use crate::{EXIT_BLOCK, EXIT_ERROR, EXIT_PASS};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static NEXT_MERGE_SEQ: AtomicU64 = AtomicU64::new(0);
const DEFAULT_MERGE_CHECK_TIMEOUT_SECS: u64 = 600;
pub(crate) const MERGE_SCRATCH_WT_PREFIX: &str = "_merge-";
pub(crate) const MERGE_SCRATCH_REF_PREFIX: &str = "refs/heads/bitelock/merge-";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Selector {
    All,
    Task(String),
}

/// CLI entrypoint for `bitelock merge [--all | --task TXX]`.
pub fn run_merge(args: &MergeArgs) -> u8 {
    let selector = match (args.all, args.task.as_deref()) {
        (true, None) => Selector::All,
        (false, Some(tid)) => {
            if !matches!(tid.as_bytes(), [b'T', b'0'..=b'9', b'0'..=b'9']) {
                eprintln!("bitelock merge error: invalid task ID {tid:?} (expected TXX)");
                return EXIT_ERROR;
            }
            Selector::Task(tid.to_string())
        }
        _ => {
            eprintln!("bitelock merge error: specify exactly one of --all or --task TXX");
            return EXIT_ERROR;
        }
    };

    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock merge error: failed to determine current directory: {err}");
            return EXIT_ERROR;
        }
    };
    let repo = match routing::repo_root(&cwd) {
        Ok(r) => git::strip_verbatim(r),
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock merge blocked: {msg}");
            return EXIT_BLOCK;
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock merge error: {msg}");
            return EXIT_ERROR;
        }
    };
    let git_exe = match dispatch::resolve_executable("git", &[&repo]) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("bitelock merge error: {err}");
            return EXIT_ERROR;
        }
    };
    let top = match git::run_git_sanitized_checked(&git_exe, &repo, &["rev-parse", "--show-toplevel"])
    {
        Ok(t) => t,
        Err(err) => {
            eprintln!("bitelock merge error: {err}");
            return EXIT_ERROR;
        }
    };
    if Path::new(top.trim())
        .canonicalize()
        .map(git::strip_verbatim)
        .ok()
        .as_deref()
        != Some(repo.as_path())
    {
        eprintln!("bitelock merge error: repository root mismatch");
        return EXIT_ERROR;
    }

    let common_dir = match git::common_git_dir(&git_exe, &repo) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock merge error: {err}");
            return EXIT_ERROR;
        }
    };
    let base_git_dir = match git::git_dir(&git_exe, &repo) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock merge error: {err}");
            return EXIT_ERROR;
        }
    };
    let lock = match RepoLock::acquire(&common_dir) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("bitelock merge error: {err}");
            return EXIT_ERROR;
        }
    };
    let common_dir = lock.common_dir().to_path_buf();

    let (base_ref, base_oid) = match verify_clean_base_checkout(&git_exe, &repo, &base_git_dir) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("bitelock merge blocked: {err}");
            return EXIT_BLOCK;
        }
    };

    let scanned = match scan_run_bindings(&common_dir) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("bitelock merge error: {err}");
            return EXIT_ERROR;
        }
    };

    let mut records = Vec::new();
    for item in scanned {
        match item {
            Ok((_, rec)) => records.push(rec),
            Err((path, err)) => {
                let relevant = match &selector {
                    Selector::All => true,
                    Selector::Task(tid) => {
                        path.file_stem().and_then(|s| s.to_str()) == Some(tid.as_str())
                            || fs::read_to_string(&path)
                                .ok()
                                .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                                .and_then(|v| v.get("task_id").and_then(|t| t.as_str()).map(|t| t == tid))
                                .unwrap_or(false)
                    }
                };
                if relevant {
                    eprintln!(
                        "bitelock merge blocked: malformed or inconsistent run binding {}: {err}",
                        path.display()
                    );
                    return EXIT_BLOCK;
                }
            }
        }
    }

    // Handle CLEANUP_PENDING or already-published interrupted records without re-merging.
    if let Some(code) = handle_pending_cleanup_or_interrupted(
        &git_exe,
        &repo,
        &common_dir,
        &base_ref,
        &base_oid,
        &selector,
        &mut records,
    ) {
        return code;
    }

    // Select READY_TO_MERGE records matching selector.
    let selected_indices = match select_ready_indices(&selector, &base_ref, &base_oid, &records) {
        Ok(idxs) => idxs,
        Err(msg) => {
            eprintln!("bitelock merge blocked: {msg}");
            return EXIT_BLOCK;
        }
    };

    // Load & verify current trusted policy from base checkout.
    let (policy_rel, policy_bytes, policy) = match load_policy_read_only(&repo) {
        Ok(Some(v)) => v,
        Ok(None) => {
            eprintln!("bitelock merge error: missing RISK_POLICY.json");
            return EXIT_ERROR;
        }
        Err(code) => return code,
    };
    if let Err(err) = policy.validate_for_dispatch() {
        eprintln!("bitelock merge error: {err}");
        return EXIT_ERROR;
    }
    if let Err(err) = verify_pinned_policy(&git_exe, &repo, &base_oid, &policy_rel, &policy_bytes) {
        eprintln!("bitelock merge blocked: {err}");
        return EXIT_BLOCK;
    }
    let policy_sha256 = sha256_hex(&policy_bytes);
    let check_names: Vec<String> = policy.checks.iter().map(|c| c.name.clone()).collect();

    let mut resolved_checks = Vec::with_capacity(policy.checks.len());
    for check in &policy.checks {
        match dispatch::resolve_executable(&check.cmd, &[&repo]) {
            Ok(p) => resolved_checks.push(p),
            Err(err) => {
                eprintln!(
                    "bitelock merge error: check '{}': {err}",
                    check.name
                );
                return EXIT_ERROR;
            }
        }
    }

    let check_timeout = match resolve_merge_timeout(&repo) {
        Ok(t) => t,
        Err(code) => return code,
    };

    let worktrees = match git::list_worktrees(&git_exe, &repo) {
        Ok(w) => w,
        Err(err) => {
            eprintln!("bitelock merge error: {err}");
            return EXIT_ERROR;
        }
    };

    // Refuse if leftover managed scratch worktrees or scratch refs exist before merge.
    if let Err(msg) = ensure_no_leftover_scratch(&git_exe, &repo, &worktrees) {
        eprintln!("bitelock merge blocked: {msg}");
        return EXIT_BLOCK;
    }

    // Strict preflight on every selected task before touching destination.
    let protected_glob = match compile_protected_glob(&policy.protected_paths) {
        Ok(g) => g,
        Err(err) => {
            eprintln!("bitelock merge error: {err}");
            return EXIT_ERROR;
        }
    };

    let mut verified_candidates: Vec<(usize, PathBuf, String, Vec<String>)> =
        Vec::with_capacity(selected_indices.len());
    let mut seen_scope_folded: HashMap<String, String> = HashMap::new();
    let mut seen_changed_folded: HashMap<String, String> = HashMap::new();

    for &idx in &selected_indices {
        let rec = &records[idx];
        match preflight_candidate(
            &git_exe,
            &repo,
            &common_dir,
            &base_ref,
            &base_oid,
            &policy_rel,
            &policy_sha256,
            &check_names,
            &protected_glob,
            &worktrees,
            rec,
        ) {
            Ok((wt_canon, candidate_oid, changed_paths)) => {
                for sp in &rec.scope_files {
                    let folded = normalize_posix_path(sp).to_ascii_lowercase();
                    if let Some(prev) = seen_scope_folded.insert(folded, rec.task_id.clone()) {
                        eprintln!(
                            "bitelock merge blocked: overlapping scope_files path {:?} between {} and {}",
                            sp, prev, rec.task_id
                        );
                        return EXIT_BLOCK;
                    }
                }
                for cp in &changed_paths {
                    let folded = cp.to_ascii_lowercase();
                    if let Some(prev) = seen_changed_folded.insert(folded, rec.task_id.clone()) {
                        eprintln!(
                            "bitelock merge blocked: overlapping changed path {:?} between {} and {}",
                            cp, prev, rec.task_id
                        );
                        return EXIT_BLOCK;
                    }
                }
                verified_candidates.push((idx, wt_canon, candidate_oid, changed_paths));
            }
            Err(msg) => {
                eprintln!("bitelock merge blocked ({}): {msg}", rec.task_id);
                return EXIT_BLOCK;
            }
        }
    }

    let selected_ids: Vec<String> = selected_indices
        .iter()
        .map(|&idx| records[idx].task_id.clone())
        .collect();
    let candidate_oids: Vec<String> = verified_candidates
        .iter()
        .map(|(_, _, oid, _)| oid.clone())
        .collect();

    // Scratch-worktree integrated verification.
    let merge_id = allocate_merge_id(&repo);
    let scratch_rel = format!(".bitelock/worktrees/_{merge_id}");
    let scratch_branch_short = format!("bitelock/{merge_id}");
    let scratch_ref = format!("refs/heads/{scratch_branch_short}");

    let wt_parent = match ensure_link_safe_subdir(&repo, ".bitelock/worktrees") {
        Ok(p) => p,
        Err(err) => {
            eprintln!("bitelock merge error: {err}");
            return EXIT_ERROR;
        }
    };
    let scratch_abs = wt_parent.join(format!("_{merge_id}"));
    if fs::symlink_metadata(&scratch_abs).is_ok() {
        eprintln!(
            "bitelock merge error: scratch worktree path already exists: {}",
            scratch_abs.display()
        );
        return EXIT_ERROR;
    }

    let log_dir = match ensure_link_safe_subdir(&repo, &format!(".project/logs/{merge_id}")) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock merge error: {err}");
            return EXIT_ERROR;
        }
    };

    let scratch_str = scratch_abs.to_string_lossy().into_owned();
    if let Err(err) = git::run_git_sanitized_checked(
        &git_exe,
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            &scratch_branch_short,
            &scratch_str,
            &base_oid,
        ],
    ) {
        eprintln!("bitelock merge error: failed to create scratch worktree {scratch_rel}: {err}");
        return EXIT_ERROR;
    }

    let scratch_canon = match scratch_abs.canonicalize().map(git::strip_verbatim) {
        Ok(p) => p,
        Err(err) => {
            let _ = cleanup_scratch(&git_exe, &repo, &scratch_abs, &scratch_branch_short);
            eprintln!("bitelock merge error: failed to canonicalize scratch worktree: {err}");
            return EXIT_ERROR;
        }
    };

    let abort_scratch = |msg: String, code: u8| -> u8 {
        if let Err(c_err) = cleanup_scratch(&git_exe, &repo, &scratch_canon, &scratch_branch_short) {
            eprintln!("bitelock merge: {msg} (scratch cleanup warning: {c_err})");
        } else {
            eprintln!("bitelock merge: {msg}");
        }
        code
    };

    // Perform non-fast-forward --no-commit merge in scratch worktree.
    let mut merge_args: Vec<&str> = vec!["merge", "--no-ff", "--no-commit"];
    for oid in &candidate_oids {
        merge_args.push(oid.as_str());
    }
    let merge_out = match git::run_git_sanitized(&git_exe, &scratch_canon, &merge_args) {
        Ok(o) => o,
        Err(err) => return abort_scratch(format!("failed to invoke git merge: {err}"), EXIT_ERROR),
    };
    if !merge_out.status.success() {
        let stderr = String::from_utf8_lossy(&merge_out.stderr);
        let stdout = String::from_utf8_lossy(&merge_out.stdout);
        return abort_scratch(
            format!(
                "blocked: integrated merge conflict or git merge failure: {} {}",
                stdout.trim(),
                stderr.trim()
            ),
            EXIT_BLOCK,
        );
    }

    // Verify staged tree combines ONLY the verified path changes and matches candidate blobs.
    let mut combined_paths = Vec::new();
    let mut path_owner: Vec<(&str, &str)> = Vec::new();
    for (_, _, cand_oid, paths) in &verified_candidates {
        for p in paths {
            combined_paths.push(p.clone());
            path_owner.push((p.as_str(), cand_oid.as_str()));
        }
    }
    combined_paths.sort();

    if let Err(msg) =
        verify_combined_staged_tree(&git_exe, &repo, &scratch_canon, &base_oid, &combined_paths, &path_owner)
    {
        return abort_scratch(format!("blocked: {msg}"), EXIT_BLOCK);
    }

    // Run bounded eval -> check --staged -> gate --staged against combined tree.
    let check_env = dispatch::sanitized_child_env(&[]);
    let cancelled = AtomicBool::new(false);
    let verified = match verify_staged_candidate(
        &scratch_canon,
        &git_exe,
        &base_oid,
        &scratch_ref,
        &policy,
        &policy_rel,
        &policy_bytes,
        Some(&combined_paths),
        &resolved_checks,
        check_timeout,
        &log_dir,
        &check_env,
        &cancelled,
    ) {
        Ok(v) => v,
        Err(failure) => {
            let code = if failure.cleanup_pending.is_some()
                || (failure.exit_code.is_none() && !failure.retryable)
            {
                EXIT_ERROR
            } else {
                EXIT_BLOCK
            };
            return abort_scratch(
                format!(
                    "blocked: integrated {} verification failed: {}",
                    failure.stage, failure.message
                ),
                code,
            );
        }
    };

    // Commit normally in scratch (hooks in force).
    let commit_msg = format!("bitelock(merge): {}", selected_ids.join(", "));
    let commit_out = match run_git_commit_with_hooks(&git_exe, &scratch_canon, &commit_msg) {
        Ok(o) => o,
        Err(err) => return abort_scratch(format!("git commit failed: {err}"), EXIT_ERROR),
    };
    if !commit_out.status.success() {
        return abort_scratch(
            format!(
                "blocked: scratch commit rejected (hooks in force): {}",
                String::from_utf8_lossy(&commit_out.stderr).trim()
            ),
            EXIT_BLOCK,
        );
    }

    // Remove untracked receipt in scratch if repo does not ignore it; verify zero residue.
    if let Err(msg) = clean_receipt_and_assert_clean(&git_exe, &scratch_canon) {
        return abort_scratch(format!("blocked: {msg}"), EXIT_BLOCK);
    }

    let integ_oid = match git::run_git_sanitized_checked(
        &git_exe,
        &scratch_canon,
        &["rev-parse", "--verify", "HEAD^{commit}"],
    ) {
        Ok(o) => o.trim().to_string(),
        Err(err) => return abort_scratch(err.to_string(), EXIT_ERROR),
    };
    let integ_tree = match git::commit_tree(&git_exe, &scratch_canon, &integ_oid) {
        Ok(t) => t,
        Err(err) => return abort_scratch(err, EXIT_ERROR),
    };
    if integ_tree != verified.tree_oid {
        return abort_scratch(
            format!(
                "blocked: integration commit tree {integ_tree} != verified tree {}",
                verified.tree_oid
            ),
            EXIT_BLOCK,
        );
    }
    let integ_parents = match git::commit_parents(&git_exe, &scratch_canon, &integ_oid) {
        Ok(p) => p,
        Err(err) => return abort_scratch(err, EXIT_ERROR),
    };
    let mut expected_parents = Vec::with_capacity(1 + candidate_oids.len());
    expected_parents.push(base_oid.clone());
    expected_parents.extend(candidate_oids.iter().cloned());
    if integ_parents != expected_parents {
        return abort_scratch(
            format!(
                "blocked: integration commit parents {integ_parents:?} != expected {expected_parents:?}"
            ),
            EXIT_BLOCK,
        );
    }

    // Persist intended integration OID + selected task IDs BEFORE publishing.
    for &(idx, _, _, _) in &verified_candidates {
        let rec = &mut records[idx];
        rec.integration_oid = Some(integ_oid.clone());
        rec.selected_task_ids = Some(selected_ids.clone());
        if let Err(err) = save_binding_atomic(&common_dir, rec) {
            return abort_scratch(format!("failed to persist integration intent: {err}"), EXIT_ERROR);
        }
    }

    // Revalidate destination and selected refs/records immediately before publication.
    let (re_ref, re_oid) = match verify_clean_base_checkout(&git_exe, &repo, &base_git_dir) {
        Ok(v) => v,
        Err(err) => {
            clear_integration_intent(&common_dir, &mut records, &selected_indices);
            return abort_scratch(format!("blocked: destination changed before publication: {err}"), EXIT_BLOCK);
        }
    };
    if re_ref != base_ref || re_oid != base_oid {
        clear_integration_intent(&common_dir, &mut records, &selected_indices);
        return abort_scratch(
            format!("blocked: destination base moved from {base_oid} to {re_oid} before publication"),
            EXIT_BLOCK,
        );
    }
    for (idx, _, cand_oid, _) in &verified_candidates {
        let worker_ref = records[*idx].worker_ref.clone();
        match git::resolve_ref_optional(&git_exe, &repo, &worker_ref) {
            Ok(Some(cur)) if cur == *cand_oid => {}
            Ok(other) => {
                clear_integration_intent(&common_dir, &mut records, &selected_indices);
                return abort_scratch(
                    format!(
                        "blocked: worker ref {worker_ref} changed before publication (got {other:?}, expected {cand_oid})"
                    ),
                    EXIT_BLOCK,
                );
            }
            Err(err) => {
                clear_integration_intent(&common_dir, &mut records, &selected_indices);
                return abort_scratch(err, EXIT_ERROR);
            }
        }
    }

    // Fast-forward the clean base branch to exact integration OID via system Git.
    if let Err(err) = git::run_git_sanitized_checked(&git_exe, &repo, &["merge", "--ff-only", &integ_oid]) {
        clear_integration_intent(&common_dir, &mut records, &selected_indices);
        return abort_scratch(
            format!("blocked: fast-forward publication to {integ_oid} failed: {err}"),
            EXIT_BLOCK,
        );
    }

    // Verify published ref and tree.
    let pub_head = git::run_git_sanitized_checked(&git_exe, &repo, &["rev-parse", "--verify", "HEAD^{commit}"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let pub_ref = git::resolve_ref_optional(&git_exe, &repo, &base_ref)
        .ok()
        .flatten()
        .unwrap_or_default();
    let pub_tree = git::commit_tree(&git_exe, &repo, &integ_oid).unwrap_or_default();
    if pub_head != integ_oid || pub_ref != integ_oid || pub_tree != verified.tree_oid {
        eprintln!(
            "bitelock merge error: post-publish verification mismatch (head={pub_head}, ref={pub_ref}, tree={pub_tree}, expected={integ_oid})"
        );
        return EXIT_ERROR;
    }

    // Post-publication cleanup (publication has succeeded; never re-merge from here on).
    let scratch_err = cleanup_scratch(&git_exe, &repo, &scratch_canon, &scratch_branch_short).err();

    let mut cleanup_errors = Vec::new();
    if let Some(ref err) = scratch_err {
        cleanup_errors.push(format!("scratch: {err}"));
    }

    let mut post_worktrees = git::list_worktrees(&git_exe, &repo).unwrap_or_default();
    for (idx, wt_canon, cand_oid, _) in &verified_candidates {
        let rec = &mut records[*idx];
        let mut task_errs = Vec::new();
        if let Err(err) = cleanup_owned_task_resources(
            &git_exe,
            &repo,
            &common_dir,
            rec,
            Some(wt_canon.as_path()),
            cand_oid,
            &post_worktrees,
        ) {
            task_errs.push(err);
        }
        // Refresh worktrees snapshot after removal.
        post_worktrees = git::list_worktrees(&git_exe, &repo).unwrap_or_default();

        if task_errs.is_empty() && scratch_err.is_none() {
            rec.state = RunState::Merged;
            rec.error = None;
            if let Err(err) = save_binding_atomic(&common_dir, rec) {
                cleanup_errors.push(format!("{}: failed to mark MERGED: {err}", rec.task_id));
            }
        } else {
            let reason = if !task_errs.is_empty() {
                task_errs.join("; ")
            } else {
                scratch_err.clone().unwrap_or_else(|| "scratch cleanup failed".to_string())
            };
            cleanup_errors.push(format!("{}: {reason}", rec.task_id));
            rec.state = RunState::CleanupPending;
            rec.error = Some(reason);
            let _ = save_binding_atomic(&common_dir, rec);
        }
    }

    if !cleanup_errors.is_empty() {
        eprintln!(
            "bitelock merge: published integration_oid={integ_oid} with CLEANUP_PENDING: {}",
            cleanup_errors.join(" | ")
        );
        println!("merge: integration_oid={integ_oid} status=CLEANUP_PENDING");
        return EXIT_BLOCK;
    }

    println!(
        "merge: integration_oid={integ_oid} tasks={} status=MERGED",
        selected_ids.join(",")
    );
    EXIT_PASS
}

fn handle_pending_cleanup_or_interrupted(
    git_exe: &Path,
    repo: &Path,
    common_dir: &Path,
    base_ref: &str,
    base_oid: &str,
    selector: &Selector,
    records: &mut [TaskBindingRecord],
) -> Option<u8> {
    let matching_cleanup: Vec<usize> = records
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            r.state == RunState::CleanupPending
                && match selector {
                    Selector::All => r.base_ref == base_ref,
                    Selector::Task(tid) => r.task_id == *tid,
                }
        })
        .map(|(i, _)| i)
        .collect();

    let matching_ready: Vec<usize> = records
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            r.state == RunState::ReadyToMerge
                && match selector {
                    Selector::All => r.base_ref == base_ref,
                    Selector::Task(tid) => r.task_id == *tid,
                }
        })
        .map(|(i, _)| i)
        .collect();

    if !matching_cleanup.is_empty() {
        if !matching_ready.is_empty() {
            eprintln!(
                "bitelock merge blocked: CLEANUP_PENDING records exist alongside READY_TO_MERGE records; run `bitelock doctor --fix` first"
            );
            return Some(EXIT_BLOCK);
        }
        return Some(complete_validated_cleanup_only(
            git_exe,
            repo,
            common_dir,
            base_ref,
            base_oid,
            records,
            &matching_cleanup,
        ));
    }

    // Check READY_TO_MERGE records that already have integration_oid persisted (interrupted publication).
    let interrupted_ready: Vec<usize> = matching_ready
        .iter()
        .copied()
        .filter(|&i| records[i].integration_oid.is_some())
        .collect();
    if !interrupted_ready.is_empty() {
        let all_published_here = interrupted_ready.len() == matching_ready.len()
            && interrupted_ready.iter().all(|&i| {
                records[i].base_ref == base_ref
                    && records[i].integration_oid.as_deref() == Some(base_oid)
            });
        if all_published_here {
            return Some(complete_validated_cleanup_only(
                git_exe,
                repo,
                common_dir,
                base_ref,
                base_oid,
                records,
                &interrupted_ready,
            ));
        }
        eprintln!(
            "bitelock merge blocked: interrupted publication detected; run `bitelock doctor --fix` to recover"
        );
        return Some(EXIT_BLOCK);
    }

    None
}

fn complete_validated_cleanup_only(
    git_exe: &Path,
    repo: &Path,
    common_dir: &Path,
    base_ref: &str,
    base_oid: &str,
    records: &mut [TaskBindingRecord],
    indices: &[usize],
) -> u8 {
    let mut integ_oids = BTreeSet::new();
    for &idx in indices {
        let rec = &records[idx];
        if rec.base_ref != base_ref {
            eprintln!(
                "bitelock merge blocked: {} cleanup record is for {}, current base is {}",
                rec.task_id, rec.base_ref, base_ref
            );
            return EXIT_BLOCK;
        }
        let Some(integ_oid) = rec.integration_oid.as_deref() else {
            eprintln!("bitelock merge blocked: {} missing integration_oid", rec.task_id);
            return EXIT_BLOCK;
        };
        let Some(cand_oid) = rec.candidate_oid.as_deref() else {
            eprintln!("bitelock merge blocked: {} missing candidate_oid", rec.task_id);
            return EXIT_BLOCK;
        };
        match verify_published_integration_commit(git_exe, repo, base_oid, integ_oid, &rec.base_oid, cand_oid) {
            Ok(()) => {
                integ_oids.insert(integ_oid.to_string());
            }
            Err(msg) => {
                eprintln!("bitelock merge blocked ({}): {msg}", rec.task_id);
                return EXIT_BLOCK;
            }
        }
    }

    // Clean any leftover managed scratch worktrees first.
    if let Err(msg) = cleanup_all_managed_scratch(git_exe, repo, common_dir) {
        eprintln!("bitelock merge blocked: {msg}");
        return EXIT_BLOCK;
    }

    let mut worktrees = match git::list_worktrees(git_exe, repo) {
        Ok(w) => w,
        Err(err) => {
            eprintln!("bitelock merge error: {err}");
            return EXIT_ERROR;
        }
    };

    let mut errors = Vec::new();
    let mut cleaned_ids = Vec::new();
    for &idx in indices {
        let rec = &mut records[idx];
        let cand_oid = rec.candidate_oid.clone().unwrap_or_default();
        if let Err(err) =
            verify_and_cleanup_task_worktree_and_ref(git_exe, repo, common_dir, rec, &cand_oid, &worktrees)
        {
            errors.push(format!("{}: {err}", rec.task_id));
            if rec.state == RunState::ReadyToMerge {
                rec.state = RunState::CleanupPending;
            }
            rec.error = Some(err);
            let _ = save_binding_atomic(common_dir, rec);
        } else {
            rec.state = RunState::Merged;
            rec.error = None;
            if let Err(err) = save_binding_atomic(common_dir, rec) {
                errors.push(format!("{}: {err}", rec.task_id));
            } else {
                cleaned_ids.push(rec.task_id.clone());
            }
        }
        worktrees = git::list_worktrees(git_exe, repo).unwrap_or_default();
    }

    if !errors.is_empty() {
        eprintln!(
            "bitelock merge: cleanup retry incomplete (CLEANUP_PENDING): {}",
            errors.join(" | ")
        );
        return EXIT_BLOCK;
    }

    let integ_summary: Vec<String> = integ_oids.into_iter().collect();
    println!(
        "merge: completed validated cleanup for {} (integration_oid={}) status=MERGED",
        cleaned_ids.join(","),
        integ_summary.join(",")
    );
    EXIT_PASS
}

pub(crate) fn verify_published_integration_commit(
    git_exe: &Path,
    repo: &Path,
    current_base_oid: &str,
    integ_oid: &str,
    recorded_base_oid: &str,
    candidate_oid: &str,
) -> Result<(), String> {
    if current_base_oid != integ_oid {
        let is_anc = git::is_ancestor(git_exe, repo, integ_oid, current_base_oid)?;
        if !is_anc {
            return Err(format!(
                "integration_oid {integ_oid} is not published on current base {current_base_oid}"
            ));
        }
    }
    let parents = git::commit_parents(git_exe, repo, integ_oid)?;
    if !parents.iter().any(|p| p == recorded_base_oid)
        || !parents.iter().any(|p| p == candidate_oid)
    {
        return Err(format!(
            "integration commit {integ_oid} parents {parents:?} do not match base {recorded_base_oid} and candidate {candidate_oid}"
        ));
    }
    Ok(())
}

fn select_ready_indices(
    selector: &Selector,
    base_ref: &str,
    base_oid: &str,
    records: &[TaskBindingRecord],
) -> Result<Vec<usize>, String> {
    let mut selected: Vec<usize> = records
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            r.state == RunState::ReadyToMerge
                && match selector {
                    Selector::All => r.base_ref == base_ref,
                    Selector::Task(tid) => r.task_id == *tid,
                }
        })
        .map(|(i, _)| i)
        .collect();

    if selected.is_empty() {
        return Err(match selector {
            Selector::All => format!("no READY_TO_MERGE tasks found for {base_ref}"),
            Selector::Task(tid) => format!("no READY_TO_MERGE record found for task {tid}"),
        });
    }

    selected.sort_by(|&a, &b| records[a].task_id.cmp(&records[b].task_id));

    let mut seen_tasks = BTreeSet::new();
    for &idx in &selected {
        let rec = &records[idx];
        if !seen_tasks.insert(rec.task_id.as_str()) {
            return Err(format!(
                "ambiguous: multiple READY_TO_MERGE records found for task {}",
                rec.task_id
            ));
        }
        if rec.base_ref != base_ref {
            return Err(format!(
                "task {} belongs to base ref {}, not checked-out {base_ref}",
                rec.task_id, rec.base_ref
            ));
        }
        if rec.base_oid != base_oid {
            return Err(format!(
                "stale or mixed base for task {}: recorded base {} != current {base_oid}; redispatch required",
                rec.task_id, rec.base_oid
            ));
        }
    }
    Ok(selected)
}

fn resolve_merge_timeout(repo: &Path) -> Result<Duration, u8> {
    match routing::existing_path(repo, ".bitelock/runners.json", false) {
        Ok(Some(_)) => match RunnerConfig::load(repo) {
            Ok(c) => Ok(Duration::from_secs(u64::from(c.worker_timeout_sec))),
            Err(RoutingError::Unsafe(msg)) => {
                eprintln!("bitelock merge blocked: {msg}");
                Err(EXIT_BLOCK)
            }
            Err(RoutingError::Invalid(msg)) => {
                eprintln!("bitelock merge error: {msg}");
                Err(EXIT_ERROR)
            }
        },
        Ok(None) => Ok(Duration::from_secs(DEFAULT_MERGE_CHECK_TIMEOUT_SECS)),
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock merge blocked: {msg}");
            Err(EXIT_BLOCK)
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock merge error: {msg}");
            Err(EXIT_ERROR)
        }
    }
}

fn is_managed_scratch_path(repo: &Path, path: &Path) -> bool {
    let wt_root = repo.join(".bitelock").join("worktrees");
    let wt_root_canon = wt_root
        .canonicalize()
        .map(git::strip_verbatim)
        .unwrap_or(wt_root);
    path.parent() == Some(wt_root_canon.as_path())
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(MERGE_SCRATCH_WT_PREFIX))
}

fn ensure_no_leftover_scratch(
    git_exe: &Path,
    repo: &Path,
    worktrees: &[WorktreeEntry],
) -> Result<(), String> {
    for wt in worktrees {
        if is_managed_scratch_path(repo, &wt.path) {
            return Err(format!(
                "leftover managed scratch worktree {} found; run `bitelock doctor --fix`",
                wt.path.display()
            ));
        }
    }
    let refs = git::list_refs_with_prefix(git_exe, repo, MERGE_SCRATCH_REF_PREFIX)?;
    if let Some((r, _)) = refs.first() {
        return Err(format!(
            "leftover managed scratch ref {r} found; run `bitelock doctor --fix`"
        ));
    }
    Ok(())
}

fn compile_protected_glob(protected_paths: &[String]) -> Result<globset::GlobSet, String> {
    let patterns: Vec<String> = protected_paths
        .iter()
        .cloned()
        .chain(protected_paths.iter().map(|s| s.to_ascii_lowercase()))
        .collect();
    compile_globset(&patterns).map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
fn preflight_candidate(
    git_exe: &Path,
    repo: &Path,
    common_dir: &Path,
    base_ref: &str,
    base_oid: &str,
    policy_rel: &str,
    policy_sha256: &str,
    check_names: &[String],
    protected_glob: &globset::GlobSet,
    worktrees: &[WorktreeEntry],
    rec: &TaskBindingRecord,
) -> Result<(PathBuf, String, Vec<String>), String> {
    rec.validate()?;
    if rec.state != RunState::ReadyToMerge {
        return Err(format!("expected READY_TO_MERGE state, got {:?}", rec.state));
    }
    if rec.base_ref != base_ref || rec.base_oid != base_oid {
        return Err(format!(
            "base mismatch (recorded {}@{}, current {}@{})",
            rec.base_ref, rec.base_oid, base_ref, base_oid
        ));
    }
    if rec.policy_rel_path != policy_rel
        || rec.policy_sha256 != policy_sha256
        || rec.check_names != check_names
    {
        return Err(format!(
            "effective policy changed since dispatch (recorded {} sha={}, current {} sha={})",
            rec.policy_rel_path, rec.policy_sha256, policy_rel, policy_sha256
        ));
    }

    let expected_wt_rel = format!(".bitelock/worktrees/{}", rec.task_id);
    if rec.worktree_path != expected_wt_rel {
        return Err(format!(
            "unexpected worktree_path {:?} (expected {:?})",
            rec.worktree_path, expected_wt_rel
        ));
    }

    let wt_path = routing::existing_path(repo, &rec.worktree_path, true)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("owned worktree missing at {}", rec.worktree_path))?;
    let wt_canon = wt_path
        .canonicalize()
        .map(git::strip_verbatim)
        .map_err(|e| format!("failed to canonicalize worktree {}: {e}", wt_path.display()))?;

    let wt_common = git::common_git_dir(git_exe, &wt_canon)?;
    if wt_common != common_dir {
        return Err(format!(
            "worktree {} common git dir {} does not match repository {}",
            wt_canon.display(),
            wt_common.display(),
            common_dir.display()
        ));
    }

    let wt_entry = worktrees
        .iter()
        .find(|w| w.path == wt_canon)
        .ok_or_else(|| format!("worktree {} is not registered with git", wt_canon.display()))?;
    if wt_entry.bare
        || wt_entry.detached
        || wt_entry.locked
        || wt_entry.prunable
        || wt_entry.branch.as_deref() != Some(rec.worker_ref.as_str())
    {
        return Err(format!(
            "worktree {} metadata does not match expected branch {}",
            wt_canon.display(),
            rec.worker_ref
        ));
    }

    let wt_git_dir = git::git_dir(git_exe, &wt_canon)?;
    if let Some(op) = git::has_in_progress_git_op(&wt_git_dir) {
        return Err(format!("Git operation in progress in candidate worktree ({op})"));
    }

    let cand_oid = rec
        .candidate_oid
        .as_deref()
        .filter(|s| is_hex_oid(s))
        .ok_or_else(|| "missing candidate_oid".to_string())?
        .to_string();
    let expected_tree_oid = rec
        .tree_oid
        .as_deref()
        .filter(|s| is_hex_oid(s))
        .ok_or_else(|| "missing tree_oid".to_string())?;
    let recorded_diff_sha = rec
        .staged_diff_sha256
        .as_deref()
        .ok_or_else(|| "missing staged_diff_sha256".to_string())?;

    // Check worker branch & clean candidate worktree.
    let sym = git::run_git_sanitized_checked(git_exe, &wt_canon, &["symbolic-ref", "--quiet", "HEAD"])
        .map_err(|e| format!("candidate worktree HEAD invalid: {e}"))?;
    if sym.trim() != rec.worker_ref {
        return Err(format!(
            "candidate worktree ref {} != expected {}",
            sym.trim(),
            rec.worker_ref
        ));
    }
    let wt_head =
        git::run_git_sanitized_checked(git_exe, &wt_canon, &["rev-parse", "--verify", "HEAD^{commit}"])
            .map_err(|e| format!("candidate worktree HEAD unreadable: {e}"))?;
    if wt_head.trim() != cand_oid {
        return Err(format!(
            "candidate worktree HEAD {} != recorded candidate_oid {cand_oid}",
            wt_head.trim()
        ));
    }
    let ref_oid = git::resolve_ref_optional(git_exe, repo, &rec.worker_ref)?
        .ok_or_else(|| format!("worker ref {} missing", rec.worker_ref))?;
    if ref_oid != cand_oid {
        return Err(format!(
            "worker ref {} resolved to {ref_oid}, expected {cand_oid}",
            rec.worker_ref
        ));
    }

    let wt_status = git::run_git_sanitized(
        git_exe,
        &wt_canon,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
        ],
    )
    .map_err(|e| e.to_string())?;
    if !wt_status.status.success() {
        return Err("git status failed in candidate worktree".to_string());
    }
    let dirty_entries = dispatch::parse_status_z(&wt_status.stdout)?;
    if !dirty_entries.is_empty() {
        return Err(format!(
            "candidate worktree is not clean (found uncommitted change at {:?})",
            dirty_entries[0].path
        ));
    }

    // Verify single pinned parent == base_oid and exact tree_oid.
    let parents = git::commit_parents(git_exe, repo, &cand_oid)?;
    if parents != [base_oid.to_string()] {
        return Err(format!(
            "candidate {cand_oid} parents {parents:?} do not match single pinned base {base_oid}"
        ));
    }
    let actual_tree = git::commit_tree(git_exe, repo, &cand_oid)?;
    if actual_tree != expected_tree_oid {
        return Err(format!(
            "candidate tree {actual_tree} != recorded tree_oid {expected_tree_oid}"
        ));
    }

    // Revalidate receipt consistency explicitly.
    let rec_bytes = rec
        .receipt_bytes
        .as_deref()
        .ok_or_else(|| "missing receipt_bytes".to_string())?;
    let receipt: VerifiedReceipt =
        serde_json::from_str(rec_bytes).map_err(|e| format!("malformed embedded receipt: {e}"))?;
    if receipt.head != base_oid
        || receipt.scope != "staged"
        || receipt.tree_fingerprint != recorded_diff_sha
        || receipt.checks_passed != check_names
        || receipt.timestamp_utc.trim().is_empty()
    {
        return Err("embedded receipt fields mismatch".to_string());
    }

    // Recompute staged-equivalent diff digest from base_oid..candidate_oid.
    let diff_text = git::run_git_sanitized_checked(
        git_exe,
        repo,
        &["diff", "--unified=0", "--no-color", base_oid, &cand_oid],
    )
    .map_err(|e| e.to_string())?;
    let recomputed_diff_sha = git::canonical_diff_sha256(&diff_text);
    if recomputed_diff_sha != recorded_diff_sha {
        return Err(format!(
            "recomputed diff digest {recomputed_diff_sha} != recorded staged_diff_sha256 {recorded_diff_sha}"
        ));
    }

    // Recompute changed paths & verify exact scope_files adherence.
    let changed_paths = git::diff_tree_paths_checked(git_exe, repo, base_oid, Some(&cand_oid))?;
    if changed_paths.is_empty() {
        return Err("candidate diff contains zero changed paths".to_string());
    }
    let mut allowed_folded = BTreeMap::new();
    for sp in &rec.scope_files {
        let norm = normalize_posix_path(sp);
        let folded = norm.to_ascii_lowercase();
        if is_immutable_protected_path(&folded)
            || protected_glob.is_match(&norm)
            || protected_glob.is_match(&folded)
        {
            return Err(format!("protected path {sp:?} forbidden in scope_files"));
        }
        allowed_folded.insert(folded, norm);
    }
    for cp in &changed_paths {
        let folded = cp.to_ascii_lowercase();
        match allowed_folded.get(&folded) {
            Some(exact) if exact == cp => {}
            _ => {
                return Err(format!(
                    "candidate changed path {cp:?} is outside recorded scope_files"
                ));
            }
        }
    }

    Ok((wt_canon, cand_oid, changed_paths))
}

fn verify_combined_staged_tree(
    git_exe: &Path,
    repo: &Path,
    scratch_canon: &Path,
    base_oid: &str,
    expected_paths: &[String],
    path_owner: &[(&str, &str)],
) -> Result<(), String> {
    dispatch::verify_staged_matches_worktree_and_scope(git_exe, scratch_canon, Some(expected_paths))?;
    let mut staged_paths = git::diff_tree_paths_checked(git_exe, scratch_canon, base_oid, None)?;
    staged_paths.sort();
    if staged_paths != expected_paths {
        return Err(format!(
            "combined staged paths {staged_paths:?} do not match expected verified paths {expected_paths:?}"
        ));
    }

    // Verify each staged path's mode and blob OID (or deletion) equals its owning candidate commit.
    for &(rel_path, cand_oid) in path_owner {
        let cand_tree = git::run_git_sanitized_checked(
            git_exe,
            repo,
            &["-c", "core.quotePath=false", "ls-tree", "-z", cand_oid, "--", rel_path],
        )
        .map_err(|e| e.to_string())?;
        let idx_entry = git::run_git_sanitized_checked(
            git_exe,
            scratch_canon,
            &["-c", "core.quotePath=false", "ls-files", "-s", "-z", "--", rel_path],
        )
        .map_err(|e| e.to_string())?;

        let cand_rec = cand_tree.trim_end_matches('\0');
        let idx_rec = idx_entry.trim_end_matches('\0');

        if cand_rec.is_empty() {
            if !idx_rec.is_empty() {
                return Err(format!(
                    "path {rel_path:?} was deleted in candidate {cand_oid} but remains staged"
                ));
            }
            continue;
        }
        // ls-tree: `<mode> <type> <oid>\t<path>`
        let (cand_meta, _) = cand_rec
            .split_once('\t')
            .ok_or_else(|| format!("malformed ls-tree entry for {rel_path:?}"))?;
        let mut cm = cand_meta.split_whitespace();
        let cand_mode = cm.next().unwrap_or("");
        let cand_type = cm.next().unwrap_or("");
        let cand_blob = cm.next().unwrap_or("");
        if cand_type != "blob" {
            return Err(format!("non-blob staged object at {rel_path:?}"));
        }

        // ls-files -s: `<mode> <oid> <stage>\t<path>`
        let (idx_meta, _) = idx_rec
            .split_once('\t')
            .ok_or_else(|| format!("missing or malformed staged index entry for {rel_path:?}"))?;
        let mut im = idx_meta.split_whitespace();
        let idx_mode = im.next().unwrap_or("");
        let idx_blob = im.next().unwrap_or("");
        let idx_stage = im.next().unwrap_or("");
        if idx_stage != "0" || idx_mode != cand_mode || idx_blob != cand_blob {
            return Err(format!(
                "staged entry for {rel_path:?} ({idx_mode} {idx_blob} stage={idx_stage}) != candidate {cand_oid} ({cand_mode} {cand_blob})"
            ));
        }
    }

    Ok(())
}

fn run_git_commit_with_hooks(
    git_exe: &Path,
    wt_canon: &Path,
    msg: &str,
) -> Result<std::process::Output, String> {
    let mut commit_cmd = std::process::Command::new(git_exe);
    commit_cmd
        .args(["--no-replace-objects", "-c", "protocol.allow=never", "-C"])
        .arg(wt_canon)
        .args(["commit", "-m", msg])
        .stdin(std::process::Stdio::null());
    for (k, v) in dispatch::sanitized_child_env(&[]) {
        match v {
            Some(val) => {
                commit_cmd.env(k, val);
            }
            None => {
                commit_cmd.env_remove(k);
            }
        }
    }
    commit_cmd
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    commit_cmd
        .output()
        .map_err(|e| format!("failed to run git commit: {e}"))
}

fn clean_receipt_and_assert_clean(git_exe: &Path, wt_canon: &Path) -> Result<(), String> {
    let status_after = git::run_git_sanitized(
        git_exe,
        wt_canon,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
        ],
    )
    .map_err(|e| e.to_string())?;
    if !status_after.status.success() {
        return Err("git status after scratch commit failed".to_string());
    }
    for entry in dispatch::parse_status_z(&status_after.stdout)? {
        if entry.x == b'?' && entry.y == b'?' && entry.path == gate::RECEIPT_REL_PATH {
            runner::remove_stale_receipt(wt_canon)?;
        } else {
            return Err(format!(
                "unexpected post-commit residue in scratch worktree: {:?}",
                entry.path
            ));
        }
    }
    Ok(())
}

fn allocate_merge_id(repo: &Path) -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    for _ in 0..32 {
        let seq = NEXT_MERGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = format!("merge-{ts}-{}-{seq}", std::process::id());
        if !repo.join(".bitelock/worktrees").join(format!("_{candidate}")).exists()
            && !repo.join(".project/logs").join(&candidate).exists()
        {
            return candidate;
        }
    }
    format!("merge-{ts}-{}-fallback", std::process::id())
}

fn clear_integration_intent(
    common_dir: &Path,
    records: &mut [TaskBindingRecord],
    selected_indices: &[usize],
) {
    for &idx in selected_indices {
        let rec = &mut records[idx];
        rec.integration_oid = None;
        rec.selected_task_ids = None;
        let _ = save_binding_atomic(common_dir, rec);
    }
}

pub(crate) fn cleanup_scratch(
    git_exe: &Path,
    repo: &Path,
    scratch_path: &Path,
    branch_short: &str,
) -> Result<(), String> {
    let mut errs = Vec::new();
    if fs::symlink_metadata(scratch_path).is_ok() {
        if let Err(err) = git::remove_worktree_force(git_exe, repo, scratch_path) {
            errs.push(err);
        }
    }
    let full_ref = format!("refs/heads/{branch_short}");
    if let Ok(Some(oid)) = git::resolve_ref_optional(git_exe, repo, &full_ref) {
        if let Err(err) = git::delete_ref_expected(git_exe, repo, &full_ref, &oid) {
            errs.push(err);
        }
    }
    let _ = git::prune_worktrees(git_exe, repo);
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

pub(crate) fn cleanup_all_managed_scratch(
    git_exe: &Path,
    repo: &Path,
    common_dir: &Path,
) -> Result<(), String> {
    let worktrees = git::list_worktrees(git_exe, repo)?;
    // CHANGED: Keep Git-registered paths out of the filesystem sweep even after a removal refusal.
    let registered_paths: BTreeSet<&Path> = worktrees.iter().map(|wt| wt.path.as_path()).collect();
    let mut retained_refs = BTreeSet::new();
    let mut errs = Vec::new();
    for wt in &worktrees {
        if is_managed_scratch_path(repo, &wt.path) {
            let result = verify_scratch_safe_to_remove(git_exe, common_dir, &wt.path, Some(wt))
                .and_then(|()| {
                    let path = wt.path.to_string_lossy();
                    git::run_git_sanitized_checked(git_exe, repo, &["worktree", "remove", &path])
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                });
            match result {
                Ok(()) => continue,
                Err(e) => errs.push(format!("{}: {e}", wt.path.display())),
            }
        }
        retained_refs.extend(wt.branch.as_deref());
    }
    sweep_unregistered_scratch(git_exe, repo, common_dir, &registered_paths, &mut errs);
    for (r, oid) in git::list_refs_with_prefix(git_exe, repo, MERGE_SCRATCH_REF_PREFIX)? {
        if retained_refs.contains(r.as_str()) {
            continue;
        }
        if let Err(e) = git::delete_ref_expected(git_exe, repo, &r, &oid) {
            errs.push(format!("{r}: {e}"));
        }
    }
    let _ = git::prune_worktrees(git_exe, repo);
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

// CHANGED: Sweep only scratch directories outside the Git registry snapshot.
fn sweep_unregistered_scratch(
    git_exe: &Path,
    repo: &Path,
    common_dir: &Path,
    registered_paths: &BTreeSet<&Path>,
    errs: &mut Vec<String>,
) {
    let wt_root = repo.join(".bitelock").join("worktrees");
    let Ok(entries) = fs::read_dir(wt_root) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(MERGE_SCRATCH_WT_PREFIX))
        {
            continue;
        }
        let path = entry.path();
        let canonical = path.canonicalize().map(git::strip_verbatim);
        if registered_paths.contains(canonical.as_deref().unwrap_or(&path)) {
            continue;
        }
        if let Err(err) = verify_scratch_safe_to_remove(git_exe, common_dir, &path, None)
            .and_then(|()| remove_verified_worktree_path(git_exe, repo, common_dir, &path, None, None))
        {
            errs.push(format!("{}: {err}", path.display()));
        }
    }
}

fn verify_scratch_safe_to_remove(
    git_exe: &Path,
    common_dir: &Path,
    wt_path: &Path,
    wt_entry: Option<&WorktreeEntry>,
) -> Result<(), String> {
    let meta = fs::symlink_metadata(wt_path)
        .map_err(|e| format!("failed to inspect scratch {}: {e}", wt_path.display()))?;
    if routing::is_link(&meta) || !meta.is_dir() {
        return Err(format!(
            "refusing removal of replaced scratch path {}",
            wt_path.display()
        ));
    }
    if let Some(entry) = wt_entry {
        if entry.bare || entry.locked {
            return Err("scratch worktree is bare or locked".to_string());
        }
        if !entry
            .branch
            .as_deref()
            .is_some_and(|b| b.starts_with(MERGE_SCRATCH_REF_PREFIX))
        {
            return Err(format!(
                "scratch worktree branch {:?} does not match bitelock merge prefix",
                entry.branch
            ));
        }
        let wt_common = git::common_git_dir(git_exe, wt_path)?;
        if wt_common != common_dir {
            return Err("scratch worktree common_git_dir mismatch".to_string());
        }
        let wt_git_dir = git::git_dir(git_exe, wt_path)?;
        if wt_git_dir.join("index.lock").exists() {
            return Err("active index.lock in scratch worktree".to_string());
        }
    } else {
        verify_unregistered_worktree_ownership(common_dir, wt_path)?;
    }
    Ok(())
}

pub(crate) fn cleanup_owned_task_resources(
    git_exe: &Path,
    repo: &Path,
    common_dir: &Path,
    rec: &TaskBindingRecord,
    known_wt_canon: Option<&Path>,
    expected_cand_oid: &str,
    worktrees: &[WorktreeEntry],
) -> Result<(), String> {
    cleanup_owned_task_resources_checked(
        git_exe,
        repo,
        common_dir,
        rec,
        known_wt_canon,
        expected_cand_oid,
        worktrees,
        false,
    )
}

#[allow(dead_code)]
fn _unused_cleanup_marker() {}

pub(crate) fn verify_and_cleanup_task_worktree_and_ref(
    git_exe: &Path,
    repo: &Path,
    common_dir: &Path,
    rec: &TaskBindingRecord,
    expected_cand_oid: &str,
    worktrees: &[WorktreeEntry],
) -> Result<(), String> {
    let expected_rel = format!(".bitelock/worktrees/{}", rec.task_id);
    if rec.worktree_path != expected_rel {
        return Err(format!(
            "unexpected worktree_path {:?} for {}",
            rec.worktree_path, rec.task_id
        ));
    }
    let wt_abs = repo.join(&rec.worktree_path);
    if let Ok(meta) = fs::symlink_metadata(&wt_abs) {
        if routing::is_link(&meta) || !meta.is_dir() {
            return Err(format!(
                "refusing cleanup of replaced/non-directory path {}",
                wt_abs.display()
            ));
        }
        let wt_canon = wt_abs
            .canonicalize()
            .map(git::strip_verbatim)
            .map_err(|e| format!("failed to canonicalize {}: {e}", wt_abs.display()))?;
        let wt_entry = worktrees.iter().find(|w| w.path == wt_canon);
        let allow_partial = rec.state == RunState::CleanupPending;
        verify_worktree_owned_inactive_and_clean(
            git_exe,
            repo,
            common_dir,
            &wt_canon,
            wt_entry,
            &rec.worker_ref,
            Some(expected_cand_oid),
            &rec.scope_files,
            allow_partial,
        )?;
    }
    cleanup_owned_task_resources_checked(
        git_exe,
        repo,
        common_dir,
        rec,
        None,
        expected_cand_oid,
        worktrees,
        rec.state == RunState::CleanupPending,
    )
}

#[allow(clippy::too_many_arguments)]
fn cleanup_owned_task_resources_checked(
    git_exe: &Path,
    repo: &Path,
    common_dir: &Path,
    rec: &TaskBindingRecord,
    known_wt_canon: Option<&Path>,
    expected_cand_oid: &str,
    worktrees: &[WorktreeEntry],
    allow_partial_residue: bool,
) -> Result<(), String> {
    let wt_abs = if let Some(p) = known_wt_canon {
        p.to_path_buf()
    } else {
        repo.join(&rec.worktree_path)
    };
    if fs::symlink_metadata(&wt_abs).is_ok() {
        let wt_canon = wt_abs
            .canonicalize()
            .map(git::strip_verbatim)
            .unwrap_or_else(|_| wt_abs.clone());
        let wt_entry = worktrees.iter().find(|w| w.path == wt_canon);
        remove_verified_worktree_path(
            git_exe,
            repo,
            common_dir,
            &wt_abs,
            wt_entry,
            if allow_partial_residue {
                Some((expected_cand_oid, rec.scope_files.as_slice()))
            } else {
                None
            },
        )?;
    }

    if let Some(ref_oid) = git::resolve_ref_optional(git_exe, repo, &rec.worker_ref)? {
        if ref_oid != expected_cand_oid {
            return Err(format!(
                "ref {} points to {ref_oid}, expected {expected_cand_oid}; refusing delete",
                rec.worker_ref
            ));
        }
        git::delete_ref_expected(git_exe, repo, &rec.worker_ref, expected_cand_oid)?;
    }
    let _ = git::prune_worktrees(git_exe, repo);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn verify_worktree_owned_inactive_and_clean(
    git_exe: &Path,
    repo: &Path,
    common_dir: &Path,
    wt_canon: &Path,
    wt_entry: Option<&WorktreeEntry>,
    expected_ref: &str,
    expected_cand_oid: Option<&str>,
    allowed_scope_files: &[String],
    allow_partial_cleanup: bool,
) -> Result<(), String> {
    let meta = fs::symlink_metadata(wt_canon)
        .map_err(|e| format!("failed to inspect worktree {}: {e}", wt_canon.display()))?;
    if routing::is_link(&meta) || !meta.is_dir() {
        return Err(format!(
            "owned worktree {} was replaced with a symlink or non-directory",
            wt_canon.display()
        ));
    }

    if let Some(entry) = wt_entry {
        if entry.bare || entry.locked {
            return Err(format!(
                "worktree {} is bare or locked",
                wt_canon.display()
            ));
        }
        let wt_common = git::common_git_dir(git_exe, wt_canon)?;
        if wt_common != common_dir {
            return Err(format!(
                "worktree {} belongs to different common git dir {}",
                wt_canon.display(),
                wt_common.display()
            ));
        }
        let branch_ok = entry.branch.as_deref() == Some(expected_ref)
            || (entry.detached && expected_cand_oid.is_some() && entry.head.as_deref() == expected_cand_oid);
        if !branch_ok {
            return Err(format!(
                "worktree {} replaced or checked out on unexpected ref {:?}",
                wt_canon.display(),
                entry.branch
            ));
        }
        let wt_git_dir = git::git_dir(git_exe, wt_canon)?;
        if wt_git_dir.join("index.lock").exists() {
            return Err(format!(
                "active git index.lock present in {}",
                wt_canon.display()
            ));
        }
        if let Some(op) = git::has_in_progress_git_op(&wt_git_dir) {
            return Err(format!(
                "in-progress git operation ({op}) in {}",
                wt_canon.display()
            ));
        }

        let status_out = git::run_git_sanitized(
            git_exe,
            wt_canon,
            &[
                "-c",
                "core.quotePath=false",
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
            ],
        )
        .map_err(|e| e.to_string())?;
        if !status_out.status.success() {
            return Err(format!("git status failed in {}", wt_canon.display()));
        }
        let allowed_folded: BTreeSet<String> = allowed_scope_files
            .iter()
            .map(|s| normalize_posix_path(s).to_ascii_lowercase())
            .collect();
        for st in dispatch::parse_status_z(&status_out.stdout)? {
            if st.x == b'?' && st.y == b'?' && st.path == gate::RECEIPT_REL_PATH {
                continue;
            }
            if !allowed_folded.contains(&st.path.to_ascii_lowercase()) {
                return Err(format!(
                    "worktree {} has dirty change outside owned paths at {:?}",
                    wt_canon.display(),
                    st.path
                ));
            }
            if let Some(orig) = st.orig_path {
                if !allowed_folded.contains(&orig.to_ascii_lowercase()) {
                    return Err(format!(
                        "worktree {} has rename outside owned paths from {:?}",
                        wt_canon.display(),
                        orig
                    ));
                }
            }
        }
    } else {
        // Admin entry already pruned/removed; verify `.git` is a regular gitfile pointing into common_dir/worktrees,
        // or if CLEANUP_PENDING partial removal already deleted `.git`, verify every remaining file is owned.
        if fs::symlink_metadata(wt_canon.join(".git")).is_ok() || !allow_partial_cleanup {
            verify_unregistered_worktree_ownership(common_dir, wt_canon)?;
        } else if let Some(cand_oid) = expected_cand_oid {
            verify_partial_cleanup_residue(git_exe, repo, wt_canon, cand_oid, allowed_scope_files)?;
        } else {
            return Err(format!(
                "unregistered directory {} lacks .git ownership file; refusing removal",
                wt_canon.display()
            ));
        }
    }

    Ok(())
}

fn verify_partial_cleanup_residue(
    git_exe: &Path,
    repo: &Path,
    wt_dir: &Path,
    cand_oid: &str,
    allowed_scope_files: &[String],
) -> Result<(), String> {
    let allowed_folded: BTreeSet<String> = allowed_scope_files
        .iter()
        .map(|s| normalize_posix_path(s).to_ascii_lowercase())
        .collect();
    let mut stack = vec![wt_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)
            .map_err(|e| format!("failed to inspect {}: {e}", dir.display()))?
        {
            let entry = entry.map_err(|e| format!("read_dir error: {e}"))?;
            let p = entry.path();
            let meta = fs::symlink_metadata(&p)
                .map_err(|e| format!("failed to stat {}: {e}", p.display()))?;
            if routing::is_link(&meta) {
                return Err(format!(
                    "refusing removal: symlink/reparse point inside {}",
                    p.display()
                ));
            }
            let rel = p
                .strip_prefix(wt_dir)
                .map_err(|_| "path strip error".to_string())?;
            let rel_posix = normalize_posix_path(&rel.to_string_lossy());
            if rel_posix == ".git" || rel_posix.starts_with(".git/") {
                return Err(format!("unexpected .git entry inside {}", wt_dir.display()));
            }
            if meta.is_dir() {
                stack.push(p);
                continue;
            }
            if !meta.is_file() {
                return Err(format!("unexpected non-file entry at {rel_posix:?}"));
            }
            if rel_posix == gate::RECEIPT_REL_PATH
                || allowed_folded.contains(&rel_posix.to_ascii_lowercase())
            {
                continue;
            }
            // Allow unmodified committed files left behind when `git worktree remove` stopped mid-way,
            // but refuse any dirty/untracked file outside owned paths.
            let disk_bytes = fs::read(&p)
                .map_err(|e| format!("failed to read {}: {e}", p.display()))?;
            let committed_bytes =
                git::cat_file_blob(git_exe, repo, &format!("{cand_oid}:{rel_posix}")).map_err(
                    |_| {
                        format!(
                            "worktree {} has dirty change outside owned paths at {:?}",
                            wt_dir.display(),
                            rel_posix
                        )
                    },
                )?;
            let matches_committed = disk_bytes == committed_bytes
                || match (
                    std::str::from_utf8(&disk_bytes),
                    std::str::from_utf8(&committed_bytes),
                ) {
                    (Ok(d_str), Ok(c_str)) => d_str.replace("\r\n", "\n") == c_str.replace("\r\n", "\n"),
                    _ => false,
                };
            if !matches_committed {
                return Err(format!(
                    "worktree {} has dirty change outside owned paths at {:?}",
                    wt_dir.display(),
                    rel_posix
                ));
            }
        }
    }
    Ok(())
}

fn verify_unregistered_worktree_ownership(common_dir: &Path, wt_dir: &Path) -> Result<(), String> {
    let dot_git = wt_dir.join(".git");
    let meta = fs::symlink_metadata(&dot_git).map_err(|_| {
        format!(
            "unregistered directory {} lacks .git ownership file; refusing removal",
            wt_dir.display()
        )
    })?;
    if routing::is_link(&meta) || !meta.is_file() {
        return Err(format!(
            "replaced .git at {} is not a worktree gitfile; refusing removal",
            dot_git.display()
        ));
    }
    let content = fs::read_to_string(&dot_git)
        .map_err(|e| format!("failed to read {}: {e}", dot_git.display()))?;
    let target = content
        .trim()
        .strip_prefix("gitdir:")
        .map(str::trim)
        .ok_or_else(|| format!("malformed gitfile {}", dot_git.display()))?;
    let resolved = PathBuf::from(target);
    let joined = if resolved.is_absolute() {
        resolved
    } else {
        wt_dir.join(resolved)
    };
    let expected_parent = common_dir.join("worktrees");
    let canon_joined = joined
        .canonicalize()
        .map(git::strip_verbatim)
        .unwrap_or(joined);
    if !canon_joined.starts_with(&expected_parent) {
        return Err(format!(
            "worktree {} points to {}, outside expected {}",
            wt_dir.display(),
            canon_joined.display(),
            expected_parent.display()
        ));
    }
    Ok(())
}

fn remove_verified_worktree_path(
    git_exe: &Path,
    repo: &Path,
    common_dir: &Path,
    wt_path: &Path,
    wt_entry: Option<&WorktreeEntry>,
    partial_cleanup_ctx: Option<(&str, &[String])>,
) -> Result<(), String> {
    let meta = match fs::symlink_metadata(wt_path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("failed to inspect {}: {err}", wt_path.display())),
    };
    if routing::is_link(&meta) || !meta.is_dir() {
        return Err(format!(
            "refusing to remove non-directory or linked path {}",
            wt_path.display()
        ));
    }

    if wt_entry.is_some() {
        git::remove_worktree_force(git_exe, repo, wt_path)?;
        if fs::symlink_metadata(wt_path).is_ok() {
            return Err(format!(
                "worktree directory {} still exists after git worktree remove",
                wt_path.display()
            ));
        }
    } else {
        if fs::symlink_metadata(wt_path.join(".git")).is_ok() {
            verify_unregistered_worktree_ownership(common_dir, wt_path)?;
        } else if let Some((cand_oid, scope_files)) = partial_cleanup_ctx {
            verify_partial_cleanup_residue(git_exe, repo, wt_path, cand_oid, scope_files)?;
        } else {
            verify_unregistered_worktree_ownership(common_dir, wt_path)?;
        }
        fs::remove_dir_all(wt_path)
            .map_err(|e| format!("failed to remove {}: {e}", wt_path.display()))?;
        let _ = git::prune_worktrees(git_exe, repo);
    }
    Ok(())
}
