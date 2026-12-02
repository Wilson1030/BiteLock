use crate::adapters::sha256_hex;
use crate::cli::{DispatchArgs, OutputFormat, ScoutArgs};
use crate::eval;
use crate::gate::{self, VerifiedReceipt};
use crate::git;
use crate::policy::{normalize_posix_path, GateStatus, RiskPolicy, Violation};
use crate::process::{self, Invocation, Outcome, Output, PendingTree};
use crate::routing::{self, Capability, RoutePlan, RoutingError, RunnerConfig};
use crate::runner::{self, SupervisedCheckError};
use crate::scout;
use crate::{EXIT_BLOCK, EXIT_ERROR, EXIT_PASS};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_FEEDBACK_BYTES: usize = 16 * 1024;
static NEXT_RUN_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RunState {
    Preparing,
    Running,
    Blocked,
    ReadyToMerge,
    Merged,
    CleanupPending,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskBindingRecord {
    pub version: u32,
    pub run_id: String,
    pub task_id: String,
    pub state: RunState,
    pub base_ref: String,
    pub worker_ref: String,
    pub worktree_path: String,
    pub base_oid: String,
    pub candidate_oid: Option<String>,
    pub tree_oid: Option<String>,
    pub scope_files: Vec<String>,
    pub staged_diff_sha256: Option<String>,
    pub policy_rel_path: String,
    pub policy_sha256: String,
    pub check_names: Vec<String>,
    pub receipt_sha256: Option<String>,
    pub receipt_bytes: Option<String>,
    pub integration_oid: Option<String>,
    pub selected_task_ids: Option<Vec<String>>,
    pub error: Option<String>,
}

impl TaskBindingRecord {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 {
            return Err(format!("unsupported binding record version {}", self.version));
        }
        if self.run_id.is_empty() || !is_safe_id(&self.run_id) {
            return Err(format!("invalid run_id {:?}", self.run_id));
        }
        if !matches!(self.task_id.as_bytes(), [b'T', b'0'..=b'9', b'0'..=b'9']) {
            return Err(format!("invalid task_id {:?}", self.task_id));
        }
        if !self.base_ref.starts_with("refs/heads/") {
            return Err(format!("invalid base_ref {:?}", self.base_ref));
        }
        let expected_worker_ref = format!("refs/heads/bitelock/{}/{}", self.run_id, self.task_id);
        if self.worker_ref != expected_worker_ref {
            return Err(format!("unexpected worker_ref {:?}", self.worker_ref));
        }
        if !is_hex_oid(&self.base_oid) || !is_sha256_hex(&self.policy_sha256) {
            return Err("invalid base_oid or policy_sha256".to_string());
        }
        if self.scope_files.is_empty() || self.check_names.is_empty() {
            return Err("scope_files and check_names must be nonempty".to_string());
        }
        if matches!(
            self.state,
            RunState::ReadyToMerge | RunState::Merged | RunState::CleanupPending
        ) {
            let cand = self
                .candidate_oid
                .as_deref()
                .filter(|s| is_hex_oid(s))
                .ok_or_else(|| "missing or invalid candidate_oid".to_string())?;
            let tree = self
                .tree_oid
                .as_deref()
                .filter(|s| is_hex_oid(s))
                .ok_or_else(|| "missing or invalid tree_oid".to_string())?;
            let diff_sha = self
                .staged_diff_sha256
                .as_deref()
                .filter(|s| is_sha256_hex(s))
                .ok_or_else(|| "missing or invalid staged_diff_sha256".to_string())?;
            let rec_sha = self
                .receipt_sha256
                .as_deref()
                .filter(|s| is_sha256_hex(s))
                .ok_or_else(|| "missing or invalid receipt_sha256".to_string())?;
            let rec_bytes = self
                .receipt_bytes
                .as_deref()
                .ok_or_else(|| "missing receipt_bytes".to_string())?;
            if sha256_hex(rec_bytes.as_bytes()) != rec_sha {
                return Err("receipt_sha256 does not match receipt_bytes".to_string());
            }
            let receipt: VerifiedReceipt = serde_json::from_str(rec_bytes)
                .map_err(|e| format!("invalid embedded receipt JSON: {e}"))?;
            if receipt.head != self.base_oid
                || receipt.scope != "staged"
                || receipt.tree_fingerprint != diff_sha
                || receipt.checks_passed != self.check_names
                || receipt.timestamp_utc.trim().is_empty()
            {
                return Err("embedded receipt fields do not match binding record".to_string());
            }
            let _ = (cand, tree);
        }
        if self.integration_oid.is_some() || self.selected_task_ids.is_some() {
            if !self.integration_oid.as_deref().is_some_and(is_hex_oid) {
                return Err("record with integration metadata requires valid integration_oid".to_string());
            }
            if !self
                .selected_task_ids
                .as_ref()
                .is_some_and(|v| !v.is_empty() && v.iter().all(|id| matches!(id.as_bytes(), [b'T', b'0'..=b'9', b'0'..=b'9'])))
            {
                return Err("record with integration metadata requires valid nonempty selected_task_ids".to_string());
            }
        }
        if self.state == RunState::CleanupPending && self.integration_oid.is_none() {
            return Err("CLEANUP_PENDING record requires valid integration_oid".to_string());
        }
        Ok(())
    }

    pub fn validate_transition(from: Option<RunState>, to: RunState) -> Result<(), String> {
        let valid = matches!(
            (from, to),
            (None, RunState::Preparing)
                | (Some(RunState::Preparing), RunState::Running | RunState::Blocked)
                | (Some(RunState::Running), RunState::Blocked | RunState::ReadyToMerge)
                | (
                    Some(RunState::ReadyToMerge),
                    RunState::Merged | RunState::CleanupPending | RunState::Blocked
                )
                | (Some(RunState::CleanupPending), RunState::Merged)
        );
        if valid {
            Ok(())
        } else {
            Err(format!("invalid run state transition {from:?} -> {to:?}"))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedbackPayload {
    pub task_id: String,
    pub attempt: u32,
    pub stage: String,
    pub exit_code: Option<i32>,
    pub truncated: bool,
    pub violations: Vec<Violation>,
}

#[derive(Debug, Clone)]
pub struct VerifiedStagedOutcome {
    pub tree_oid: String,
    pub staged_diff_sha256: String,
    pub receipt_bytes: String,
    pub receipt_sha256: String,
}

#[derive(Debug)]
pub struct StagedVerifyFailure {
    pub stage: &'static str,
    pub exit_code: Option<i32>,
    pub violations: Vec<Violation>,
    pub retryable: bool,
    pub cleanup_pending: Option<Box<PendingTree>>,
    pub message: String,
}

pub struct RepoLock {
    _file: File,
    common_git_dir: PathBuf,
}

impl RepoLock {
    pub fn acquire(common_git_dir: &Path) -> Result<Self, String> {
        let canon = common_git_dir
            .canonicalize()
            .map(git::strip_verbatim)
            .map_err(|e| format!("failed to canonicalize common git dir: {e}"))?;
        let state_dir = ensure_link_safe_subdir(&canon, "bitelock")?;
        let lock_path = state_dir.join("lock");
        if let Ok(meta) = fs::symlink_metadata(&lock_path) {
            if routing::is_link(&meta) || !meta.is_file() {
                return Err(format!("unsafe repository lock path {}", lock_path.display()));
            }
        }
        let file = open_exclusive_lock(&lock_path)?;
        Ok(Self {
            _file: file,
            common_git_dir: canon,
        })
    }

    pub fn common_dir(&self) -> &Path {
        &self.common_git_dir
    }
}

#[cfg(unix)]
fn open_exclusive_lock(path: &Path) -> Result<File, String> {
    use std::os::fd::AsRawFd;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("failed to open lock {}: {e}", path.display()))?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == -1 {
        let err = io::Error::last_os_error();
        if err
            .raw_os_error()
            .is_some_and(|code| code == libc::EWOULDBLOCK || code == libc::EAGAIN) // CHANGED
        {
            return Err("another bitelock operation holds the repository lock".to_string());
        }
        return Err(format!("failed to acquire lock {}: {err}", path.display()));
    }
    Ok(file)
}

#[cfg(windows)]
fn open_exclusive_lock(path: &Path) -> Result<File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
        .map_err(|err| {
            if err.raw_os_error() == Some(32) || err.kind() == io::ErrorKind::PermissionDenied {
                "another bitelock operation holds the repository lock".to_string()
            } else {
                format!("failed to acquire lock {}: {err}", path.display())
            }
        })
}

pub(crate) fn is_hex_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[allow(dead_code)]
pub(crate) fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_safe_id(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn ensure_link_safe_subdir(base: &Path, rel: &str) -> Result<PathBuf, String> {
    let mut cur = base.to_path_buf();
    for seg in rel.split('/').filter(|s| !s.is_empty()) {
        if seg == "." || seg == ".." || seg.contains('\\') || seg.contains('\0') {
            return Err(format!("invalid directory segment {seg:?}"));
        }
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if routing::is_link(&meta) || !meta.is_dir() {
                    return Err(format!("unsafe non-directory or linked path {}", cur.display()));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => match fs::create_dir(&cur) {
                Ok(()) => {}
                Err(ce) if ce.kind() == io::ErrorKind::AlreadyExists => {
                    let meta = fs::symlink_metadata(&cur)
                        .map_err(|e| format!("failed to inspect {}: {e}", cur.display()))?;
                    if routing::is_link(&meta) || !meta.is_dir() {
                        return Err(format!("unsafe non-directory or linked path {}", cur.display()));
                    }
                }
                Err(ce) => {
                    return Err(format!("failed to create directory {}: {ce}", cur.display()));
                }
            },
            Err(err) => return Err(format!("failed to inspect {}: {err}", cur.display())),
        }
    }
    Ok(cur)
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("invalid target path {}", target.display()))?;
    let seq = NEXT_RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".bitelock-tmp-{}-{seq}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| format!("failed to create temp file {}: {e}", tmp.display()))?;
    let res = file
        .write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| format!("failed to write temp file {}: {e}", tmp.display()));
    drop(file);
    if let Err(err) = res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("failed to replace {}: {e}", target.display())
    })
}

