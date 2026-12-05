use crate::cli::InitArgs;
use crate::git;
use crate::templates;
use crate::{EXIT_ERROR, EXIT_PASS};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const BEGIN_MARKER: &str = "<!-- BEGIN BITELOCK -->";
pub const END_MARKER: &str = "<!-- END BITELOCK -->";
pub const HOOK_BEGIN_MARKER: &str = "# BEGIN BITELOCK";
pub const HOOK_END_MARKER: &str = "# END BITELOCK";
pub const GITIGNORE_ENTRY: &str = ".project/.verified_receipt.json";
pub const MANAGED_HEADER_PREFIX: &str = "<!-- bitelock:managed sha256=";
pub const MANAGED_HEADER_SUFFIX: &str = " -->";

const THIN_POINTER_BLOCK: &str = "\
<!-- BEGIN BITELOCK -->
# bitelock Verification Protocol

Read and follow `.bitelock/PROTOCOL.md` before modifying code or committing.
Run `bitelock eval` to check spec hygiene, `bitelock check` for Proof-of-Bite, and `bitelock gate --staged` before `git commit`.
<!-- END BITELOCK -->";

const PRE_COMMIT_HOOK_BLOCK: &str = "\
# BEGIN BITELOCK
bitelock gate --staged || exit $?
# END BITELOCK";

/// Computes a lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// CLI entrypoint for `bitelock init`.
pub fn run_init(args: &InitArgs) -> u8 {
    let dir = match std::env::current_dir() {
        Ok(d) => d,
        Err(err) => {
            eprintln!("bitelock init: failed to determine current directory: {err}");
            return EXIT_ERROR;
        }
    };

    match init_repo(&dir, args) {
        Ok(actions) => {
            if args.dry_run {
                println!("bitelock init (dry-run): {} planned action(s)", actions.len());
                for action in actions {
                    println!("  [dry-run] {action}");
                }
            } else {
                println!("bitelock init: completed {} action(s)", actions.len());
                for action in actions {
                    println!("  {action}");
                }
            }
            EXIT_PASS
        }
        Err(err) => {
            eprintln!("bitelock init: {err}");
            EXIT_ERROR
        }
    }
}

fn paths_refer_to_same_dir(a: &Path, b: &Path) -> bool {
    let ca = fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    #[cfg(windows)]
    {
        ca == cb // CHANGED
            || ca
                .to_string_lossy()
                .eq_ignore_ascii_case(&cb.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        ca == cb // CHANGED
    }
}

fn check_safety_valves(dir: &Path, allow_non_git: bool) -> Result<bool, String> {
    if dir.parent().is_none() {
        return Err(format!(
            "refusing to initialize filesystem root: {}",
            dir.display()
        ));
    }
    if let Ok(canon) = fs::canonicalize(dir) {
        if canon.parent().is_none() {
            return Err(format!(
                "refusing to initialize filesystem root: {}",
                dir.display()
            ));
        }
    }

    for var in ["HOME", "USERPROFILE"] {
        if let Some(val) = std::env::var_os(var) {
            if !val.is_empty() && paths_refer_to_same_dir(dir, Path::new(&val)) {
                return Err(format!(
                    "refusing to initialize user home directory ({var}): {}",
                    dir.display()
                ));
            }
        }
    }

    let in_git = git::is_git_repo(dir);
    if !in_git && !allow_non_git {
        return Err(format!(
            "target directory is not a Git repository: {} (pass --allow-non-git to override)",
            dir.display()
        ));
    }

    Ok(in_git)
}

fn parse_agent_targets(agents_arg: &str) -> Result<Vec<&'static str>, String> {
    let mut targets: Vec<&'static str> = Vec::new();
    let mut seen: HashSet<&'static str> = HashSet::new();

    let mut push_target = |path: &'static str| {
        if seen.insert(path) {
            targets.push(path);
        }
    };

    let tokens: Vec<&str> = agents_arg
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    if tokens.is_empty() {
        return Err("no agent adapters specified (expected grok, claude, codex, pi, antigravity, cursor, or all)".to_string());
    }

    for token in tokens {
        match token.to_ascii_lowercase().as_str() {
            "all" => {
                push_target("AGENTS.md");
                push_target("CLAUDE.md");
                push_target(".agent/rules/bitelock.md");
                push_target(".cursor/rules/bitelock.mdc");
            }
            "grok" | "codex" | "pi" => push_target("AGENTS.md"),
            "claude" => push_target("CLAUDE.md"),
            "antigravity" => push_target(".agent/rules/bitelock.md"),
            "cursor" => push_target(".cursor/rules/bitelock.mdc"),
            other => {
                return Err(format!(
                    "unknown agent adapter '{other}' (expected grok, claude, codex, pi, antigravity, cursor, or all)"
                ));
            }
        }
    }

    Ok(targets)
}

