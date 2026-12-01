use globset::{Glob, GlobSet, GlobSetBuilder};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Environment variable that allows a human operator to modify protected policy files.
pub const POLICY_EDIT_ENV_VAR: &str = "BITELOCK_ALLOW_POLICY_EDIT";

/// Single policy or diff violation reported by `bitelock gate` / `bitelock eval`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Violation {
    pub rule_id: String,
    pub file: String,
    pub line: Option<usize>,
    pub reason: String,
    pub fix_hint: String,
}

/// Overall gate evaluation outcome.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GateStatus {
    Pass,
    Fail,
}

/// Structured report emitted by `bitelock gate` (supports text & JSON output).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GateReport {
    pub status: GateStatus,
    pub violations: Vec<Violation>,
}

impl GateReport {
    #[allow(dead_code)] // Stage 2 (T02) gate builder
    pub fn from_violations(violations: Vec<Violation>) -> Self {
        let status = if violations.is_empty() {
            GateStatus::Pass
        } else {
            GateStatus::Fail
        };
        Self { status, violations }
    }
}

/// Verification command entry configured in `RISK_POLICY.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckCommand {
    pub name: String,
    pub cmd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
}

/// Regex-based diff rule targeting added lines in matching file globs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomDiffRule {
    pub id: String,
    pub path_globs: Vec<String>,
    pub forbid_regex: String,
    pub reason: String,
    pub fix_hint: String,
}

fn default_max_changed_files_without_spec() -> usize {
    5
}

/// Repository verification & protection policy loaded from `RISK_POLICY.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RiskPolicy {
    #[serde(default)]
    pub protected_paths: Vec<String>,
    #[serde(default)]
    pub test_paths: Vec<String>,
    #[serde(default = "default_max_changed_files_without_spec")]
    pub max_changed_files_without_spec: usize,
    #[serde(default)]
    pub checks: Vec<CheckCommand>,
    #[serde(default)]
    pub custom_diff_rules: Vec<CustomDiffRule>,
}

impl Default for RiskPolicy {
    fn default() -> Self {
        Self {
            protected_paths: Vec::new(),
            test_paths: Vec::new(),
            max_changed_files_without_spec: default_max_changed_files_without_spec(),
            checks: Vec::new(),
            custom_diff_rules: Vec::new(),
        }
    }
}

/// Errors encountered while locating, parsing, or validating `RiskPolicy`.
#[derive(Debug)]
#[allow(dead_code)] // Variants used across Stage 2 consumers
pub enum PolicyError {
    NotFound(PathBuf),
    Io(std::io::Error),
    Json(serde_json::Error),
    InvalidGlob { pattern: String, message: String },
    InvalidRegex { rule_id: String, pattern: String, message: String },
    InvalidRule { message: String },
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(root) => write!(
                f,
                "no RISK_POLICY.json found under {} (.bitelock/, .project/, or repo root)",
                root.display()
            ),
            Self::Io(err) => write!(f, "policy I/O error: {err}"),
            Self::Json(err) => write!(f, "invalid RISK_POLICY.json: {err}"),
            Self::InvalidGlob { pattern, message } => {
                write!(f, "invalid glob pattern '{pattern}': {message}")
            }
            Self::InvalidRegex {
                rule_id,
                pattern,
                message,
            } => write!(
                f,
                "invalid regex '{pattern}' in rule '{rule_id}': {message}"
            ),
            Self::InvalidRule { message } => write!(f, "invalid policy rule: {message}"),
        }
    }
}

impl std::error::Error for PolicyError {}

impl From<std::io::Error> for PolicyError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for PolicyError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

/// Normalizes a path to POSIX `/` separators, collapses `//`, and strips leading `./`.
pub fn normalize_posix_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let mut collapsed = String::with_capacity(replaced.len());
    let mut prev_slash = false;
    for ch in replaced.chars() {
        if ch == '/' {
            if !prev_slash {
                collapsed.push('/');
            }
            prev_slash = true;
        } else {
            collapsed.push(ch);
            prev_slash = false;
        }
    }
    let mut s = collapsed.as_str();
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    s.to_string()
}