pub fn save_binding_atomic(
    common_git_dir: &Path,
    record: &TaskBindingRecord,
) -> Result<PathBuf, String> {
    record.validate()?;
    let runs_dir = ensure_link_safe_subdir(common_git_dir, &format!("bitelock/runs/{}", record.run_id))?;
    let target = runs_dir.join(format!("{}.json", record.task_id));
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if routing::is_link(&meta) || !meta.is_file() {
            return Err(format!("unsafe binding target {}", target.display()));
        }
        let prev = load_binding(&target)?;
        if prev.state != record.state {
            TaskBindingRecord::validate_transition(Some(prev.state), record.state)?;
        }
    } else {
        TaskBindingRecord::validate_transition(None, record.state)?;
    }
    let mut json = serde_json::to_string_pretty(record)
        .map_err(|e| format!("failed to serialize binding record: {e}"))?;
    json.push('\n');
    write_file_atomic(&target, json.as_bytes())?;
    Ok(target)
}

pub fn load_binding(path: &Path) -> Result<TaskBindingRecord, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("failed to stat binding {}: {e}", path.display()))?;
    if routing::is_link(&meta) || !meta.is_file() {
        return Err(format!("unsafe binding path {}", path.display()));
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read binding {}: {e}", path.display()))?;
    let rec: TaskBindingRecord = serde_json::from_str(&raw)
        .map_err(|e| format!("malformed binding {}: {e}", path.display()))?;
    rec.validate()?;
    Ok(rec)
}

pub(crate) type ScannedBinding = Result<(PathBuf, TaskBindingRecord), (PathBuf, String)>;

/// Scans all binding JSON files under `<common-git-dir>/bitelock/runs/*/*.json`,
/// preserving per-file validation/parse errors for `merge` and `doctor` diagnostics.
pub(crate) fn scan_run_bindings(common_git_dir: &Path) -> Result<Vec<ScannedBinding>, String> {
    let runs_root = common_git_dir.join("bitelock").join("runs");
    match fs::symlink_metadata(&runs_root) {
        Ok(meta) => {
            if routing::is_link(&meta) || !meta.is_dir() {
                return Err(format!("unsafe runs directory {}", runs_root.display()));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("failed to inspect {}: {err}", runs_root.display())),
    }
    let mut out = Vec::new();
    for run_entry in fs::read_dir(&runs_root)
        .map_err(|e| format!("failed to read {}: {e}", runs_root.display()))?
    {
        let run_entry = run_entry.map_err(|e| format!("read_dir error: {e}"))?;
        let run_path = run_entry.path();
        let Ok(meta) = fs::symlink_metadata(&run_path) else {
            continue;
        };
        if routing::is_link(&meta) || !meta.is_dir() {
            continue;
        }
        for file_entry in fs::read_dir(&run_path)
            .map_err(|e| format!("failed to read {}: {e}", run_path.display()))?
        {
            let file_entry = file_entry.map_err(|e| format!("read_dir error: {e}"))?;
            let path = file_entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                match load_binding(&path) {
                    Ok(rec) => out.push(Ok((path, rec))),
                    Err(err) => out.push(Err((path, err))),
                }
            }
        }
    }
    out.sort_by(|a, b| {
        let ka = match a {
            Ok((p, r)) => (r.run_id.clone(), r.task_id.clone(), p.clone()),
            Err((p, _)) => (String::new(), String::new(), p.clone()),
        };
        let kb = match b {
            Ok((p, r)) => (r.run_id.clone(), r.task_id.clone(), p.clone()),
            Err((p, _)) => (String::new(), String::new(), p.clone()),
        };
        ka.cmp(&kb)
    });
    Ok(out)
}

#[allow(dead_code)]
pub fn list_run_bindings(common_git_dir: &Path) -> Result<Vec<(PathBuf, TaskBindingRecord)>, String> {
    let mut out = Vec::new();
    for item in scan_run_bindings(common_git_dir)? {
        match item {
            Ok(pair) => out.push(pair),
            Err((_, err)) => return Err(err),
        }
    }
    Ok(out)
}

pub fn resolve_executable(cmd: &str, forbidden_roots: &[&Path]) -> Result<PathBuf, String> {
    if !routing::valid_command(cmd) {
        return Err(format!("invalid or unsafe executable {cmd:?}"));
    }
    let mut forbidden_canon = Vec::new();
    for root in forbidden_roots {
        if let Ok(c) = root.canonicalize() {
            forbidden_canon.push(git::strip_verbatim(c));
        }
    }

    let validate_candidate = |candidate: &Path| -> Result<PathBuf, String> {
        let meta = fs::metadata(candidate)
            .map_err(|e| format!("executable {} not accessible: {e}", candidate.display()))?;
        if !meta.is_file() {
            return Err(format!("executable {} is not a regular file", candidate.display()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                return Err(format!("executable {} lacks execute permission", candidate.display()));
            }
        }
        if is_windows_batch(candidate) {
            return Err(format!(
                "Windows batch wrappers are unsupported: {}",
                candidate.display()
            ));
        }
        let canon = candidate
            .canonicalize()
            .map(git::strip_verbatim)
            .map_err(|e| format!("failed to canonicalize {}: {e}", candidate.display()))?;
        if is_windows_batch(&canon) {
            return Err(format!(
                "Windows batch wrappers are unsupported: {}",
                canon.display()
            ));
        }
        for root in &forbidden_canon {
            if canon.starts_with(root) {
                return Err(format!(
                    "executable {} cannot reside inside {}",
                    canon.display(),
                    root.display()
                ));
            }
        }
        Ok(candidate.to_path_buf())
    };

    let raw_path = Path::new(cmd);
    if raw_path.is_absolute() {
        return validate_candidate(raw_path);
    }

    let path_env = std::env::var_os("PATH")
        .ok_or_else(|| format!("cannot resolve {cmd:?}: PATH is not set"))?;
    for dir in std::env::split_paths(&path_env) {
        if !dir.is_absolute() {
            continue;
        }
        #[cfg(windows)]
        {
            if raw_path.extension().is_some() {
                let candidate = dir.join(cmd);
                if fs::metadata(&candidate).is_ok() {
                    return validate_candidate(&candidate);
                }
            } else {
                let pathext = std::env::var("PATHEXT")
                    .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
                for ext in pathext.split(';').filter(|e| !e.is_empty()) {
                    let ext_lower = ext.to_ascii_lowercase();
                    let candidate = dir.join(format!("{cmd}{ext}"));
                    if fs::symlink_metadata(&candidate).is_ok() {
                        if ext_lower == ".bat" || ext_lower == ".cmd" {
                            return Err(format!(
                                "Windows batch wrapper {cmd:?} ({}) is unsupported",
                                candidate.display()
                            ));
                        }
                        if ext_lower == ".exe" || ext_lower == ".com" {
                            return validate_candidate(&candidate);
                        }
                    }
                }
                let bare = dir.join(cmd);
                if fs::metadata(&bare).is_ok() {
                    return validate_candidate(&bare);
                }
            }
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let candidate = dir.join(cmd);
            if let Ok(meta) = fs::metadata(&candidate) {
                if meta.is_file() && (meta.permissions().mode() & 0o111 != 0) {
                    return validate_candidate(&candidate);
                }
            }
        }
    }

    Err(format!(
        "executable {cmd:?} not found on trusted absolute PATH entries"
    ))
}

fn is_windows_batch(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd")
    })
}

pub fn sanitized_child_env(extra: &[(&str, &str)]) -> Vec<(OsString, Option<OsString>)> {
    let mut env = Vec::new();
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if upper.starts_with("GIT_") || upper.starts_with("BITELOCK_") {
            env.push((name, None));
        }
    }
    for (k, v) in extra {
        env.push((OsString::from(k), Some(OsString::from(v))));
    }
    env
}

pub fn run_scout(args: &ScoutArgs) -> u8 {
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock scout error: failed to determine current directory: {err}");
            return EXIT_ERROR;
        }
    };
    let repo = match routing::repo_root(&cwd) {
        Ok(r) => r,
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock scout blocked: {msg}");
            return EXIT_BLOCK;
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock scout error: {msg}");
            return EXIT_ERROR;
        }
    };
    let config = match RunnerConfig::load(&repo) {
        Ok(c) => c,
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock scout blocked: {msg}");
            return EXIT_BLOCK;
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock scout error: {msg}");
            return EXIT_ERROR;
        }
    };
    let Some(scout_id) = config.scout.as_deref() else {
        eprintln!("bitelock scout error: no 'scout' runner configured in .bitelock/runners.json");
        return EXIT_ERROR;
    };
    let runner = match config.require(scout_id, Capability::Scout) {
        Ok(r) if !r.write_access => r,
        Ok(_) => {
            eprintln!("bitelock scout blocked: scout runner {scout_id:?} cannot have write_access");
            return EXIT_BLOCK;
        }
        Err(err) => {
            eprintln!("bitelock scout error: {err}");
            return EXIT_ERROR;
        }
    };
    let git_exe = match resolve_executable("git", &[&repo]) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("bitelock scout error: {err}");
            return EXIT_ERROR;
        }
    };
    let common_dir = match git::common_git_dir(&git_exe, &repo) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock scout error: {err}");
            return EXIT_ERROR;
        }
    };
    let _lock = match RepoLock::acquire(&common_dir) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("bitelock scout error: {err}");
            return EXIT_ERROR;
        }
    };
    let scout_exe = match resolve_executable(&runner.cmd, &[&repo]) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("bitelock scout error: {err}");
            return EXIT_ERROR;
        }
    };
    let cwd_canon = match cwd.canonicalize() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("bitelock scout error: {err}");
            return EXIT_ERROR;
        }
    };
    let target = if args.path.is_absolute() || cwd_canon == repo {
        args.path.clone()
    } else if let Ok(rel_cwd) = cwd_canon.strip_prefix(&repo) {
        if args.path == Path::new(".") {
            rel_cwd.to_path_buf()
        } else {
            rel_cwd.join(&args.path)
        }
    } else {
        args.path.clone()
    };

    let args_os: Vec<OsString> = runner.args.iter().map(OsString::from).collect();
    let env = sanitized_child_env(&[]);
    let cancelled = AtomicBool::new(false);
    match scout::run(scout::Request {
        repo: &repo,
        target: &target,
        git: &git_exe,
        program: &scout_exe,
        args: &args_os,
        env: &env,
        write_access: runner.write_access,
        timeout: Duration::from_secs(u64::from(config.worker_timeout_sec)),
        cancelled: &cancelled,
    }) {
        Ok(published) => {
            if !published.stderr.is_empty() {
                let _ = io::stderr().write_all(&published.stderr);
            }
            println!(
                "scout: published .project/BRIEF.md from committed files at {}",
                published.commit
            );
            EXIT_PASS
        }
        Err(err) => {
            eprintln!("bitelock scout: {err}");
            classify_scout_error(&err)
        }
    }
}

