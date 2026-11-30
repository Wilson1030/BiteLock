use crate::cli::PromoteArgs;
use crate::git;
use crate::policy::{normalize_posix_path, CustomDiffRule, RiskPolicy};
use crate::{EXIT_ERROR, EXIT_PASS};
use globset::Glob;
use regex::Regex;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// CLI entrypoint for `bitelock promote`.
pub fn run_promote(args: &PromoteArgs) -> u8 {
    let cwd = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("bitelock promote error: failed to determine current directory: {err}");
            return EXIT_ERROR;
        }
    };
    let root = git::repo_root(&cwd).unwrap_or(cwd);

    match promote_rule(&root, args) {
        Ok(policy_path) => {
            println!(
                "Promoted rule '{}' into {}",
                args.id.trim(),
                policy_path.display()
            );
            EXIT_PASS
        }
        Err(err) => {
            eprintln!("bitelock promote error: {err}");
            EXIT_ERROR
        }
    }
}

/// Validates and appends a `CustomDiffRule` into `RISK_POLICY.json` atomically.
pub fn promote_rule(repo_root: &Path, args: &PromoteArgs) -> Result<PathBuf, String> {
    let id = require_non_empty("id", &args.id)?;
    let reason = require_non_empty("reason", &args.reason)?;
    let fix_hint = require_non_empty("fix_hint", &args.fix_hint)?;
    let glob_raw = require_non_empty("glob", &args.glob)?;
    let regex_raw = require_non_empty("regex", &args.regex)?;

    let normalized_glob = normalize_posix_path(glob_raw);
    Glob::new(&normalized_glob)
        .map_err(|err| format!("invalid glob pattern '{normalized_glob}': {err}"))?;

    Regex::new(regex_raw)
        .map_err(|err| format!("invalid regex '{regex_raw}': {err}"))?;

    let policy_path = locate_policy_file(repo_root).ok_or_else(|| {
        format!(
            "no RISK_POLICY.json found under {} (.project/ or repo root)",
            repo_root.display()
        )
    })?;

    let mut policy = RiskPolicy::from_file(&policy_path).map_err(|err| err.to_string())?;

    if policy.custom_diff_rules.iter().any(|rule| rule.id == id) {
        return Err(format!(
            "duplicate rule id '{id}' already exists in {}",
            policy_path.display()
        ));
    }

    policy.custom_diff_rules.push(CustomDiffRule {
        id: id.to_string(),
        path_globs: vec![normalized_glob],
        forbid_regex: regex_raw.to_string(),
        reason: reason.to_string(),
        fix_hint: fix_hint.to_string(),
    });

    policy.validate().map_err(|err| err.to_string())?;

    let mut json = serde_json::to_string_pretty(&policy)
        .map_err(|err| format!("failed to serialize updated policy: {err}"))?;
    json.push('\n');

    write_atomic(&policy_path, json.as_bytes())?;

    Ok(policy_path)
}

fn require_non_empty<'a>(field: &str, value: &'a str) -> Result<&'a str, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("--{field} must not be empty"));
    }
    Ok(trimmed)
}