/// Hardcoded immutable protection for bitelock policy & config paths.
///
/// Cannot be bypassed by editing `protected_paths` in JSON.
#[allow(dead_code)] // Stage 2 (T02) gate check contract
pub fn is_immutable_protected_path(path: &str) -> bool {
    let normalized = normalize_posix_path(path).to_ascii_lowercase();
    normalized == "risk_policy.json"
        || normalized == ".project/risk_policy.json"
        || normalized == ".bitelock"
        || normalized.starts_with(".bitelock/")
}

/// Returns `true` when `BITELOCK_ALLOW_POLICY_EDIT=1` is set in the environment.
#[allow(dead_code)] // Stage 2 (T02/T03) gate & promote contract
pub fn policy_edit_bypass_enabled() -> bool {
    std::env::var(POLICY_EDIT_ENV_VAR)
        .map(|val| val == "1")
        .unwrap_or(false)
}

/// Lists non-hidden files under `root` (skipping `.git` and `target`) as normalized POSIX paths
/// relative to `root`.
#[allow(dead_code)] // Stage 2 (T03/T04) directory traversal helper
pub fn list_files_posix(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let walker = WalkDir::new(root).into_iter().filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        let name = entry.file_name().to_string_lossy();
        name != ".git" && name != "target"
    });
    for entry in walker.flatten() {
        if entry.file_type().is_file() {
            if let Ok(rel) = entry.path().strip_prefix(root) {
                files.push(normalize_posix_path(&rel.to_string_lossy()));
            }
        }
    }
    files.sort();
    files
}

/// Compiles a list of POSIX glob patterns into a `GlobSet`.
pub fn compile_globset(patterns: &[String]) -> Result<GlobSet, PolicyError> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let normalized = normalize_posix_path(pattern);
        let glob = Glob::new(&normalized).map_err(|err| PolicyError::InvalidGlob {
            pattern: pattern.clone(),
            message: err.to_string(),
        })?;
        builder.add(glob);
    }
    builder.build().map_err(|err| PolicyError::InvalidGlob {
        pattern: patterns.join(", "),
        message: err.to_string(),
    })
}

impl RiskPolicy {
    /// Resolves the first existing policy file path under `repo_root`.
    #[allow(dead_code)] // Stage 2 (T02/T03/T04) policy resolution
    pub fn find_policy_path(repo_root: &Path) -> Option<PathBuf> {
        let candidates = [
            repo_root.join(".bitelock").join("RISK_POLICY.json"),
            repo_root.join(".project").join("RISK_POLICY.json"),
            repo_root.join("RISK_POLICY.json"),
        ];
        candidates.into_iter().find(|p| p.is_file())
    }

    /// Loads and validates `RISK_POLICY.json` from `repo_root`.
    #[allow(dead_code)] // Stage 2 (T02/T03/T04) policy loading
    pub fn load(repo_root: &Path) -> Result<Self, PolicyError> {
        let path = Self::find_policy_path(repo_root)
            .ok_or_else(|| PolicyError::NotFound(repo_root.to_path_buf()))?;
        Self::from_file(&path)
    }

    /// Loads and validates a `RiskPolicy` from an explicit file path.
    #[allow(dead_code)] // Stage 2 (T03/T04) policy loading
    pub fn from_file(path: &Path) -> Result<Self, PolicyError> {
        let raw = fs::read_to_string(path)?;
        Self::parse_and_validate(&raw)
    }

    /// Parses a JSON string into a `RiskPolicy` and validates all globs and regexes.
    pub fn parse_and_validate(json: &str) -> Result<Self, PolicyError> {
        let policy: Self = serde_json::from_str(json)?;
        policy.validate()?;
        Ok(policy)
    }