fn classify_scout_error(err: &io::Error) -> u8 {
    if err.kind() == io::ErrorKind::InvalidData {
        return EXIT_BLOCK;
    }
    let msg = err.to_string();
    if msg.starts_with("scout failed: ")
        && !msg.contains("process I/O failed")
        && !msg.contains("process setup failed")
    {
        EXIT_BLOCK
    } else {
        EXIT_ERROR
    }
}

pub fn run_dispatch(args: &DispatchArgs) -> u8 {
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock dispatch error: failed to determine current directory: {err}");
            return EXIT_ERROR;
        }
    };
    if args.dry_run {
        return run_dry_run(&cwd, args);
    }
    run_real_dispatch(&cwd, args)
}

pub(crate) fn load_policy_read_only(
    repo: &Path,
) -> Result<Option<(String, Vec<u8>, RiskPolicy)>, u8> {
    let candidates = [
        ".bitelock/RISK_POLICY.json",
        ".project/RISK_POLICY.json",
        "RISK_POLICY.json",
    ];
    let mut found: Option<(&str, PathBuf)> = None;
    for rel in candidates {
        match routing::existing_path(repo, rel, false) {
            Ok(Some(path)) => {
                if found.is_none() {
                    found = Some((rel, path));
                }
            }
            Ok(None) => {}
            Err(RoutingError::Unsafe(msg)) => {
                eprintln!("bitelock dispatch blocked: unsafe policy path {rel}: {msg}");
                return Err(EXIT_BLOCK);
            }
            Err(RoutingError::Invalid(msg)) => {
                eprintln!("bitelock dispatch error: {msg}");
                return Err(EXIT_ERROR);
            }
        }
    }
    let Some((rel, path)) = found else {
        return Ok(None);
    };
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("bitelock dispatch error: failed to read {}: {err}", path.display());
            return Err(EXIT_ERROR);
        }
    };
    let raw = match std::str::from_utf8(&bytes) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("bitelock dispatch error: invalid UTF-8 in {rel}: {err}");
            return Err(EXIT_ERROR);
        }
    };
    let policy = match RiskPolicy::parse_and_validate(raw) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("bitelock dispatch error: {err}");
            return Err(EXIT_ERROR);
        }
    };
    Ok(Some((rel.to_string(), bytes, policy)))
}

fn run_dry_run(cwd: &Path, args: &DispatchArgs) -> u8 {
    let repo = match routing::repo_root(cwd) {
        Ok(r) => r,
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock dispatch blocked: {msg}");
            return EXIT_BLOCK;
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock dispatch error: {msg}");
            return EXIT_ERROR;
        }
    };
    let config = match RunnerConfig::load(&repo) {
        Ok(c) => c,
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock dispatch blocked: {msg}");
            return EXIT_BLOCK;
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock dispatch error: {msg}");
            return EXIT_ERROR;
        }
    };
    let policy_info = match load_policy_read_only(&repo) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let protected_paths = policy_info
        .as_ref()
        .map(|(_, _, p)| p.protected_paths.as_slice())
        .unwrap_or(&[]);
    let tasks = match routing::load_tasks(&repo, protected_paths) {
        Ok(t) => t,
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock dispatch blocked: {msg}");
            return EXIT_BLOCK;
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock dispatch error: {msg}");
            return EXIT_ERROR;
        }
    };
    let map_refs: Vec<&str> = args.map.iter().map(String::as_str).collect();
    let plan = match routing::plan(&config, &tasks, args.worker.as_deref(), &map_refs) {
        Ok(p) => p,
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock dispatch blocked: {msg}");
            return EXIT_BLOCK;
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock dispatch error: {msg}");
            return EXIT_ERROR;
        }
    };
    print_dry_run_table(&plan);
    if plan.conflicts.is_empty() {
        EXIT_PASS
    } else {
        EXIT_BLOCK
    }
}

fn print_dry_run_table(plan: &RoutePlan<'_>) {
    println!("TASK | TITLE | RUNNER | DECIDED_BY | REASON | SCOPE_CONFLICT");
    for route in &plan.routes {
        let mut task_conflicts = Vec::new();
        for conflict in &plan.conflicts {
            if conflict.task_ids.contains(&route.task.id.as_str()) {
                task_conflicts.push(format!(
                    "{} ({})",
                    conflict.path,
                    conflict.task_ids.join(", ")
                ));
            }
        }
        let conflict_col = if task_conflicts.is_empty() {
            "none".to_string()
        } else {
            task_conflicts.join("; ")
        };
        println!(
            "{} | {} | {} | {} | {} | {}",
            routing::display_field(&route.task.id),
            routing::display_field(&route.task.title),
            routing::display_field(&route.runner.id),
            routing::display_field(route.decision.label()),
            routing::display_field(route.reason),
            routing::display_field(&conflict_col),
        );
    }
}

pub(crate) struct StatusEntry {
    pub x: u8,
    pub y: u8,
    pub path: String,
    pub orig_path: Option<String>,
}

pub(crate) fn parse_status_z(raw: &[u8]) -> Result<Vec<StatusEntry>, String> {
    let mut entries = Vec::new();
    let mut parts = raw.split(|&b| b == 0).filter(|s| !s.is_empty());
    while let Some(rec) = parts.next() {
        if rec.len() < 4 || rec[2] != b' ' {
            return Err("malformed git status -z record".to_string());
        }
        let x = rec[0];
        let y = rec[1];
        let raw_path = std::str::from_utf8(&rec[3..])
            .map_err(|_| "lossy non-UTF-8 changed path in git status".to_string())?;
        let path_str = if x == b'?' && y == b'?' {
            raw_path.strip_suffix('/').unwrap_or(raw_path)
        } else {
            raw_path
        };
        let path = validate_changed_rel_path(path_str)?;
        let orig_path = if x == b'R' || x == b'C' || y == b'R' || y == b'C' {
            let orig_bytes = parts
                .next()
                .ok_or_else(|| "missing rename/copy origin in git status -z".to_string())?;
            let orig_str = std::str::from_utf8(orig_bytes)
                .map_err(|_| "lossy non-UTF-8 rename origin in git status".to_string())?;
            Some(validate_changed_rel_path(orig_str)?)
        } else {
            None
        };
        entries.push(StatusEntry {
            x,
            y,
            path,
            orig_path,
        });
    }
    Ok(entries)
}

fn validate_changed_rel_path(raw: &str) -> Result<String, String> {
    if raw.contains('\\') || raw.contains('\0') || raw.starts_with('/') {
        return Err(format!("unsafe changed path {raw:?}"));
    }
    let norm = normalize_posix_path(raw);
    if norm.is_empty()
        || norm.split('/').any(|seg| {
            seg.is_empty()
                || seg == "."
                || seg == ".."
                || seg == ".git"
                || seg.chars().any(char::is_control)
        })
    {
        return Err(format!("unsafe changed path {raw:?}"));
    }
    Ok(norm)
}

pub(crate) fn is_managed_checkout_residue(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with(".project/logs/") || lower.starts_with(".bitelock/worktrees/")
}

pub(crate) fn verify_clean_base_checkout(
    git_exe: &Path,
    repo: &Path,
    git_dir: &Path,
) -> Result<(String, String), String> {
    if let Some(op) = git::has_in_progress_git_op(git_dir) {
        return Err(format!("Git operation in progress ({op}); abort or finish it first"));
    }
    let sym = git::run_git_sanitized(git_exe, repo, &["symbolic-ref", "--quiet", "HEAD"])
        .map_err(|e| e.to_string())?;
    if !sym.status.success() {
        return Err("dispatch requires a named checked-out branch (detached HEAD)".to_string());
    }
    let base_ref = String::from_utf8(sym.stdout)
        .map_err(|e| format!("non-UTF-8 HEAD ref: {e}"))?
        .trim()
        .to_string();
    if !base_ref.starts_with("refs/heads/") {
        return Err(format!("unexpected HEAD ref {base_ref:?}"));
    }
    let base_oid = git::run_git_sanitized_checked(git_exe, repo, &["rev-parse", "--verify", "HEAD^{commit}"])
        .map_err(|e| format!("HEAD is not a valid commit: {e}"))?
        .trim()
        .to_string();
    if !is_hex_oid(&base_oid) {
        return Err(format!("invalid base commit OID {base_oid:?}"));
    }
    let ref_oid = git::run_git_sanitized_checked(git_exe, repo, &["show-ref", "--verify", "--hash", &base_ref])
        .map_err(|e| format!("failed to resolve {base_ref}: {e}"))?
        .trim()
        .to_string();
    if ref_oid != base_oid {
        return Err(format!("base ref {base_ref} does not match HEAD {base_oid}"));
    }
    let status_out = git::run_git_sanitized(
        git_exe,
        repo,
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
        return Err("git status failed on base checkout".to_string());
    }
    let entries = parse_status_z(&status_out.stdout)?;
    for entry in entries {
        if entry.x == b'?' && entry.y == b'?' && is_managed_checkout_residue(&entry.path) {
            continue;
        }
        return Err(format!(
            "base checkout is not clean (found uncommitted change at {:?})",
            entry.path
        ));
    }
    Ok((base_ref, base_oid))
}