fn write_file_ensuring_parent(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
    }
    fs::write(path, content).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

/// Inserts or updates a managed block delimited by `begin_marker` and `end_marker`.
/// Preserves all existing content outside the markers.
pub fn upsert_managed_block(
    existing: &str,
    block: &str,
    begin_marker: &str,
    end_marker: &str,
) -> String {
    if let Some(begin_idx) = existing.find(begin_marker) {
        if let Some(rel_end) = existing[begin_idx..].find(end_marker) {
            let end_idx = begin_idx + rel_end + end_marker.len();
            let before = &existing[..begin_idx];
            let after = &existing[end_idx..];
            let mut out = String::with_capacity(before.len() + block.len() + after.len() + 1);
            out.push_str(before);
            out.push_str(block);
            out.push_str(after);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            return out;
        }
    }

    if existing.trim().is_empty() {
        format!("{block}\n")
    } else if existing.ends_with('\n') {
        format!("{existing}\n{block}\n")
    } else {
        format!("{existing}\n\n{block}\n")
    }
}

/// Ensures `.gitignore` contains `.project/.verified_receipt.json` (idempotent).
/// Returns `Some(action_description)` if an update was needed/performed, or `None` if already present.
pub fn ensure_gitignore(dir: &Path, dry_run: bool) -> Result<Option<String>, String> {
    let gitignore_path = dir.join(".gitignore");
    let existing = if gitignore_path.is_file() {
        fs::read_to_string(&gitignore_path)
            .map_err(|e| format!("failed to read {}: {e}", gitignore_path.display()))?
    } else {
        String::new()
    };

    let already_present = existing.lines().any(|line| {
        let trimmed = line.trim();
        trimmed == GITIGNORE_ENTRY || trimmed == "/.project/.verified_receipt.json"
    });

    if already_present {
        return Ok(None);
    }

    if !dry_run {
        let mut updated = existing;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(GITIGNORE_ENTRY);
        updated.push('\n');
        fs::write(&gitignore_path, updated)
            .map_err(|e| format!("failed to write {}: {e}", gitignore_path.display()))?;
    }

    Ok(Some(format!("add {GITIGNORE_ENTRY} to .gitignore")))
}

/// Resolves the `.git/hooks/pre-commit` path for a Git repository or worktree.
pub fn pre_commit_hook_path(dir: &Path) -> PathBuf {
    if let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--git-path", "hooks/pre-commit"])
        .output()
    {
        if out.status.success() {
            let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !raw.is_empty() {
                let p = PathBuf::from(&raw);
                return if p.is_absolute() { p } else { dir.join(p) };
            }
        }
    }
    dir.join(".git").join("hooks").join("pre-commit")
}

/// Installs or updates `.git/hooks/pre-commit` with the bitelock `gate --staged` block.
pub fn install_pre_commit_hook(dir: &Path, dry_run: bool) -> Result<String, String> {
    let hook_path = pre_commit_hook_path(dir);
    let action = if hook_path.exists() {
        "update .git/hooks/pre-commit".to_string()
    } else {
        "install .git/hooks/pre-commit".to_string()
    };

    if !dry_run {
        let updated = if hook_path.is_file() {
            let existing = fs::read_to_string(&hook_path)
                .map_err(|e| format!("failed to read {}: {e}", hook_path.display()))?;
            upsert_managed_block(
                &existing,
                PRE_COMMIT_HOOK_BLOCK,
                HOOK_BEGIN_MARKER,
                HOOK_END_MARKER,
            )
        } else {
            format!("#!/bin/sh\n{PRE_COMMIT_HOOK_BLOCK}\n")
        };

        write_file_ensuring_parent(&hook_path, &updated)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&hook_path)
                .map_err(|e| format!("failed to stat {}: {e}", hook_path.display()))?
                .permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&hook_path, perms)
                .map_err(|e| format!("failed to chmod +x {}: {e}", hook_path.display()))?;
        }
    }

    Ok(action)
}

