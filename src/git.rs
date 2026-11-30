use crate::policy::normalize_posix_path;
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Errors produced when invoking the `git` CLI.
#[derive(Debug)]
#[allow(dead_code)] // Variants used across Stage 2 consumers
pub enum GitError {
    Io(std::io::Error),
    NotAGitRepo(PathBuf),
    CommandFailed { args: Vec<String>, stderr: String },
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "failed to invoke git: {err}"),
            Self::NotAGitRepo(path) => {
                write!(f, "directory is not a git repository: {}", path.display())
            }
            Self::CommandFailed { args, stderr } => {
                write!(f, "git {} failed: {}", args.join(" "), stderr.trim())
            }
        }
    }
}

impl std::error::Error for GitError {}

impl From<std::io::Error> for GitError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

fn run_git(dir: &Path, args: &[&str]) -> Result<Output, GitError> {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(GitError::from)
}

fn run_git_checked(dir: &Path, args: &[&str]) -> Result<String, GitError> {
    let output = run_git(dir, args)?;
    if !output.status.success() {
        return Err(GitError::CommandFailed {
            args: args.iter().map(|s| (*s).to_string()).collect(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Returns `true` if `dir` is inside a Git working tree.
pub fn is_git_repo(dir: &Path) -> bool {
    match run_git(dir, &["rev-parse", "--is-inside-work-tree"]) {
        Ok(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout).trim() == "true"
        }
        _ => false,
    }
}

/// Returns the canonical top-level directory of the Git repository containing `dir`.
#[allow(dead_code)] // Stage 2 (T02/T03/T04) repository root discovery
pub fn repo_root(dir: &Path) -> Result<PathBuf, GitError> {
    let out = run_git(dir, &["rev-parse", "--show-toplevel"])?;
    if !out.status.success() {
        return Err(GitError::NotAGitRepo(dir.to_path_buf()));
    }
    let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(PathBuf::from(root))
}

/// Returns the current `HEAD` SHA, or `"UNBORN"` if the repository has no commits yet.
#[allow(dead_code)] // Stage 2 (T02) verification receipt binding
pub fn head_sha(repo: &Path) -> Result<String, GitError> {
    if !is_git_repo(repo) {
        return Err(GitError::NotAGitRepo(repo.to_path_buf()));
    }
    let out = run_git(repo, &["rev-parse", "--verify", "HEAD"])?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_string());
    }
    // Check if HEAD is a valid unborn branch ref (empty repo with no commits yet).
    let sym = run_git(repo, &["symbolic-ref", "-q", "HEAD"])?;
    if sym.status.success() {
        return Ok("UNBORN".to_string());
    }
    Err(GitError::CommandFailed {
        args: vec!["rev-parse".into(), "--verify".into(), "HEAD".into()],
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Returns the staged unified diff (`--unified=0 --no-color`).
#[allow(dead_code)] // Stage 2 (T02) diff inspection
pub fn diff_staged(repo: &Path) -> Result<String, GitError> {
    run_git_checked(repo, &["diff", "--cached", "--unified=0", "--no-color"])
}

/// Returns the unstaged working-tree unified diff (`--unified=0 --no-color`).
#[allow(dead_code)] // Stage 2 (T02) diff inspection
pub fn diff_working(repo: &Path) -> Result<String, GitError> {
    run_git_checked(repo, &["diff", "--unified=0", "--no-color"])
}

fn parse_nul_paths(raw: &[u8]) -> Vec<String> {
    raw.split(|&b| b == 0)
        .filter(|slice| !slice.is_empty())
        .map(|slice| {
            let lossy = String::from_utf8_lossy(slice);
            normalize_posix_path(&lossy)
        })
        .collect()
}

/// Returns normalized POSIX paths of files with staged changes.
pub fn changed_files_staged(repo: &Path) -> Result<Vec<String>, GitError> {
    let out = run_git(
        repo,
        &["-c", "core.quotePath=false", "diff", "--cached", "--name-only", "-z"],
    )?;
    if !out.status.success() {
        return Err(GitError::CommandFailed {
            args: vec!["diff".into(), "--cached".into(), "--name-only".into()],
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(parse_nul_paths(&out.stdout))
}

/// Returns normalized POSIX paths of tracked files with unstaged working-tree changes.
#[allow(dead_code)] // Stage 2 (T02) working-tree diff check
pub fn changed_files_working(repo: &Path) -> Result<Vec<String>, GitError> {
    let out = run_git(
        repo,
        &["-c", "core.quotePath=false", "diff", "--name-only", "-z"],
    )?;
    if !out.status.success() {
        return Err(GitError::CommandFailed {
            args: vec!["diff".into(), "--name-only".into()],
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(parse_nul_paths(&out.stdout))
}

/// Returns `true` if there is at least one staged change in the index.
#[allow(dead_code)] // Stage 2 (T02) gate/check helper
pub fn has_staged_changes(repo: &Path) -> Result<bool, GitError> {
    Ok(!changed_files_staged(repo)?.is_empty())
}

/// Computes a deterministic SHA-256 hex digest of `diff_text` after normalizing `\r\n` to `\n`.
#[allow(dead_code)] // Stage 2 (T02) receipt hashing
pub fn canonical_diff_sha256(diff_text: &str) -> String {
    let canonical = diff_text.replace("\r\n", "\n");
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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

    #[test]
    fn git_wrapper_lifecycle_in_tempdir() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path();

        assert!(!is_git_repo(dir));

        git(dir, &["init"]);
        git(dir, &["config", "user.name", "bitelock-test"]);
        git(dir, &["config", "user.email", "test@bitelock.local"]);

        assert!(is_git_repo(dir));
        assert!(repo_root(dir).is_ok());
        assert_eq!(head_sha(dir).unwrap(), "UNBORN");
        assert!(!has_staged_changes(dir).unwrap());

        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/hello.rs"), "pub fn hi() {}\n").unwrap();
        git(dir, &["add", "src/hello.rs"]);

        assert!(has_staged_changes(dir).unwrap());
        assert_eq!(
            changed_files_staged(dir).unwrap(),
            vec!["src/hello.rs".to_string()]
        );
        let staged_diff = diff_staged(dir).unwrap();
        assert!(staged_diff.contains("pub fn hi() {}"));

        git(dir, &["commit", "-m", "initial"]);
        let sha = head_sha(dir).unwrap();
        assert_eq!(sha.len(), 40);
        assert!(!has_staged_changes(dir).unwrap());

        fs::write(dir.join("src/hello.rs"), "pub fn hi() { let _ = 1; }\n").unwrap();
        assert_eq!(
            changed_files_working(dir).unwrap(),
            vec!["src/hello.rs".to_string()]
        );
        let working_diff = diff_working(dir).unwrap();
        assert!(working_diff.contains("let _ = 1;"));
    }

    #[test]
    fn canonical_diff_sha256_is_crlf_lf_deterministic() {
        let lf = "diff --git a/a.rs b/a.rs\n+fn main() {}\n";
        let crlf = "diff --git a/a.rs b/a.rs\r\n+fn main() {}\r\n";
        let h_lf = canonical_diff_sha256(lf);
        let h_crlf = canonical_diff_sha256(crlf);
        assert_eq!(h_lf, h_crlf);
        assert_eq!(h_lf.len(), 64);
    }
}