pub(crate) fn verify_pinned_policy(
    git_exe: &Path,
    repo: &Path,
    base_oid: &str,
    expected_rel: &str,
    expected_bytes: &[u8],
) -> Result<(), String> {
    let resolved = routing::existing_path(repo, expected_rel, false)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("pinned policy {expected_rel} disappeared"))?;
    let actual_bytes =
        fs::read(&resolved).map_err(|e| format!("failed to read {expected_rel}: {e}"))?;
    if actual_bytes != expected_bytes {
        return Err(format!("pinned policy {expected_rel} drifted on disk"));
    }
    let committed_bytes =
        git::cat_file_blob(git_exe, repo, &format!("{base_oid}:{expected_rel}"))?;
    if committed_bytes != expected_bytes {
        return Err(format!(
            "policy {expected_rel} does not match committed bytes at {base_oid}"
        ));
    }
    // Reject higher-precedence untracked or linked shadows.
    for candidate in [
        ".bitelock/RISK_POLICY.json",
        ".project/RISK_POLICY.json",
        "RISK_POLICY.json",
    ] {
        if candidate == expected_rel {
            break;
        }
        if routing::existing_path(repo, candidate, false)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err(format!("higher-precedence policy shadow found at {candidate}"));
        }
    }
    Ok(())
}

fn run_real_dispatch(cwd: &Path, args: &DispatchArgs) -> u8 {
    let repo = match routing::repo_root(cwd) {
        Ok(r) => git::strip_verbatim(r),
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock dispatch blocked: {msg}");
            return EXIT_BLOCK;
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock dispatch error: {msg}");
            return EXIT_ERROR;
        }
    };
    let git_exe = match resolve_executable("git", &[&repo]) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("bitelock dispatch error: {err}");
            return EXIT_ERROR;
        }
    };
    let top = match git::run_git_sanitized_checked(&git_exe, &repo, &["rev-parse", "--show-toplevel"]) {
        Ok(t) => t,
        Err(err) => {
            eprintln!("bitelock dispatch error: {err}");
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
        eprintln!("bitelock dispatch error: repository root mismatch");
        return EXIT_ERROR;
    }
    let common_dir = match git::common_git_dir(&git_exe, &repo) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock dispatch error: {err}");
            return EXIT_ERROR;
        }
    };
    let base_git_dir = match git::git_dir(&git_exe, &repo) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock dispatch error: {err}");
            return EXIT_ERROR;
        }
    };
    let lock = match RepoLock::acquire(&common_dir) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("bitelock dispatch error: {err}");
            return EXIT_ERROR;
        }
    };
    let common_dir = lock.common_dir().to_path_buf();

    let (base_ref, base_oid) = match verify_clean_base_checkout(&git_exe, &repo, &base_git_dir) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("bitelock dispatch error: {err}");
            return EXIT_ERROR;
        }
    };

    let config = match RunnerConfig::load(&repo) {
        Ok(c) => c,
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock dispatch blocked: {msg}");
            return EXIT_BLOCK;
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock dispatch error: {msg}");
            return EXIT_ERROR;
        }
    };

    let (policy_rel, policy_bytes, policy) = match load_policy_read_only(&repo) {
        Ok(Some(v)) => v,
        Ok(None) => {
            eprintln!("bitelock dispatch error: missing RISK_POLICY.json");
            return EXIT_ERROR;
        }
        Err(code) => return code,
    };
    if let Err(err) = policy.validate_for_dispatch() {
        eprintln!("bitelock dispatch error: {err}");
        return EXIT_ERROR;
    }
    if let Err(err) = verify_pinned_policy(&git_exe, &repo, &base_oid, &policy_rel, &policy_bytes) {
        eprintln!("bitelock dispatch error: {err}");
        return EXIT_ERROR;
    }
    let policy_sha256 = sha256_hex(&policy_bytes);

    let tasks = match routing::load_tasks(&repo, &policy.protected_paths) {
        Ok(t) => t,
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock dispatch blocked: {msg}");
            return EXIT_BLOCK;
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock dispatch error: {msg}");
            return EXIT_ERROR;
        }
    };
    let map_refs: Vec<&str> = args.map.iter().map(String::as_str).collect();
    let plan = match routing::plan(&config, &tasks, args.worker.as_deref(), &map_refs) {
        Ok(p) => p,
        Err(RoutingError::Unsafe(msg)) => {
            eprintln!("bitelock dispatch blocked: {msg}");
            return EXIT_BLOCK;
        }
        Err(RoutingError::Invalid(msg)) => {
            eprintln!("bitelock dispatch error: {msg}");
            return EXIT_ERROR;
        }
    };
    if !plan.conflicts.is_empty() {
        print_dry_run_table(&plan);
        return EXIT_BLOCK;
    }
    if plan.routes.is_empty() {
        println!("dispatch: 0 opted-in tasks; nothing to do.");
        return EXIT_PASS;
    }

    // Pre-resolve all worker and check executables before creating any worktree.
    let mut resolved_workers = Vec::with_capacity(plan.routes.len());
    for route in &plan.routes {
        match resolve_executable(&route.runner.cmd, &[&repo]) {
            Ok(p) => resolved_workers.push(p),
            Err(err) => {
                eprintln!(
                    "bitelock dispatch error: runner '{}' for {}: {err}",
                    route.runner.id, route.task.id
                );
                return EXIT_ERROR;
            }
        }
    }
    let mut resolved_checks = Vec::with_capacity(policy.checks.len());
    for check in &policy.checks {
        match resolve_executable(&check.cmd, &[&repo]) {
            Ok(p) => resolved_checks.push(p),
            Err(err) => {
                eprintln!(
                    "bitelock dispatch error: check '{}': {err}",
                    check.name
                );
                return EXIT_ERROR;
            }
        }
    }

    let run_id = match allocate_run_id(&common_dir) {
        Ok(id) => id,
        Err(err) => {
            eprintln!("bitelock dispatch error: {err}");
            return EXIT_ERROR;
        }
    };
    if let Err(err) = preflight_run_collisions(&git_exe, &repo, &run_id, &plan) {
        eprintln!("bitelock dispatch error: {err}");
        return EXIT_ERROR;
    }

    let specs_dir = match ensure_link_safe_subdir(&common_dir, &format!("bitelock/runs/{run_id}/specs")) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock dispatch error: {err}");
            return EXIT_ERROR;
        }
    };
    let mut spec_paths = Vec::with_capacity(plan.routes.len());
    for route in &plan.routes {
        let task_rel = format!(".project/tasks/{}.md", route.task.id);
        let src = match routing::existing_path(&repo, &task_rel, false) {
            Ok(Some(p)) => p,
            _ => {
                eprintln!("bitelock dispatch error: missing {task_rel}");
                return EXIT_ERROR;
            }
        };
        let bytes = match fs::read(&src) {
            Ok(b) => b,
            Err(err) => {
                eprintln!("bitelock dispatch error: failed to read {task_rel}: {err}");
                return EXIT_ERROR;
            }
        };
        let dst = specs_dir.join(format!("{}.md", route.task.id));
        if let Err(err) = write_file_atomic(&dst, &bytes) {
            eprintln!("bitelock dispatch error: {err}");
            return EXIT_ERROR;
        }
        spec_paths.push(dst);
    }

    let check_names: Vec<String> = policy.checks.iter().map(|c| c.name.clone()).collect();
    let ctx = DispatchContext {
        run_id: &run_id,
        repo: &repo,
        common_dir: &common_dir,
        git_exe: &git_exe,
        base_ref: &base_ref,
        base_oid: &base_oid,
        policy: &policy,
        policy_rel: &policy_rel,
        policy_bytes: &policy_bytes,
        policy_sha256: &policy_sha256,
        check_names: &check_names,
        resolved_checks: &resolved_checks,
        timeout: Duration::from_secs(u64::from(config.worker_timeout_sec)),
        max_retries: config.max_self_heal_retries,
        git_meta_lock: Mutex::new(()),
        cancelled: AtomicBool::new(false),
        stop_queue: AtomicBool::new(false),
    };

    let next_idx = Mutex::new(0usize);
    let results: Mutex<Vec<TaskDispatchOutcome>> = Mutex::new(Vec::with_capacity(plan.routes.len()));
    let pool_size = (config.max_parallel_workers as usize)
        .max(1)
        .min(plan.routes.len());

    thread::scope(|scope| {
        for _ in 0..pool_size {
            scope.spawn(|| loop {
                if ctx.stop_queue.load(Ordering::Acquire) {
                    break;
                }
                let idx = {
                    let mut guard = next_idx.lock().expect("queue lock");
                    if ctx.stop_queue.load(Ordering::Acquire) || *guard >= plan.routes.len() {
                        break;
                    }
                    let cur = *guard;
                    *guard += 1;
                    cur
                };
                let outcome = execute_task_slot(
                    &ctx,
                    &plan.routes[idx],
                    &resolved_workers[idx],
                    &spec_paths[idx],
                );
                if outcome.exit_code != EXIT_PASS {
                    ctx.stop_queue.store(true, Ordering::Release);
                }
                results.lock().expect("results lock").push(outcome);
            });
        }
    });

    let mut outcomes = results.into_inner().expect("results lock");
    outcomes.sort_by(|a, b| a.task_id.cmp(&b.task_id));

    let mut overall = EXIT_PASS;
    for outcome in &outcomes {
        println!(
            "dispatch {}: {} ({})",
            outcome.task_id, outcome.status_label, outcome.detail
        );
        if outcome.exit_code == EXIT_ERROR {
            overall = EXIT_ERROR;
        } else if outcome.exit_code == EXIT_BLOCK && overall == EXIT_PASS {
            overall = EXIT_BLOCK;
        }
    }
    overall
}