fn locate_policy_file(repo_root: &Path) -> Option<PathBuf> {
    let candidates = [
        repo_root.join(".project").join("RISK_POLICY.json"),
        repo_root.join("RISK_POLICY.json"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn write_atomic(target: &Path, contents: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("invalid policy path '{}'", target.display()))?;

    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    let mut attempt = 0u32;
    let (tmp_path, mut file) = loop {
        let candidate = parent.join(format!(".RISK_POLICY.json.tmp.{pid}.{nanos}.{attempt}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => break (candidate, f),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 16 => {
                attempt += 1;
            }
            Err(err) => {
                return Err(format!(
                    "failed to create temp file in {}: {err}",
                    parent.display()
                ));
            }
        }
    };

    if let Err(err) = file
        .write_all(contents)
        .and_then(|_| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to write temp policy file {}: {err}",
            tmp_path.display()
        ));
    }
    drop(file);

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to replace {}: {err}",
            target.display()
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn seed_policy(dir: &Path, use_project_dir: bool, content: &str) -> PathBuf {
        let policy_path = if use_project_dir {
            let pdir = dir.join(".project");
            fs::create_dir_all(&pdir).unwrap();
            pdir.join("RISK_POLICY.json")
        } else {
            dir.join("RISK_POLICY.json")
        };
        fs::write(&policy_path, content).unwrap();
        policy_path
    }

    fn sample_args(id: &str, glob: &str, regex: &str) -> PromoteArgs {
        PromoteArgs {
            id: id.to_string(),
            glob: glob.to_string(),
            regex: regex.to_string(),
            reason: "Avoid debug macros in production code".to_string(),
            fix_hint: "Remove dbg!() before committing".to_string(),
        }
    }

    #[test]
    fn promote_valid_rule_persists_and_parses_back() {
        let dir = TempDir::new().unwrap();
        let initial = r#"{
  "protected_paths": [".github/**"],
  "test_paths": ["tests/**"],
  "max_changed_files_without_spec": 5,
  "checks": [],
  "custom_diff_rules": []
}
"#;
        let expected_path = seed_policy(dir.path(), true, initial);
        let args = sample_args("no-dbg", r"src\**\*.rs", r"dbg!\(");

        let updated_path = promote_rule(dir.path(), &args).unwrap();
        assert_eq!(updated_path, expected_path);

        let reloaded = RiskPolicy::from_file(&updated_path).unwrap();
        assert_eq!(reloaded.custom_diff_rules.len(), 1);
        let rule = &reloaded.custom_diff_rules[0];
        assert_eq!(rule.id, "no-dbg");
        assert_eq!(rule.path_globs, vec!["src/**/*.rs"]);
        assert_eq!(rule.forbid_regex, r"dbg!\(");
    }

    #[test]
    fn promote_falls_back_to_root_policy() {
        let dir = TempDir::new().unwrap();
        let expected_path = seed_policy(dir.path(), false, "{}");
        let args = sample_args("no-unwrap", "src/**/*.rs", r"\.unwrap\(");

        let updated_path = promote_rule(dir.path(), &args).unwrap();
        assert_eq!(updated_path, expected_path);

        let reloaded = RiskPolicy::from_file(&updated_path).unwrap();
        assert_eq!(reloaded.custom_diff_rules.len(), 1);
        assert_eq!(reloaded.custom_diff_rules[0].id, "no-unwrap");
    }

    #[test]
    fn promote_rejects_invalid_regex_without_corrupting_policy() {
        let dir = TempDir::new().unwrap();
        let initial = "{\n  \"custom_diff_rules\": []\n}\n";
        let policy_path = seed_policy(dir.path(), true, initial);
        let args = sample_args("bad-re", "src/**/*.rs", "[unclosed");

        let err = promote_rule(dir.path(), &args).unwrap_err();
        assert!(err.contains("invalid regex"));
        assert_eq!(fs::read_to_string(&policy_path).unwrap(), initial);
    }

    #[test]
    fn promote_rejects_invalid_glob_without_corrupting_policy() {
        let dir = TempDir::new().unwrap();
        let initial = "{\n  \"custom_diff_rules\": []\n}\n";
        let policy_path = seed_policy(dir.path(), true, initial);
        let args = sample_args("bad-glob", "src/**/{unclosed", r"dbg!\(");

        let err = promote_rule(dir.path(), &args).unwrap_err();
        assert!(err.contains("invalid glob"));
        assert_eq!(fs::read_to_string(&policy_path).unwrap(), initial);
    }

    #[test]
    fn promote_rejects_duplicate_id_without_corrupting_policy() {
        let dir = TempDir::new().unwrap();
        let initial = r#"{
  "custom_diff_rules": [
    {
      "id": "no-dbg",
      "path_globs": ["src/**/*.rs"],
      "forbid_regex": "dbg!\\(",
      "reason": "existing",
      "fix_hint": "existing"
    }
  ]
}
"#;
        let policy_path = seed_policy(dir.path(), true, initial);
        let args = sample_args("no-dbg", "src/**/*.rs", r"println!\(");

        let err = promote_rule(dir.path(), &args).unwrap_err();
        assert!(err.contains("duplicate rule id 'no-dbg'"));
        assert_eq!(fs::read_to_string(&policy_path).unwrap(), initial);
    }

    #[test]
    fn promote_rejects_empty_fields() {
        let dir = TempDir::new().unwrap();
        seed_policy(dir.path(), true, "{}");
        let args = sample_args("   ", "src/**/*.rs", r"dbg!\(");

        let err = promote_rule(dir.path(), &args).unwrap_err();
        assert!(err.contains("--id must not be empty"));
    }
}