/// Attempts to create an OS symlink from `dst` to `src`, falling back to a hash-stamped managed
/// copy (`<!-- bitelock:managed sha256=<hex> -->\n...`) when symlink creation fails.
#[allow(dead_code)] // Exposed public adapter helper for cross-platform linking & tests
pub fn link_or_copy(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
    }

    if fs::symlink_metadata(dst).is_ok() {
        fs::remove_file(dst)
            .map_err(|e| format!("failed to remove existing {}: {e}", dst.display()))?;
    }

    #[cfg(unix)]
    let symlink_res = std::os::unix::fs::symlink(src, dst);
    #[cfg(windows)]
    let symlink_res = std::os::windows::fs::symlink_file(src, dst);

    if symlink_res.is_ok() {
        return Ok(());
    }

    write_managed_copy(src, dst)
}

/// Writes a managed copy of `src` to `dst` prefixed with `<!-- bitelock:managed sha256=<hex> -->\n`.
pub fn write_managed_copy(src: &Path, dst: &Path) -> Result<(), String> {
    let content = fs::read_to_string(src)
        .map_err(|e| format!("failed to read source {}: {e}", src.display()))?;
    let hex = sha256_hex(content.as_bytes());
    let managed = format!("{MANAGED_HEADER_PREFIX}{hex}{MANAGED_HEADER_SUFFIX}\n{content}");
    write_file_ensuring_parent(dst, &managed)
}