fn allocate_run_id(common_dir: &Path) -> Result<String, String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let runs_parent = ensure_link_safe_subdir(common_dir, "bitelock/runs")?;
    for _ in 0..32 {
        let seq = NEXT_RUN_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = format!("run-{ts}-{}-{seq}", std::process::id());
        if !runs_parent.join(&candidate).exists() {
            return Ok(candidate);
        }
    }
    Err("failed to allocate unique dispatch run_id".to_string())
}

fn preflight_run_collisions(
    git_exe: &Path,
    repo: &Path,
    run_id: &str,
    plan: &RoutePlan<'_>,
) -> Result<(), String> {
    for route in &plan.routes {
        let tid = &route.task.id;
        let wt = repo.join(".bitelock").join("worktrees").join(tid);
        if fs::symlink_metadata(&wt).is_ok() {
            return Err(format!(
                "worktree path already exists for {tid}: {}",
                wt.display()
            ));
        }
        let branch_ref = format!("refs/heads/bitelock/{run_id}/{tid}");
        let exists = git::run_git_sanitized(git_exe, repo, &["show-ref", "--verify", "--quiet", &branch_ref])
            .map_err(|e| e.to_string())?;
        if exists.status.success() {
            return Err(format!("branch {branch_ref} already exists"));
        }
        let log_dir = repo.join(".project").join("logs").join(run_id).join(tid);
        if fs::symlink_metadata(&log_dir).is_ok() {
            return Err(format!("log directory already exists: {}", log_dir.display()));
        }
    }
    Ok(())
}

struct DispatchContext<'a> {
    run_id: &'a str,
    repo: &'a Path,
    common_dir: &'a Path,
    git_exe: &'a Path,
    base_ref: &'a str,
    base_oid: &'a str,
    policy: &'a RiskPolicy,
    policy_rel: &'a str,
    policy_bytes: &'a [u8],
    policy_sha256: &'a str,
    check_names: &'a [String],
    resolved_checks: &'a [PathBuf],
    timeout: Duration,
    max_retries: u32,
    git_meta_lock: Mutex<()>,
    cancelled: AtomicBool,
    stop_queue: AtomicBool,
}

struct TaskDispatchOutcome {
    task_id: String,
    status_label: &'static str,
    detail: String,
    exit_code: u8,
}

fn execute_task_slot(
    ctx: &DispatchContext<'_>,
    route: &routing::Route<'_>,
    worker_exe: &Path,
    spec_path: &Path,
) -> TaskDispatchOutcome {
    let tid = &route.task.id;
    let worker_ref = format!("refs/heads/bitelock/{}/{}", ctx.run_id, tid);
    let branch_short = format!("bitelock/{}/{}", ctx.run_id, tid);
    let wt_rel = format!(".bitelock/worktrees/{tid}");
    let wt_path = ctx.repo.join(".bitelock").join("worktrees").join(tid);

    let mut record = TaskBindingRecord {
        version: 1,
        run_id: ctx.run_id.to_string(),
        task_id: tid.clone(),
        state: RunState::Preparing,
        base_ref: ctx.base_ref.to_string(),
        worker_ref: worker_ref.clone(),
        worktree_path: wt_rel,
        base_oid: ctx.base_oid.to_string(),
        candidate_oid: None,
        tree_oid: None,
        scope_files: route.task.scope_files.clone(),
        staged_diff_sha256: None,
        policy_rel_path: ctx.policy_rel.to_string(),
        policy_sha256: ctx.policy_sha256.to_string(),
        check_names: ctx.check_names.to_vec(),
        receipt_sha256: None,
        receipt_bytes: None,
        integration_oid: None,
        selected_task_ids: None,
        error: None,
    };

    if let Err(err) = save_binding_atomic(ctx.common_dir, &record) {
        return TaskDispatchOutcome {
            task_id: tid.clone(),
            status_label: "ERROR",
            detail: err,
            exit_code: EXIT_ERROR,
        };
    }

    let wt_parent = match ensure_link_safe_subdir(ctx.repo, ".bitelock/worktrees") {
        Ok(p) => p,
        Err(err) => return fail_slot_no_worktree(ctx, &mut record, err, EXIT_ERROR),
    };
    let wt_abs = wt_parent.join(tid);

    {
        let _g = ctx.git_meta_lock.lock().expect("git meta lock");
        let wt_str = wt_abs.to_string_lossy().into_owned();
        if let Err(err) = git::run_git_sanitized_checked(
            ctx.git_exe,
            ctx.repo,
            &["worktree", "add", "-b", &branch_short, &wt_str, ctx.base_oid],
        ) {
            return fail_slot_no_worktree(ctx, &mut record, err.to_string(), EXIT_ERROR);
        }
    }

    let wt_canon = match wt_abs.canonicalize().map(git::strip_verbatim) {
        Ok(p) => p,
        Err(err) => {
            return fail_and_cleanup_slot(
                ctx,
                &mut record,
                &wt_path,
                &branch_short,
                format!("worktree canonicalize failed: {err}"),
                true,
                EXIT_ERROR,
            );
        }
    };
    if let Err(err) = verify_worktree_identity(ctx, &wt_canon, &worker_ref) {
        return fail_and_cleanup_slot(ctx, &mut record, &wt_canon, &branch_short, err, true, EXIT_ERROR);
    }

    record.state = RunState::Running;
    if let Err(err) = save_binding_atomic(ctx.common_dir, &record) {
        return fail_and_cleanup_slot(ctx, &mut record, &wt_canon, &branch_short, err, true, EXIT_ERROR);
    }

    let task_log_root = match ensure_link_safe_subdir(
        ctx.repo,
        &format!(".project/logs/{}/{}", ctx.run_id, tid),
    ) {
        Ok(d) => d,
        Err(err) => {
            return fail_and_cleanup_slot(ctx, &mut record, &wt_canon, &branch_short, err, true, EXIT_ERROR);
        }
    };

    let worker_args: Vec<OsString> = route.runner.args.iter().map(OsString::from).collect();
    let max_attempts = 1 + ctx.max_retries;
    let mut prev_feedback_path: Option<PathBuf> = None;

    for attempt in 1..=max_attempts {
        if attempt > 1 {
            if let Err(err) = runner::remove_stale_receipt(&wt_canon) {
                return fail_and_cleanup_slot(
                    ctx,
                    &mut record,
                    &wt_canon,
                    &branch_short,
                    err,
                    true,
                    EXIT_ERROR,
                );
            }
            if let Err(err) = verify_worktree_identity(ctx, &wt_canon, &worker_ref) {
                return fail_and_cleanup_slot(
                    ctx,
                    &mut record,
                    &wt_canon,
                    &branch_short,
                    err,
                    true,
                    EXIT_BLOCK,
                );
            }
        }

        let attempt_dir = match ensure_link_safe_subdir(&task_log_root, &format!("attempt-{attempt}")) {
            Ok(d) => d,
            Err(err) => {
                return fail_and_cleanup_slot(
                    ctx,
                    &mut record,
                    &wt_canon,
                    &branch_short,
                    err,
                    true,
                    EXIT_ERROR,
                );
            }
        };

        let attempt_str = attempt.to_string();
        let spec_str = spec_path.to_string_lossy().into_owned();
        let mut extra_env: Vec<(&str, &str)> = vec![
            ("BITELOCK_TASK_ID", tid.as_str()),
            ("BITELOCK_TASK_SPEC", &spec_str),
            ("BITELOCK_ATTEMPT", &attempt_str),
        ];
        let fb_str;
        if let Some(ref fb) = prev_feedback_path {
            fb_str = fb.to_string_lossy().into_owned();
            extra_env.push(("BITELOCK_FEEDBACK", &fb_str));
        }
        let child_env = sanitized_child_env(&extra_env);

        if let Ok(canon_prog) = worker_exe.canonicalize().map(git::strip_verbatim) {
            if canon_prog.starts_with(&wt_canon) {
                return fail_and_cleanup_slot(
                    ctx,
                    &mut record,
                    &wt_canon,
                    &branch_short,
                    "worker executable inside candidate worktree".to_string(),
                    true,
                    EXIT_ERROR,
                );
            }
        }

        let worker_report = process::run(
            Invocation {
                program: worker_exe,
                cwd: &wt_canon,
                args: &worker_args,
                env: &child_env,
            },
            Output::Logs {
                stdout: &attempt_dir.join("worker.stdout.log"),
                stderr: &attempt_dir.join("worker.stderr.log"),
            },
            ctx.timeout,
            &ctx.cancelled,
        );

        let worker_failure = match worker_report {
            Err(process::Error::Setup(e)) => {
                return fail_and_cleanup_slot(
                    ctx,
                    &mut record,
                    &wt_canon,
                    &branch_short,
                    format!("worker setup failed: {e}"),
                    true,
                    EXIT_ERROR,
                );
            }
            Err(process::Error::Cleanup { source, .. }) => {
                return fail_and_cleanup_slot(
                    ctx,
                    &mut record,
                    &wt_canon,
                    &branch_short,
                    format!("worker cleanup unconfirmed: {source}"),
                    false,
                    EXIT_ERROR,
                );
            }
            Ok(rep) => {
                if matches!(rep.outcome, Outcome::Exited(s) if s.success()) {
                    None
                } else {
                    let exit_code = match rep.outcome {
                        Outcome::Exited(s) => s.code(),
                        _ => None,
                    };
                    let stderr_tail = String::from_utf8_lossy(&rep.stderr);
                    let stdout_tail = String::from_utf8_lossy(&rep.stdout);
                    let detail = format!(
                        "worker failed ({}) stdout_tail={:?} stderr_tail={:?}",
                        rep.outcome,
                        truncate_chars(stdout_tail.trim(), 400),
                        truncate_chars(stderr_tail.trim(), 400)
                    );
                    Some((exit_code, detail))
                }
            }
        };

        if let Some((exit_code, detail)) = worker_failure {
            let v = Violation {
                rule_id: "WORKER_EXECUTION_FAILED".to_string(),
                file: tid.clone(),
                line: None,
                reason: detail.clone(),
                fix_hint: "Inspect attempt logs and ensure the worker exits 0 with valid scoped edits.".to_string(),
            };
            if attempt < max_attempts {
                match write_feedback_json(ctx.common_dir, ctx.run_id, tid, attempt, "worker", exit_code, vec![v]) {
                    Ok(p) => {
                        prev_feedback_path = Some(p);
                        continue;
                    }
                    Err(e) => {
                        return fail_and_cleanup_slot(ctx, &mut record, &wt_canon, &branch_short, e, true, EXIT_ERROR);
                    }
                }
            }
            return fail_and_cleanup_slot(ctx, &mut record, &wt_canon, &branch_short, detail, true, EXIT_BLOCK);
        }

        // Re-verify identity & policy before scope/staging checks.
        if let Err(err) = verify_worktree_identity(ctx, &wt_canon, &worker_ref) {
            return fail_and_cleanup_slot(ctx, &mut record, &wt_canon, &branch_short, err, true, EXIT_BLOCK);
        }

        // Stage & validate scope.
        if let Err(scope_err) = validate_and_stage_scope(ctx, &wt_canon, &route.task.scope_files) {
            if attempt < max_attempts {
                let v = Violation {
                    rule_id: "SCOPE_VIOLATION".to_string(),
                    file: tid.clone(),
                    line: None,
                    reason: scope_err.clone(),
                    fix_hint: "Keep all changes strictly inside task scope_files with a nonempty patch.".to_string(),
                };
                match write_feedback_json(ctx.common_dir, ctx.run_id, tid, attempt, "scope", None, vec![v]) {
                    Ok(p) => {
                        prev_feedback_path = Some(p);
                        continue;
                    }
                    Err(e) => {
                        return fail_and_cleanup_slot(ctx, &mut record, &wt_canon, &branch_short, e, true, EXIT_ERROR);
                    }
                }
            }
            return fail_and_cleanup_slot(ctx, &mut record, &wt_canon, &branch_short, scope_err, true, EXIT_BLOCK);
        }

        let check_env = sanitized_child_env(&[]);
        match verify_staged_candidate(
            &wt_canon,
            ctx.git_exe,
            ctx.base_oid,
            &worker_ref,
            ctx.policy,
            ctx.policy_rel,
            ctx.policy_bytes,
            Some(&route.task.scope_files),
            ctx.resolved_checks,
            ctx.timeout,
            &attempt_dir,
            &check_env,
            &ctx.cancelled,
        ) {
            Ok(verified) => {
                match finalize_ready_commit(ctx, &mut record, &wt_canon, &worker_ref, &verified) {
                    Ok(()) => {
                        return TaskDispatchOutcome {
                            task_id: tid.clone(),
                            status_label: "READY_TO_MERGE",
                            detail: format!(
                                "candidate={} tree={}",
                                record.candidate_oid.as_deref().unwrap_or(""),
                                verified.tree_oid
                            ),
                            exit_code: EXIT_PASS,
                        };
                    }
                    Err(err) => {
                        return fail_and_cleanup_slot(
                            ctx,
                            &mut record,
                            &wt_canon,
                            &branch_short,
                            err,
                            true,
                            EXIT_BLOCK,
                        );
                    }
                }
            }
            Err(failure) => {
                let cleanup_confirmed = failure.cleanup_pending.is_none();
                if failure.retryable && cleanup_confirmed && attempt < max_attempts {
                    if let Err(err) = verify_worktree_identity(ctx, &wt_canon, &worker_ref) {
                        return fail_and_cleanup_slot(
                            ctx,
                            &mut record,
                            &wt_canon,
                            &branch_short,
                            err,
                            true,
                            EXIT_BLOCK,
                        );
                    }
                    match write_feedback_json(
                        ctx.common_dir,
                        ctx.run_id,
                        tid,
                        attempt,
                        failure.stage,
                        failure.exit_code,
                        failure.violations,
                    ) {
                        Ok(p) => {
                            prev_feedback_path = Some(p);
                            continue;
                        }
                        Err(e) => {
                            return fail_and_cleanup_slot(
                                ctx,
                                &mut record,
                                &wt_canon,
                                &branch_short,
                                e,
                                true,
                                EXIT_ERROR,
                            );
                        }
                    }
                }
                let code = if cleanup_confirmed && failure.retryable {
                    EXIT_BLOCK
                } else if !cleanup_confirmed {
                    EXIT_ERROR
                } else {
                    EXIT_BLOCK
                };
                return fail_and_cleanup_slot(
                    ctx,
                    &mut record,
                    &wt_canon,
                    &branch_short,
                    failure.message,
                    cleanup_confirmed,
                    code,
                );
            }
        }
    }

    fail_and_cleanup_slot(
        ctx,
        &mut record,
        &wt_canon,
        &branch_short,
        "exhausted attempts".to_string(),
        true,
        EXIT_BLOCK,
    )
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let end = s.char_indices().nth(max_chars).map(|(i, _)| i).unwrap_or(s.len());
        format!("{}...", &s[..end])
    }
}