    /// Validates all glob patterns, regexes, and rule/command definitions in this policy.
    pub fn validate(&self) -> Result<(), PolicyError> {
        compile_globset(&self.protected_paths)?;
        compile_globset(&self.test_paths)?;

        for check in &self.checks {
            if check.name.trim().is_empty()
                || check.cmd.trim().is_empty()
                || check.cmd.contains('\0')
                || check
                    .args
                    .as_ref()
                    .is_some_and(|args| args.iter().any(|a| a.contains('\0')))
            {
                return Err(PolicyError::InvalidRule {
                    message: "check commands must have non-empty, NUL-free 'name', 'cmd', and 'args'".to_string(),
                });
            }
        }

        for rule in &self.custom_diff_rules {
            if rule.id.trim().is_empty() {
                return Err(PolicyError::InvalidRule {
                    message: "custom_diff_rules entry must have a non-empty 'id'".to_string(),
                });
            }
            if rule.path_globs.is_empty() {
                return Err(PolicyError::InvalidRule {
                    message: format!("rule '{}' must specify at least one path_glob", rule.id),
                });
            }
            compile_globset(&rule.path_globs)?;
            Regex::new(&rule.forbid_regex).map_err(|err| PolicyError::InvalidRegex {
                rule_id: rule.id.clone(),
                pattern: rule.forbid_regex.clone(),
                message: err.to_string(),
            })?;
        }

        Ok(())
    }