/// Initializes bitelock assets, `.project/` templates, `.gitignore`, agent adapter blocks,
/// and the repo-local pre-commit hook inside `dir`.
pub fn init_repo(dir: &Path, args: &InitArgs) -> Result<Vec<String>, String> {
    let in_git = check_safety_valves(dir, args.allow_non_git)?;
    let agent_targets = parse_agent_targets(&args.agents)?;
    let mut actions = Vec::new();

    // 1. Embedded .bitelock/ assets and operator-owned runner configuration. // CHANGED
    let protocol_path = dir.join(".bitelock").join("PROTOCOL.md");
    actions.push("write .bitelock/PROTOCOL.md".to_string());
    if !args.dry_run {
        write_file_ensuring_parent(&protocol_path, templates::PROTOCOL_MD)?;
    }

    let runners_path = dir.join(".bitelock").join("runners.json");
    // CHANGED: Seed the operator-owned file only when absent.
    match fs::symlink_metadata(&runners_path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            actions.push("write .bitelock/runners.json".to_string());
            if !args.dry_run {
                use std::io::{ErrorKind, Write};
                match fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&runners_path)
                {
                    Ok(mut file) => {
                        file.write_all(templates::RUNNERS_JSON.as_bytes())
                            .map_err(|error| {
                                format!("failed to write {}: {error}", runners_path.display())
                            })?
                    }
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                    Err(error) => {
                        return Err(format!(
                            "failed to create {}: {error}",
                            runners_path.display()
                        ))
                    }
                }
            }
        }
        Err(error) => {
            return Err(format!(
                "failed to inspect {}: {error}",
                runners_path.display()
            ))
        }
    }

    for (name, body) in templates::SKILLS {
        let skill_path = dir.join(".bitelock").join("skills").join(name);
        actions.push(format!("write .bitelock/skills/{name}"));
        if !args.dry_run {
            write_file_ensuring_parent(&skill_path, body)?;
        }
    }

    // 2. .project/ templates & RISK_POLICY.json (only if missing)
    for (name, body) in templates::PROJECT_TEMPLATES {
        let dest = dir.join(".project").join(name);
        if !dest.exists() {
            actions.push(format!("create .project/{name}"));
            if !args.dry_run {
                write_file_ensuring_parent(&dest, body)?;
            }
        }
    }

    let policy_dest = dir.join(".project").join("RISK_POLICY.json");
    if !policy_dest.exists() {
        actions.push("create .project/RISK_POLICY.json".to_string());
        if !args.dry_run {
            write_file_ensuring_parent(&policy_dest, templates::RISK_POLICY_JSON)?;
        }
    }

    // 3. .gitignore entry
    if let Some(action) = ensure_gitignore(dir, args.dry_run)? {
        actions.push(action);
    }

    // 4. Thin multi-agent managed blocks
    for rel_target in agent_targets {
        let target_path = dir.join(rel_target);
        let action_verb = if target_path.exists() {
            "update"
        } else {
            "create"
        };
        actions.push(format!("{action_verb} {rel_target}"));
        if !args.dry_run {
            let existing = if target_path.is_file() {
                fs::read_to_string(&target_path)
                    .map_err(|e| format!("failed to read {}: {e}", target_path.display()))?
            } else {
                String::new()
            };
            let updated =
                upsert_managed_block(&existing, THIN_POINTER_BLOCK, BEGIN_MARKER, END_MARKER);
            write_file_ensuring_parent(&target_path, &updated)?;
        }
    }

    // 5. Repo-local Git pre-commit hook
    if in_git {
        let hook_action = install_pre_commit_hook(dir, args.dry_run)?;
        actions.push(hook_action);
    }

    Ok(actions)
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn default_init_args() -> InitArgs {
        InitArgs {
            agents: "all".to_string(),
            dry_run: false,
            allow_non_git: false,
        }
    }

    #[test]
    fn non_git_rejected_without_flag_and_allowed_with_flag() {
        let tmp = tempfile::TempDir::new().unwrap();
        let err = init_repo(tmp.path(), &default_init_args()).unwrap_err();
        assert!(err.contains("not a Git repository"), "unexpected error: {err}");

        let mut args = default_init_args();
        args.allow_non_git = true;
        let actions = init_repo(tmp.path(), &args).unwrap();
        assert!(!actions.is_empty());
        assert!(tmp.path().join(".bitelock/PROTOCOL.md").is_file());
        assert!(tmp.path().join(".bitelock/runners.json").is_file());
        assert!(tmp.path().join(".bitelock/skills/proof-of-bite.md").is_file());
        assert!(tmp.path().join(".project/RISK_POLICY.json").is_file());
        assert!(tmp.path().join("AGENTS.md").is_file());
        assert!(tmp.path().join("CLAUDE.md").is_file());
        assert!(tmp.path().join(".agent/rules/bitelock.md").is_file());
        assert!(tmp.path().join(".cursor/rules/bitelock.mdc").is_file());
    }

    #[test]
    fn init_creates_runner_template_once_and_preserves_existing_bytes() {
        let tmp = tempfile::TempDir::new().unwrap();
        let args = InitArgs {
            allow_non_git: true,
            ..default_init_args()
        };
        let path = tmp.path().join(".bitelock/runners.json");
        assert!(!path.exists());
        init_repo(tmp.path(), &args).unwrap();
        assert_eq!(fs::read(&path).unwrap(), templates::RUNNERS_JSON.as_bytes());
        let existing = b"{\r\n  \"version\": \"0.2-draft\", \"runners\": []\r\n}\r\n";
        fs::write(&path, existing).unwrap();
        init_repo(tmp.path(), &args).unwrap();
        assert_eq!(fs::read(&path).unwrap(), existing);
    }

    #[test]
    fn dry_run_creates_zero_files() {
        let tmp = tempfile::TempDir::new().unwrap();
        git_init(tmp.path());

        let args = InitArgs {
            agents: "all".to_string(),
            dry_run: true,
            allow_non_git: false,
        };
        let actions = init_repo(tmp.path(), &args).unwrap();
        assert!(!actions.is_empty());
        assert!(!tmp.path().join(".bitelock").exists());
        assert!(!tmp.path().join(".project").exists());
        assert!(!tmp.path().join("AGENTS.md").exists());
        assert!(!tmp.path().join(".gitignore").exists());
        assert!(!tmp.path().join(".git/hooks/pre-commit").exists());
    }

    #[test]
    fn idempotent_managed_block_preserves_user_content_and_project_docs() {
        let tmp = tempfile::TempDir::new().unwrap();
        git_init(tmp.path());

        let agents_path = tmp.path().join("AGENTS.md");
        let existing_agents = "# User Header\n\nKeep me before.\n<!-- BEGIN BITELOCK -->\nSTALE CONTENT\n<!-- END BITELOCK -->\n\nKeep me after.\n";
        fs::write(&agents_path, existing_agents).unwrap();

        fs::create_dir_all(tmp.path().join(".project")).unwrap();
        fs::write(tmp.path().join(".project/SPEC.md"), "# Custom User Spec\n").unwrap();
        fs::write(
            tmp.path().join(".project/RISK_POLICY.json"),
            r#"{"max_changed_files_without_spec": 9}"#,
        )
        .unwrap();

        let args = InitArgs {
            agents: "codex,claude".to_string(),
            dry_run: false,
            allow_non_git: false,
        };
        init_repo(tmp.path(), &args).unwrap();
        // Run a second time to verify idempotency
        init_repo(tmp.path(), &args).unwrap();

        let updated_agents = fs::read_to_string(&agents_path).unwrap();
        assert!(updated_agents.contains("# User Header\n\nKeep me before."));
        assert!(updated_agents.contains("Keep me after."));
        assert!(!updated_agents.contains("STALE CONTENT"));
        assert_eq!(updated_agents.matches(BEGIN_MARKER).count(), 1);
        assert_eq!(updated_agents.matches(END_MARKER).count(), 1);

        // User-edited .project/ files must not be overwritten
        assert_eq!(
            fs::read_to_string(tmp.path().join(".project/SPEC.md")).unwrap(),
            "# Custom User Spec\n"
        );
        assert_eq!(
            fs::read_to_string(tmp.path().join(".project/RISK_POLICY.json")).unwrap(),
            r#"{"max_changed_files_without_spec": 9}"#
        );

        // .gitignore entry is not duplicated
        let gitignore = fs::read_to_string(tmp.path().join(".gitignore")).unwrap();
        assert_eq!(gitignore.matches(GITIGNORE_ENTRY).count(), 1);
    }

    #[test]
    fn existing_pre_commit_hook_preserves_user_commands() {
        let tmp = tempfile::TempDir::new().unwrap();
        git_init(tmp.path());

        let hook_path = pre_commit_hook_path(tmp.path());
        fs::create_dir_all(hook_path.parent().unwrap()).unwrap();
        fs::write(&hook_path, "#!/bin/sh\necho 'running custom lint'\n").unwrap();

        init_repo(tmp.path(), &default_init_args()).unwrap();
        // Re-run to verify idempotency
        init_repo(tmp.path(), &default_init_args()).unwrap();

        let hook_body = fs::read_to_string(&hook_path).unwrap();
        assert!(hook_body.contains("echo 'running custom lint'"));
        assert!(hook_body.contains("bitelock gate --staged"));
        assert_eq!(hook_body.matches(HOOK_BEGIN_MARKER).count(), 1);
        assert_eq!(hook_body.matches(HOOK_END_MARKER).count(), 1);
    }

    #[test]
    fn write_managed_copy_prepends_sha256_header() {
        let tmp = tempfile::TempDir::new().unwrap();
        let src = tmp.path().join("PROTOCOL.md");
        let dst = tmp.path().join("copy.md");
        fs::write(&src, "hello protocol\n").unwrap();

        write_managed_copy(&src, &dst).unwrap();
        let written = fs::read_to_string(&dst).unwrap();
        let expected_hex = sha256_hex(b"hello protocol\n");
        assert!(written.starts_with(&format!("{MANAGED_HEADER_PREFIX}{expected_hex}{MANAGED_HEADER_SUFFIX}\n")));
        assert!(written.ends_with("hello protocol\n"));
    }

    #[test]
    fn link_or_copy_creates_readable_destination() {
        let tmp = tempfile::TempDir::new().unwrap();
        let src = tmp.path().join("src.md");
        let dst = tmp.path().join("nested/dst.md");
        fs::write(&src, "protocol body\n").unwrap();

        link_or_copy(&src, &dst).unwrap();
        let content = fs::read_to_string(&dst).unwrap();
        assert!(content.contains("protocol body"));
    }

    #[test]
    fn parse_agent_targets_maps_grok_to_agents_md() {
        assert_eq!(parse_agent_targets("grok").unwrap(), vec!["AGENTS.md"]);
        assert_eq!(
            parse_agent_targets("GROK,codex").unwrap(),
            vec!["AGENTS.md"]
        );
        let err = parse_agent_targets("unknown").unwrap_err();
        assert!(
            err.contains("expected grok, claude, codex, pi, antigravity, cursor, or all"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn run_init_with_grok_writes_managed_block_to_agents_md() {
        struct DirGuard(PathBuf);
        impl Drop for DirGuard {
            fn drop(&mut self) {
                let _ = std::env::set_current_dir(&self.0);
            }
        }

        let tmp = tempfile::TempDir::new().unwrap();
        let orig_dir = std::env::current_dir().unwrap();
        let _guard = DirGuard(orig_dir);
        std::env::set_current_dir(tmp.path()).unwrap();

        let args = InitArgs {
            agents: "grok".to_string(),
            dry_run: false,
            allow_non_git: true,
        };
        let code = run_init(&args);
        assert_eq!(code, EXIT_PASS);

        let agents_md = fs::read_to_string(tmp.path().join("AGENTS.md")).unwrap();
        assert!(agents_md.contains(BEGIN_MARKER));
        assert!(agents_md.contains(END_MARKER));
        assert!(agents_md.contains(".bitelock/PROTOCOL.md"));
        assert!(!tmp.path().join("CLAUDE.md").exists());
    }
}