fn verify_worktree_identity(
    ctx: &DispatchContext<'_>,
    wt_canon: &Path,
    expected_ref: &str,
) -> Result<(), String> {
    let wt_git_dir = git::git_dir(ctx.git_exe, wt_canon)?;
    if let Some(op) = git::has_in_progress_git_op(&wt_git_dir) {
        return Err(format!("Git operation in progress in worktree ({op})"));
    }
    let sym = git::run_git_sanitized_checked(ctx.git_exe, wt_canon, &["symbolic-ref", "--quiet", "HEAD"])
        .map_err(|e| format!("worktree HEAD detached or invalid: {e}"))?;
    if sym.trim() != expected_ref {
        return Err(format!(
            "worktree ref drifted: expected {expected_ref}, got {:?}",
            sym.trim()
        ));
    }
    let head = git::run_git_sanitized_checked(ctx.git_exe, wt_canon, &["rev-parse", "--verify", "HEAD^{commit}"])
        .map_err(|e| format!("worktree HEAD unreadable: {e}"))?;
    if head.trim() != ctx.base_oid {
        return Err(format!(
            "worktree HEAD {} drifted from pinned base {}",
            head.trim(),
            ctx.base_oid
        ));
    }
    let policy_path = routing::existing_path(wt_canon, ctx.policy_rel, false)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("pinned policy {} missing in worktree", ctx.policy_rel))?;
    let actual_policy =
        fs::read(&policy_path).map_err(|e| format!("failed to read worktree policy: {e}"))?;
    if actual_policy != ctx.policy_bytes {
        return Err("policy bytes drifted in candidate worktree".to_string());
    }
    Ok(())
}

fn validate_and_stage_scope(
    ctx: &DispatchContext<'_>,
    wt_canon: &Path,
    scope_files: &[String],
) -> Result<(), String> {
    // Reject unresolved index entries.
    let unmerged = git::run_git_sanitized_checked(ctx.git_exe, wt_canon, &["ls-files", "-u", "-z"])
        .map_err(|e| e.to_string())?;
    if !unmerged.is_empty() {
        return Err("unresolved index entries present in candidate worktree".to_string());
    }

    // Reject ignored objects at scoped paths unless accounted for.
    let mut ignored_args = vec![
        "-c",
        "core.quotePath=false",
        "status",
        "--porcelain=v1",
        "-z",
        "--ignored=matching",
        "--",
    ];
    for s in scope_files {
        ignored_args.push(s.as_str());
    }
    let ignored_out = git::run_git_sanitized(ctx.git_exe, wt_canon, &ignored_args)
        .map_err(|e| e.to_string())?;
    if !ignored_out.status.success() {
        return Err("git status --ignored failed".to_string());
    }
    for entry in parse_status_z(&ignored_out.stdout)? {
        if entry.x == b'!' && entry.y == b'!' {
            return Err(format!(
                "ignored object exists at scoped path {:?} and cannot be committed silently",
                entry.path
            ));
        }
    }

    let status_out = git::run_git_sanitized(
        ctx.git_exe,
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
        return Err("git status failed in candidate worktree".to_string());
    }
    let entries = parse_status_z(&status_out.stdout)?;
    if entries.is_empty() {
        return Err("empty patch: worker made no changes".to_string());
    }

    let allowed: HashSet<&str> = scope_files.iter().map(String::as_str).collect();
    let mut paths_to_stage = BTreeSet::new();
    for entry in &entries {
        if entry.x == b'U' || entry.y == b'U' {
            return Err(format!("unmerged path {:?}", entry.path));
        }
        if !allowed.contains(entry.path.as_str()) {
            return Err(format!(
                "change outside exact scope_files: {:?}",
                entry.path
            ));
        }
        if let Some(ref orig) = entry.orig_path {
            if !allowed.contains(orig.as_str()) {
                return Err(format!("rename/copy origin outside scope_files: {orig:?}"));
            }
            paths_to_stage.insert(orig.clone());
        }
        verify_worktree_disk_target(wt_canon, &entry.path)?;
        paths_to_stage.insert(entry.path.clone());
    }

    // Stage all permitted changes including deletions.
    let mut add_args: Vec<&str> = vec!["add", "-A", "--"];
    for p in &paths_to_stage {
        add_args.push(p.as_str());
    }
    git::run_git_sanitized_checked(ctx.git_exe, wt_canon, &add_args).map_err(|e| e.to_string())?;

    // Verify no unstaged or untracked residue remains and staged patch is nonempty & clean.
    verify_staged_matches_worktree_and_scope(ctx.git_exe, wt_canon, Some(scope_files))?;
    Ok(())
}