    /// Validates that `checks` satisfies v0.2 dispatch/merge requirements:
    /// non-empty list, unique non-empty names, explicit literal `args`, and safe `cmd`.
    pub fn validate_for_dispatch(&self) -> Result<(), PolicyError> {
        self.validate()?;
        if self.checks.is_empty() {
            return Err(PolicyError::InvalidRule {
                message: "dispatch requires at least one configured policy check".to_string(),
            });
        }
        let mut names = std::collections::HashSet::with_capacity(self.checks.len());
        for check in &self.checks {
            if !names.insert(check.name.as_str()) {
                return Err(PolicyError::InvalidRule {
                    message: format!("duplicate policy check name '{}'", check.name),
                });
            }
            if check.args.is_none() {
                return Err(PolicyError::InvalidRule {
                    message: format!(
                        "policy check '{}' must specify explicit literal 'args' for dispatch",
                        check.name
                    ),
                });
            }
            if !crate::routing::valid_command(&check.cmd) {
                return Err(PolicyError::InvalidRule {
                    message: format!(
                        "policy check '{}' has invalid executable cmd '{}'",
                        check.name, check.cmd
                    ),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_posix_path_handles_windows_and_slashes() {
        assert_eq!(normalize_posix_path(r"src\main.rs"), "src/main.rs");
        assert_eq!(normalize_posix_path(r".\src\\policy.rs"), "src/policy.rs");
        assert_eq!(
            normalize_posix_path("././tests///gate_test.rs"),
            "tests/gate_test.rs"
        );
        assert_eq!(
            normalize_posix_path(r".bitelock\skills\proof-of-bite.md"),
            ".bitelock/skills/proof-of-bite.md"
        );
    }

    #[test]
    fn immutable_protected_paths_cannot_be_evaded() {
        assert!(is_immutable_protected_path("RISK_POLICY.json"));
        assert!(is_immutable_protected_path("./RISK_POLICY.json"));
        assert!(is_immutable_protected_path(".project/RISK_POLICY.json"));
        assert!(is_immutable_protected_path(r".project\RISK_POLICY.json"));
        assert!(is_immutable_protected_path(".bitelock/PROTOCOL.md"));
        assert!(is_immutable_protected_path(
            r".bitelock\skills\proof-of-bite.md"
        ));
        assert!(is_immutable_protected_path(".BITELOCK/RISK_POLICY.json"));

        assert!(!is_immutable_protected_path("src/policy.rs"));
        assert!(!is_immutable_protected_path("docs/RISK_POLICY.md"));
        assert!(!is_immutable_protected_path(".bitelock_notes.md"));
    }

    #[test]
    fn policy_parse_and_invalid_regex_rejected() {
        let valid_json = r#"{
            "protected_paths": [".github/workflows/**"],
            "test_paths": ["tests/**"],
            "max_changed_files_without_spec": 5,
            "checks": [{"name": "cargo_test", "cmd": "cargo test"}],
            "custom_diff_rules": [{
                "id": "no-dbg",
                "path_globs": ["src/**/*.rs"],
                "forbid_regex": "dbg!\\(",
                "reason": "Remove dbg!",
                "fix_hint": "Delete dbg!() call"
            }]
        }"#;
        let parsed = RiskPolicy::parse_and_validate(valid_json).unwrap();
        assert_eq!(parsed.custom_diff_rules.len(), 1);
        assert_eq!(parsed.max_changed_files_without_spec, 5);

        let invalid_regex_json = r#"{
            "custom_diff_rules": [{
                "id": "bad-re",
                "path_globs": ["src/**/*.rs"],
                "forbid_regex": "[unclosed",
                "reason": "broken",
                "fix_hint": "fix"
            }]
        }"#;
        let err = RiskPolicy::parse_and_validate(invalid_regex_json).unwrap_err();
        assert!(matches!(err, PolicyError::InvalidRegex { .. }));
    }

    #[test]
    fn policy_load_from_temp_repo() {
        let dir = tempfile::TempDir::new().unwrap();
        let bitelock_dir = dir.path().join(".bitelock");
        fs::create_dir_all(&bitelock_dir).unwrap();
        fs::write(
            bitelock_dir.join("RISK_POLICY.json"),
            r#"{"protected_paths": [".github/**"], "test_paths": ["tests/**"]}"#,
        )
        .unwrap();

        let policy = RiskPolicy::load(dir.path()).unwrap();
        assert_eq!(policy.protected_paths, vec![".github/**"]);
        assert_eq!(policy.max_changed_files_without_spec, 5);
    }

    #[test]
    fn gate_report_status_matches_violations() {
        let pass = GateReport::from_violations(vec![]);
        assert_eq!(pass.status, GateStatus::Pass);
        let pass_json: serde_json::Value = serde_json::to_value(&pass).unwrap();
        assert_eq!(pass_json["status"], "pass");

        let fail = GateReport::from_violations(vec![Violation {
            rule_id: "r1".to_string(),
            file: "src/main.rs".to_string(),
            line: Some(12),
            reason: "bad".to_string(),
            fix_hint: "fix".to_string(),
        }]);
        assert_eq!(fail.status, GateStatus::Fail);
        let fail_json: serde_json::Value = serde_json::to_value(&fail).unwrap();
        assert_eq!(fail_json["status"], "fail");
    }

    #[test]
    fn list_files_posix_skips_git_and_target() {
        let dir = tempfile::TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join(".git/objects")).unwrap();
        fs::create_dir_all(dir.path().join("target/debug")).unwrap();
        fs::create_dir_all(dir.path().join("src/nested")).unwrap();
        fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(dir.path().join("target/debug/bin"), "x").unwrap();
        fs::write(dir.path().join("src/nested/mod.rs"), "// ok\n").unwrap();

        let listed = list_files_posix(dir.path());
        assert_eq!(listed, vec!["src/nested/mod.rs".to_string()]);
    }

    #[test]
    fn validate_for_dispatch_requires_nonempty_unique_explicit_args_checks() {
        let legacy = RiskPolicy::parse_and_validate(
            r#"{"checks": [{"name": "t", "cmd": "cargo test"}]}"#,
        )
        .unwrap();
        assert!(legacy.validate_for_dispatch().is_err());

        let empty = RiskPolicy::default();
        assert!(empty.validate_for_dispatch().is_err());

        let dup = RiskPolicy::parse_and_validate(
            r#"{"checks": [
                {"name": "t", "cmd": "cargo", "args": ["test"]},
                {"name": "t", "cmd": "cargo", "args": ["clippy"]}
            ]}"#,
        )
        .unwrap();
        assert!(dup.validate_for_dispatch().is_err());

        let valid = RiskPolicy::parse_and_validate(
            r#"{"checks": [{"name": "t", "cmd": "cargo", "args": ["test", "a b"]}]}"#,
        )
        .unwrap();
        assert!(valid.validate_for_dispatch().is_ok());
    }
}