fn verify_worktree_disk_target(wt_canon: &Path, rel_posix: &str) -> Result<(), String> {
    let mut cur = wt_canon.to_path_buf();
    let parts: Vec<&str> = rel_posix.split('/').collect();
    for (idx, part) in parts.iter().enumerate() {
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if routing::is_link(&meta) {
                    return Err(format!("symlink or reparse point rejected at {rel_posix:?}"));
                }
                let is_last = idx + 1 == parts.len();
                if is_last {
                    if !meta.is_file() {
                        return Err(format!(
                            "changed path {rel_posix:?} must be a regular file (not directory/submodule)"
                        ));
                    }
                    // Verify exact component spelling on disk.
                    if cur
                        .canonicalize()
                        .map(git::strip_verbatim)
                        .ok()
                        .as_deref()
                        != Some(cur.as_path())
                    {
                        let parent = cur.parent().unwrap_or(wt_canon);
                        let exact_match = fs::read_dir(parent)
                            .ok()
                            .into_iter()
                            .flatten()
                            .flatten()
                            .any(|e| e.file_name().to_str() == Some(*part));
                        if !exact_match {
                            return Err(format!(
                                "ambiguous or mismatched case spelling for {rel_posix:?}"
                            ));
                        }
                    }
                } else if !meta.is_dir() {
                    return Err(format!("non-directory ancestor for {rel_posix:?}"));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                // Deletion of tracked file: remaining path components won't exist on disk.
                break;
            }
            Err(err) => return Err(format!("failed to inspect {rel_posix:?}: {err}")),
        }
    }
    Ok(())
}

pub(crate) fn verify_staged_matches_worktree_and_scope(
    git_exe: &Path,
    wt_canon: &Path,
    scope_files: Option<&[String]>,
) -> Result<(), String> {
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
        return Err("git status failed during staged check".to_string());
    }
    let entries = parse_status_z(&status_out.stdout)?;
    let mut has_staged = false;
    let allowed: Option<HashSet<&str>> =
        scope_files.map(|s| s.iter().map(String::as_str).collect());
    for entry in entries {
        if entry.x == b'?'
            && entry.y == b'?'
            && entry.path == gate::RECEIPT_REL_PATH
        {
            continue;
        }
        if entry.y != b' ' || entry.x == b' ' || entry.x == b'?' {
            return Err(format!(
                "worktree does not match staged index at {:?}",
                entry.path
            ));
        }
        if let Some(ref set) = allowed {
            if !set.contains(entry.path.as_str()) {
                return Err(format!("staged path outside scope: {:?}", entry.path));
            }
            if let Some(ref orig) = entry.orig_path {
                if !set.contains(orig.as_str()) {
                    return Err(format!("staged rename origin outside scope: {orig:?}"));
                }
            }
        }
        has_staged = true;
    }
    if !has_staged {
        return Err("staged diff is empty".to_string());
    }

    // Reject symlinks (120000) or submodules/gitlinks (160000) in staged diff.
    let raw_diff = git::run_git_sanitized(
        git_exe,
        wt_canon,
        &["-c", "core.quotePath=false", "diff", "--cached", "--raw", "-z"],
    )
    .map_err(|e| e.to_string())?;
    if !raw_diff.status.success() {
        return Err("git diff --cached --raw failed".to_string());
    }
    for rec in raw_diff.stdout.split(|&b| b == 0) {
        if let Some(rest) = rec.strip_prefix(b":") {
            let line = String::from_utf8_lossy(rest);
            let mut cols = line.split_whitespace();
            if let (Some(old_mode), Some(new_mode)) = (cols.next(), cols.next()) {
                if matches!(old_mode, "120000" | "160000")
                    || matches!(new_mode, "120000" | "160000")
                {
                    return Err("symlinks and submodules are forbidden in staged patch".to_string());
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn verify_staged_candidate(
    worktree: &Path,
    git_exe: &Path,
    expected_head: &str,
    expected_ref: &str,
    policy: &RiskPolicy,
    policy_rel_path: &str,
    policy_bytes: &[u8],
    scope_files: Option<&[String]>,
    resolved_checks: &[PathBuf],
    check_timeout: Duration,
    log_dir: &Path,
    check_env: &[(OsString, Option<OsString>)],
    cancelled: &AtomicBool,
) -> Result<VerifiedStagedOutcome, StagedVerifyFailure> {
    let wt_canon = worktree
        .canonicalize()
        .map(git::strip_verbatim)
        .map_err(|e| StagedVerifyFailure {
        stage: "scope",
        exit_code: None,
        violations: Vec::new(),
        retryable: false,
        cleanup_pending: None,
        message: format!("failed to canonicalize worktree: {e}"),
    })?;

    let snapshot_tree = git::write_tree(git_exe, &wt_canon).map_err(|e| StagedVerifyFailure {
        stage: "scope",
        exit_code: None,
        violations: Vec::new(),
        retryable: false,
        cleanup_pending: None,
        message: e,
    })?;
    let staged_diff =
        git::diff_staged(&wt_canon).map_err(|e| StagedVerifyFailure {
            stage: "scope",
            exit_code: None,
            violations: Vec::new(),
            retryable: false,
            cleanup_pending: None,
            message: e.to_string(),
        })?;
    let snapshot_diff_sha = git::canonical_diff_sha256(&staged_diff);

    let assert_unchanged = |stage: &'static str| -> Result<(), StagedVerifyFailure> {
        let non_retryable = |msg: String| StagedVerifyFailure {
            stage,
            exit_code: None,
            violations: vec![Violation {
                rule_id: "SNAPSHOT_DRIFT".to_string(),
                file: ".".to_string(),
                line: None,
                reason: msg.clone(),
                fix_hint: "Verification stages must not alter staged tree, diff, index, policy, or tracked state.".to_string(),
            }],
            retryable: false,
            cleanup_pending: None,
            message: msg,
        };
        let sym = git::run_git_sanitized_checked(
            git_exe,
            &wt_canon,
            &["symbolic-ref", "--quiet", "HEAD"],
        )
        .map_err(|e| non_retryable(e.to_string()))?;
        if sym.trim() != expected_ref {
            return Err(non_retryable(format!(
                "worktree ref changed during {stage}: {:?}",
                sym.trim()
            )));
        }
        let head = git::run_git_sanitized_checked(
            git_exe,
            &wt_canon,
            &["rev-parse", "--verify", "HEAD^{commit}"],
        )
        .map_err(|e| non_retryable(e.to_string()))?;
        if head.trim() != expected_head {
            return Err(non_retryable(format!(
                "HEAD changed during {stage}: {}",
                head.trim()
            )));
        }
        let p_path = routing::existing_path(&wt_canon, policy_rel_path, false)
            .map_err(|e| non_retryable(e.to_string()))?
            .ok_or_else(|| non_retryable(format!("policy {policy_rel_path} disappeared")))?;
        let p_bytes = fs::read(&p_path).map_err(|e| non_retryable(e.to_string()))?;
        if p_bytes != policy_bytes {
            return Err(non_retryable(format!("policy {policy_rel_path} changed during {stage}")));
        }
        verify_staged_matches_worktree_and_scope(git_exe, &wt_canon, scope_files)
            .map_err(non_retryable)?;
        let tree_now = git::write_tree(git_exe, &wt_canon).map_err(non_retryable)?;
        if tree_now != snapshot_tree {
            return Err(non_retryable(format!(
                "staged tree OID changed during {stage}: expected {snapshot_tree}, got {tree_now}"
            )));
        }
        let diff_now = git::diff_staged(&wt_canon)
            .map_err(|e| non_retryable(e.to_string()))?;
        let diff_sha_now = git::canonical_diff_sha256(&diff_now);
        if diff_sha_now != snapshot_diff_sha {
            return Err(non_retryable(format!(
                "staged diff digest changed during {stage}"
            )));
        }
        Ok(())
    };

    let mut stage_log = String::new();

    // 1. eval
    stage_log.push_str("stage:eval\n");
    let eval_report = eval::evaluate_artifacts(&wt_canon, None).map_err(|e| StagedVerifyFailure {
        stage: "eval",
        exit_code: Some(i32::from(EXIT_ERROR)),
        violations: Vec::new(),
        retryable: false,
        cleanup_pending: None,
        message: e,
    })?;
    assert_unchanged("eval")?;
    if eval_report.status != GateStatus::Pass {
        let _ = fs::write(log_dir.join("verification.log"), &stage_log);
        return Err(StagedVerifyFailure {
            stage: "eval",
            exit_code: Some(i32::from(EXIT_BLOCK)),
            violations: eval_report.violations,
            retryable: true,
            cleanup_pending: None,
            message: "eval failed".to_string(),
        });
    }

    // 2. check --staged (remove stale receipt first)
    stage_log.push_str("stage:check\n");
    let check_report = match runner::execute_staged_checks_supervised(
        &wt_canon,
        git_exe,
        policy,
        resolved_checks,
        check_env,
        log_dir,
        check_timeout,
        cancelled,
    ) {
        Ok(r) => r,
        Err(SupervisedCheckError::SetupOrIo(msg)) => {
            let _ = fs::write(log_dir.join("verification.log"), &stage_log);
            return Err(StagedVerifyFailure {
                stage: "check",
                exit_code: None,
                violations: Vec::new(),
                retryable: false,
                cleanup_pending: None,
                message: msg,
            });
        }
        Err(SupervisedCheckError::Cleanup { source, pending }) => {
            let _ = fs::write(log_dir.join("verification.log"), &stage_log);
            return Err(StagedVerifyFailure {
                stage: "check",
                exit_code: None,
                violations: Vec::new(),
                retryable: false,
                cleanup_pending: Some(pending),
                message: source,
            });
        }
    };
    assert_unchanged("check")?;

    if !check_report.passed {
        let _ = fs::write(log_dir.join("verification.log"), &stage_log);
        let mut violations = check_report.violations;
        let mut exit_code = Some(i32::from(EXIT_BLOCK));
        let mut message = "supervised check failed".to_string();
        if let Some(fail) = check_report.failed_check {
            exit_code = fail.exit_code;
            message = format!("check '{}' failed: {}", fail.name, fail.tail);
            violations.push(Violation {
                rule_id: "CHECK_COMMAND_FAILED".to_string(),
                file: fail.name,
                line: None,
                reason: truncate_chars(&fail.tail, 1000),
                fix_hint: "Fix the failing check command and ensure all tests pass.".to_string(),
            });
        }
        return Err(StagedVerifyFailure {
            stage: "check",
            exit_code,
            violations,
            retryable: true,
            cleanup_pending: None,
            message,
        });
    }

    let expected_checks: Vec<String> = policy.checks.iter().map(|c| c.name.clone()).collect();
    let receipt_path = gate::receipt_path(&wt_canon);
    let receipt_bytes = fs::read_to_string(&receipt_path).map_err(|e| StagedVerifyFailure {
        stage: "check",
        exit_code: None,
        violations: Vec::new(),
        retryable: false,
        cleanup_pending: None,
        message: format!("failed to read minted receipt: {e}"),
    })?;
    let parsed_receipt: VerifiedReceipt =
        serde_json::from_str(&receipt_bytes).map_err(|e| StagedVerifyFailure {
            stage: "check",
            exit_code: None,
            violations: Vec::new(),
            retryable: false,
            cleanup_pending: None,
            message: format!("malformed minted receipt: {e}"),
        })?;
    if parsed_receipt.head != expected_head
        || parsed_receipt.scope != "staged"
        || parsed_receipt.tree_fingerprint != snapshot_diff_sha
        || parsed_receipt.checks_passed != expected_checks
    {
        return Err(StagedVerifyFailure {
            stage: "check",
            exit_code: None,
            violations: Vec::new(),
            retryable: false,
            cleanup_pending: None,
            message: "minted receipt does not match expected head/diff/checks".to_string(),
        });
    }
    let receipt_sha256 = sha256_hex(receipt_bytes.as_bytes());

    // 3. gate --staged
    stage_log.push_str("stage:gate\n");
    let gate_report =
        gate::evaluate_gate(&wt_canon, policy, true, false).map_err(|e| StagedVerifyFailure {
            stage: "gate",
            exit_code: Some(i32::from(EXIT_ERROR)),
            violations: Vec::new(),
            retryable: false,
            cleanup_pending: None,
            message: e,
        })?;
    assert_unchanged("gate")?;
    let _ = fs::write(log_dir.join("verification.log"), &stage_log);

    if gate_report.status != GateStatus::Pass {
        return Err(StagedVerifyFailure {
            stage: "gate",
            exit_code: Some(i32::from(EXIT_BLOCK)),
            violations: gate_report.violations,
            retryable: true,
            cleanup_pending: None,
            message: "gate --staged blocked candidate".to_string(),
        });
    }

    Ok(VerifiedStagedOutcome {
        tree_oid: snapshot_tree,
        staged_diff_sha256: snapshot_diff_sha,
        receipt_bytes,
        receipt_sha256,
    })
}

fn finalize_ready_commit(
    ctx: &DispatchContext<'_>,
    record: &mut TaskBindingRecord,
    wt_canon: &Path,
    worker_ref: &str,
    verified: &VerifiedStagedOutcome,
) -> Result<(), String> {
    let msg = format!("bitelock({}): {}", ctx.run_id, record.task_id);
    let mut commit_cmd = std::process::Command::new(ctx.git_exe);
    commit_cmd
        .args(["--no-replace-objects", "-c", "protocol.allow=never", "-C"])
        .arg(wt_canon)
        .args(["commit", "-m", &msg])
        .stdin(std::process::Stdio::null());
    for (k, v) in sanitized_child_env(&[]) {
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
    let commit_out = commit_cmd
        .output()
        .map_err(|e| format!("failed to run git commit: {e}"))?;
    if !commit_out.status.success() {
        return Err(format!(
            "supervisor git commit failed: {}",
            String::from_utf8_lossy(&commit_out.stderr).trim()
        ));
    }

    // Remove untracked receipt if the repo does not ignore it so zero residue remains.
    let status_after = git::run_git_sanitized(
        ctx.git_exe,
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
        return Err("git status after commit failed".to_string());
    }
    for entry in parse_status_z(&status_after.stdout)? {
        if entry.x == b'?' && entry.y == b'?' && entry.path == gate::RECEIPT_REL_PATH {
            let _ = runner::remove_stale_receipt(wt_canon);
        } else {
            return Err(format!(
                "unexpected post-commit residue in worktree: {:?}",
                entry.path
            ));
        }
    }

    let candidate_oid = git::run_git_sanitized_checked(
        ctx.git_exe,
        wt_canon,
        &["rev-parse", "--verify", "HEAD^{commit}"],
    )
    .map_err(|e| e.to_string())?
    .trim()
    .to_string();
    let parents_raw = git::run_git_sanitized_checked(
        ctx.git_exe,
        wt_canon,
        &["rev-list", "--parents", "-n", "1", &candidate_oid],
    )
    .map_err(|e| e.to_string())?;
    let parent_tokens: Vec<&str> = parents_raw.split_whitespace().collect();
    if parent_tokens.len() != 2 || parent_tokens[1] != ctx.base_oid {
        return Err(format!(
            "commit {candidate_oid} parents {:?} do not match pinned base {}",
            parent_tokens, ctx.base_oid
        ));
    }
    let commit_tree = git::run_git_sanitized_checked(
        ctx.git_exe,
        wt_canon,
        &["rev-parse", "--verify", &format!("{candidate_oid}^{{tree}}")],
    )
    .map_err(|e| e.to_string())?;
    if commit_tree.trim() != verified.tree_oid {
        return Err(format!(
            "commit tree {} != verified tree {}",
            commit_tree.trim(),
            verified.tree_oid
        ));
    }
    let ref_oid = git::run_git_sanitized_checked(
        ctx.git_exe,
        wt_canon,
        &["show-ref", "--verify", "--hash", worker_ref],
    )
    .map_err(|e| e.to_string())?;
    if ref_oid.trim() != candidate_oid {
        return Err(format!(
            "worker ref {worker_ref} points to {}, expected {candidate_oid}",
            ref_oid.trim()
        ));
    }

    record.state = RunState::ReadyToMerge;
    record.candidate_oid = Some(candidate_oid);
    record.tree_oid = Some(verified.tree_oid.clone());
    record.staged_diff_sha256 = Some(verified.staged_diff_sha256.clone());
    record.receipt_sha256 = Some(verified.receipt_sha256.clone());
    record.receipt_bytes = Some(verified.receipt_bytes.clone());
    record.error = None;
    save_binding_atomic(ctx.common_dir, record)?;
    Ok(())
}

fn write_feedback_json(
    common_dir: &Path,
    run_id: &str,
    task_id: &str,
    attempt: u32,
    stage: &str,
    exit_code: Option<i32>,
    violations: Vec<Violation>,
) -> Result<PathBuf, String> {
    let fb_dir = ensure_link_safe_subdir(common_dir, &format!("bitelock/runs/{run_id}/feedback"))?;
    let target = fb_dir.join(format!("{task_id}-attempt-{attempt}.json"));
    let mut payload = FeedbackPayload {
        task_id: task_id.to_string(),
        attempt,
        stage: stage.to_string(),
        exit_code,
        truncated: false,
        violations,
    };
    let mut encoded = serde_json::to_vec(&payload)
        .map_err(|e| format!("failed to serialize feedback: {e}"))?;
    if encoded.len() > MAX_FEEDBACK_BYTES {
        payload.truncated = true;
        for v in &mut payload.violations {
            v.reason = truncate_chars(&v.reason, 512);
            v.fix_hint = truncate_chars(&v.fix_hint, 256);
        }
        encoded = serde_json::to_vec(&payload)
            .map_err(|e| format!("failed to serialize feedback: {e}"))?;
        while encoded.len() > MAX_FEEDBACK_BYTES && payload.violations.len() > 1 {
            payload.violations.pop();
            encoded = serde_json::to_vec(&payload)
                .map_err(|e| format!("failed to serialize feedback: {e}"))?;
        }
        while encoded.len() > MAX_FEEDBACK_BYTES {
            if let Some(first) = payload.violations.first_mut() {
                if first.reason.len() > 64 {
                    first.reason = truncate_chars(&first.reason, first.reason.chars().count() / 2);
                    first.fix_hint.clear();
                    encoded = serde_json::to_vec(&payload)
                        .map_err(|e| format!("failed to serialize feedback: {e}"))?;
                    continue;
                }
            }
            payload.violations.clear();
            encoded = serde_json::to_vec(&payload)
                .map_err(|e| format!("failed to serialize feedback: {e}"))?;
            break;
        }
    }
    write_file_atomic(&target, &encoded)?;
    Ok(target)
}

fn fail_slot_no_worktree(
    ctx: &DispatchContext<'_>,
    record: &mut TaskBindingRecord,
    err: String,
    exit_code: u8,
) -> TaskDispatchOutcome {
    record.state = RunState::Blocked;
    record.error = Some(err.clone());
    let _ = save_binding_atomic(ctx.common_dir, record);
    TaskDispatchOutcome {
        task_id: record.task_id.clone(),
        status_label: "BLOCKED",
        detail: err,
        exit_code,
    }
}

fn fail_and_cleanup_slot(
    ctx: &DispatchContext<'_>,
    record: &mut TaskBindingRecord,
    wt_path: &Path,
    branch_short: &str,
    err: String,
    cleanup_confirmed: bool,
    exit_code: u8,
) -> TaskDispatchOutcome {
    let mut detail = err;
    if cleanup_confirmed {
        let _g = ctx.git_meta_lock.lock().expect("git meta lock");
        let wt_str = wt_path.to_string_lossy().into_owned();
        if let Err(rm_err) = git::run_git_sanitized_checked(
            ctx.git_exe,
            ctx.repo,
            &["worktree", "remove", "--force", &wt_str],
        ) {
            detail = format!("{detail}; worktree cleanup failed: {rm_err}");
        } else if let Err(br_err) = git::run_git_sanitized_checked(
            ctx.git_exe,
            ctx.repo,
            &["branch", "-D", branch_short],
        ) {
            detail = format!("{detail}; branch cleanup failed: {br_err}");
        }
    } else {
        detail = format!("{detail}; preserved worktree/branch due to unconfirmed teardown");
    }

    record.state = RunState::Blocked;
    record.error = Some(detail.clone());
    let _ = save_binding_atomic(ctx.common_dir, record);
    TaskDispatchOutcome {
        task_id: record.task_id.clone(),
        status_label: "BLOCKED",
        detail,
        exit_code,
    }
}

/// Formats `OutputFormat` for reuse if needed in future CLI additions.
#[allow(dead_code)]
fn _unused_output_format_marker(_: OutputFormat) {}
