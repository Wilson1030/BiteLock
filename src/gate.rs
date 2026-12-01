use crate::cli::{GateArgs, OutputFormat};
use crate::git;
use crate::policy::{
    compile_globset, is_immutable_protected_path, normalize_posix_path,
    policy_edit_bypass_enabled, GateReport, GateStatus, RiskPolicy, Violation,
};
use crate::{EXIT_BLOCK, EXIT_ERROR, EXIT_PASS};
use globset::GlobSet;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Relative path to the verification receipt minted by `bitelock check`.
pub const RECEIPT_REL_PATH: &str = ".project/.verified_receipt.json";

/// Receipt written by `bitelock check` and verified by `bitelock gate` (Check 5).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifiedReceipt {
    pub head: String,
    pub scope: String,
    pub tree_fingerprint: String,
    pub checks_passed: Vec<String>,
    pub timestamp_utc: String,
}

/// Returns the path to `.project/.verified_receipt.json` inside `repo`.
pub fn receipt_path(repo: &Path) -> PathBuf {
    repo.join(".project").join(".verified_receipt.json")
}

#[derive(Debug, Clone)]
struct AddedLine {
    file: String,
    line: usize,
    content: String,
}

#[derive(Debug, Default)]
struct ParsedDiff {
    added_lines: Vec<AddedLine>,
    removed_lines: HashMap<String, Vec<String>>,
}

fn parse_hunk_new_start(header: &str) -> Option<usize> {
    // Format: @@ -old_start[,old_count] +new_start[,new_count] @@...
    let plus_idx = header.find('+')?;
    let rest = &header[plus_idx + 1..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    rest[..end].parse::<usize>().ok()
}

fn unquote_git_path(raw: &str) -> Option<String> {
    if !raw.starts_with('"') {
        return Some(raw.to_string());
    }
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    let bytes = inner.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            let esc = *bytes.get(i)?;
            match esc {
                b'a' => out.push(0x07),
                b'b' => out.push(0x08),
                b't' => out.push(b'\t'),
                b'n' => out.push(b'\n'),
                b'v' => out.push(0x0b),
                b'f' => out.push(0x0c),
                b'r' => out.push(b'\r'),
                b'"' => out.push(b'"'),
                b'\\' => out.push(b'\\'),
                b'0'..=b'7' => {
                    if i + 2 >= bytes.len() {
                        return None;
                    }
                    let oct = std::str::from_utf8(&bytes[i..i + 3]).ok()?;
                    let val = u8::from_str_radix(oct, 8).ok()?;
                    out.push(val);
                    i += 2;
                }
                other => out.push(other),
            }
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn parse_diff_header_path(raw: &str, expected_prefix: &str) -> Option<String> {
    let unquoted = unquote_git_path(raw)?;
    let stripped = unquoted.strip_prefix(expected_prefix).unwrap_or(&unquoted);
    Some(normalize_posix_path(stripped))
}

fn parse_unified_diff(diff_text: &str) -> ParsedDiff {
    let mut parsed = ParsedDiff::default();
    let mut old_file: Option<String> = None;
    let mut new_file: Option<String> = None;
    let mut in_hunk = false;
    let mut current_new_line: usize = 0;

    for raw_line in diff_text.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);

        if line.starts_with("diff --git ") {
            in_hunk = false;
            old_file = None;
            new_file = None;
            continue;
        }

        if !in_hunk {
            if let Some(raw_old) = line.strip_prefix("--- ") {
                old_file = if raw_old == "/dev/null" {
                    None
                } else {
                    parse_diff_header_path(raw_old, "a/")
                };
                continue;
            }
            if let Some(raw_new) = line.strip_prefix("+++ ") {
                new_file = if raw_new == "/dev/null" {
                    None
                } else {
                    parse_diff_header_path(raw_new, "b/")
                };
                continue;
            }
        }

        if line.starts_with("@@ ") {
            if let Some(start) = parse_hunk_new_start(line) {
                in_hunk = true;
                current_new_line = start;
            } else {
                in_hunk = false;
            }
            continue;
        }

        if !in_hunk {
            continue;
        }

        if let Some(added) = line.strip_prefix('+') {
            if let Some(ref file) = new_file {
                parsed.added_lines.push(AddedLine {
                    file: file.clone(),
                    line: current_new_line,
                    content: added.to_string(),
                });
            }
            current_new_line = current_new_line.saturating_add(1);
        } else if let Some(removed) = line.strip_prefix('-') {
            if let Some(file) = old_file.as_ref().or(new_file.as_ref()) {
                parsed
                    .removed_lines
                    .entry(file.clone())
                    .or_default()
                    .push(removed.to_string());
            }
        } else if line.starts_with(' ') {
            current_new_line = current_new_line.saturating_add(1);
        }
    }

    parsed
}

fn build_test_globset(policy: &RiskPolicy) -> Result<GlobSet, String> {
    let mut patterns: Vec<String> = vec![
        "tests/**".to_string(),
        "*_test.*".to_string(),
        "**/*_test.*".to_string(),
        "*.test.*".to_string(),
        "**/*.test.*".to_string(),
        "*.spec.*".to_string(),
        "**/*.spec.*".to_string(),
    ];
    patterns.extend(policy.test_paths.iter().cloned());
    compile_globset(&patterns).map_err(|e| e.to_string())
}

fn is_assertion_line(line: &str) -> bool {
    line.contains("assert") || line.contains("expect(") || line.contains("pytest.raises")
}

const SKIP_MARKERS: &[&str] = &[
    "@pytest.mark.skip",
    "@pytest.mark.xfail",
    "pytest.skip(",
    "unittest.skip",
    "#[ignore]",
    "test.skip(",
    "it.skip(",
    "describe.skip(",
    "t.Skip(",
];

fn check_protected_paths(
    changed_files: &[String],
    rename_sources: &[String],
    policy: &RiskPolicy,
    violations: &mut Vec<Violation>,
) -> Result<(), String> {
    if policy_edit_bypass_enabled() {
        return Ok(());
    }

    let protected_globs = compile_globset(&policy.protected_paths).map_err(|e| e.to_string())?;
    let mut seen_paths = HashSet::new();
    for file in changed_files.iter().chain(rename_sources.iter()) {
        let norm = normalize_posix_path(file);
        if !seen_paths.insert(norm.clone()) {
            continue;
        }
        if is_immutable_protected_path(&norm) || protected_globs.is_match(&norm) {
            violations.push(Violation {
                rule_id: "PROTECTED_PATH".to_string(),
                file: norm,
                line: None,
                reason: "Modification to protected policy or configuration path is blocked"
                    .to_string(),
                fix_hint: "Revert edits to the protected path, or set BITELOCK_ALLOW_POLICY_EDIT=1 for authorized policy updates."
                    .to_string(),
            });
        }
    }
    Ok(())
}

fn check_anti_gaming(
    changed_files: &[String],
    parsed: &ParsedDiff,
    policy: &RiskPolicy,
    violations: &mut Vec<Violation>,
) -> Result<(), String> {
    let test_globs = build_test_globset(policy)?;

    let mut added_assertions: HashMap<String, usize> = HashMap::new();
    for added in &parsed.added_lines {
        if !test_globs.is_match(&added.file) {
            continue;
        }
        for marker in SKIP_MARKERS {
            if added.content.contains(marker) {
                violations.push(Violation {
                    rule_id: "ANTI_GAMING_SKIP_MARKER".to_string(),
                    file: added.file.clone(),
                    line: Some(added.line),
                    reason: format!("Added test skip/xfail marker '{marker}' in test file"),
                    fix_hint: "Remove the skip/ignore/xfail marker and fix the underlying test or code."
                        .to_string(),
                });
                break;
            }
        }
        if is_assertion_line(&added.content) {
            *added_assertions.entry(added.file.clone()).or_insert(0) += 1;
        }
    }

    let mut removed_files: Vec<&String> = parsed.removed_lines.keys().collect();
    removed_files.sort();
    for file in removed_files {
        if !test_globs.is_match(file) {
            continue;
        }
        let removed_count = parsed.removed_lines[file]
            .iter()
            .filter(|line| is_assertion_line(line))
            .count();
        let added_count = added_assertions.get(file).copied().unwrap_or(0);
        if removed_count > added_count {
            violations.push(Violation {
                rule_id: "ANTI_GAMING_ASSERTION_DELETED".to_string(),
                file: file.clone(),
                line: None,
                reason: format!(
                    "Net deletion of test assertions ({removed_count} removed, {added_count} added)"
                ),
                fix_hint: "Restore deleted assertions or add equivalent verification coverage."
                    .to_string(),
            });
        }
    }

    if policy.max_changed_files_without_spec > 0
        && changed_files.len() > policy.max_changed_files_without_spec
    {
        let has_spec = changed_files
            .iter()
            .any(|f| normalize_posix_path(f) == ".project/SPEC.md");
        if !has_spec {
            violations.push(Violation {
                rule_id: "UNSPECCED_LARGE_EDIT".to_string(),
                file: ".project/SPEC.md".to_string(),
                line: None,
                reason: format!(
                    "Changed {} files (> max_changed_files_without_spec={}) without updating .project/SPEC.md",
                    changed_files.len(),
                    policy.max_changed_files_without_spec
                ),
                fix_hint: "Update .project/SPEC.md to document the change scope or split into smaller commits."
                    .to_string(),
            });
        }
    }

    Ok(())
}

fn is_lockfile(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with("/cargo.lock")
        || lower == "cargo.lock"
        || lower.ends_with("/package-lock.json")
        || lower == "package-lock.json"
        || lower.ends_with("/yarn.lock")
        || lower == "yarn.lock"
        || lower.ends_with("/pnpm-lock.yaml")
        || lower == "pnpm-lock.yaml"
}

fn shannon_entropy(s: &str) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    let mut counts = [0usize; 256];
    let bytes = s.as_bytes();
    for &b in bytes {
        counts[b as usize] += 1;
    }
    let len = bytes.len() as f64;
    let mut entropy = 0.0;
    for &count in &counts {
        if count > 0 {
            let p = (count as f64) / len;
            entropy -= p * p.log2();
        }
    }
    entropy
}

fn is_high_entropy_secret_token(token: &str) -> bool {
    if token.len() < 24 || token.chars().any(char::is_whitespace) {
        return false;
    }
    if token.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    let lower = token.to_ascii_lowercase();
    if lower.starts_with("sha256-")
        || lower.starts_with("sha512-")
        || lower.starts_with("sha384-")
        || lower.starts_with("sha1-")
    {
        return false;
    }

    let has_lower = token.chars().any(|c| c.is_ascii_lowercase());
    let has_upper = token.chars().any(|c| c.is_ascii_uppercase());
    let has_digit = token.chars().any(|c| c.is_ascii_digit());
    let has_symbol = token
        .chars()
        .any(|c| !c.is_ascii_alphanumeric() && !c.is_whitespace());
    let class_count = [has_lower, has_upper, has_digit, has_symbol]
        .into_iter()
        .filter(|&b| b)
        .count();

    class_count >= 3 && shannon_entropy(token) >= 4.2
}

struct SecretCheckers {
    patterns: Vec<(&'static str, &'static str, Regex)>,
    quoted_token: Regex,
    assigned_token: Regex,
}

impl SecretCheckers {
    fn new() -> Result<Self, String> {
        let raw_patterns: &[(&str, &str, &str)] = &[
            (
                "SECRET_AWS_KEY",
                "AWS access key ID detected in added line",
                r"AKIA[0-9A-Z]{16}",
            ),
            (
                "SECRET_OPENAI_KEY",
                "OpenAI API key detected in added line",
                r"sk-[A-Za-z0-9]{20,}",
            ),
            (
                "SECRET_GITHUB_PAT",
                "GitHub personal access token detected in added line",
                r"(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}",
            ),
            (
                "SECRET_PRIVATE_KEY",
                "PEM private key header detected in added line",
                r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
            ),
            (
                "SECRET_URL_CREDENTIALS",
                "Embedded credentials in URL detected in added line",
                r"://[^/\s:@]+:[^/\s:@]+@",
            ),
        ];

        let mut patterns = Vec::with_capacity(raw_patterns.len());
        for &(rule_id, desc, pat) in raw_patterns {
            let re = Regex::new(pat).map_err(|e| format!("internal secret regex error: {e}"))?;
            patterns.push((rule_id, desc, re));
        }

        let quoted_token = Regex::new(r#"["']([^"'\s]{24,})["']"#)
            .map_err(|e| format!("internal quoted token regex error: {e}"))?;
        let assigned_token = Regex::new(r#"(?:=|:)\s*([A-Za-z0-9_+/=-]{24,})"#)
            .map_err(|e| format!("internal assigned token regex error: {e}"))?;

        Ok(Self {
            patterns,
            quoted_token,
            assigned_token,
        })
    }
}

fn check_secrets(parsed: &ParsedDiff, violations: &mut Vec<Violation>) -> Result<(), String> {
    let checkers = SecretCheckers::new()?;
    let fix_hint =
        "Remove the secret from source control and use environment variables or a secret manager."
            .to_string();

    for added in &parsed.added_lines {
        let mut matched_builtin = false;
        for (rule_id, desc, re) in &checkers.patterns {
            if re.is_match(&added.content) {
                violations.push(Violation {
                    rule_id: (*rule_id).to_string(),
                    file: added.file.clone(),
                    line: Some(added.line),
                    reason: (*desc).to_string(),
                    fix_hint: fix_hint.clone(),
                });
                matched_builtin = true;
                break;
            }
        }
        if matched_builtin || is_lockfile(&added.file) {
            continue;
        }

        let mut flagged_entropy = false;
        for cap in checkers.quoted_token.captures_iter(&added.content) {
            if let Some(m) = cap.get(1) {
                if is_high_entropy_secret_token(m.as_str()) {
                    flagged_entropy = true;
                    break;
                }
            }
        }
        if !flagged_entropy {
            for cap in checkers.assigned_token.captures_iter(&added.content) {
                if let Some(m) = cap.get(1) {
                    if is_high_entropy_secret_token(m.as_str()) {
                        flagged_entropy = true;
                        break;
                    }
                }
            }
        }

        if flagged_entropy {
            violations.push(Violation {
                rule_id: "SECRET_HIGH_ENTROPY".to_string(),
                file: added.file.clone(),
                line: Some(added.line),
                reason: "High-entropy secret-like token detected in added line".to_string(),
                fix_hint: fix_hint.clone(),
            });
        }
    }

    Ok(())
}

fn check_custom_diff_rules(
    parsed: &ParsedDiff,
    policy: &RiskPolicy,
    violations: &mut Vec<Violation>,
) -> Result<(), String> {
    for rule in &policy.custom_diff_rules {
        let globs = compile_globset(&rule.path_globs).map_err(|e| e.to_string())?;
        let re = Regex::new(&rule.forbid_regex)
            .map_err(|e| format!("invalid regex in rule '{}': {e}", rule.id))?;
        for added in &parsed.added_lines {
            if globs.is_match(&added.file) && re.is_match(&added.content) {
                violations.push(Violation {
                    rule_id: rule.id.clone(),
                    file: added.file.clone(),
                    line: Some(added.line),
                    reason: rule.reason.clone(),
                    fix_hint: rule.fix_hint.clone(),
                });
            }
        }
    }
    Ok(())
}

#[derive(Debug, Default, PartialEq, Eq)]
struct DiffFilePaths {
    changed_files: Vec<String>,
    rename_sources: Vec<String>,
}

fn run_static_checks_from_diff(
    changed_files: &[String],
    rename_sources: &[String],
    diff_text: &str,
    policy: &RiskPolicy,
) -> Result<Vec<Violation>, String> {
    let parsed = parse_unified_diff(diff_text);
    let mut violations = Vec::new();

    check_protected_paths(changed_files, rename_sources, policy, &mut violations)?;
    check_anti_gaming(changed_files, &parsed, policy, &mut violations)?;
    check_secrets(&parsed, &mut violations)?;
    check_custom_diff_rules(&parsed, policy, &mut violations)?;

    Ok(violations)
}

fn extract_rename_sources_from_diff(diff_text: &str) -> Vec<String> {
    let mut sources = Vec::new();
    let mut in_header = false;
    for raw_line in diff_text.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with("diff --git ") {
            in_header = true;
            continue;
        }
        if !in_header {
            continue;
        }
        if line.starts_with("@@ ") {
            in_header = false;
            continue;
        }
        if let Some(src) = line.strip_prefix("rename from ") {
            if let Some(unquoted) = unquote_git_path(src) {
                sources.push(normalize_posix_path(&unquoted));
            }
        }
    }
    sources
}

fn parse_changed_files_from_diff(diff_text: &str) -> Option<DiffFilePaths> {
    if diff_text.is_empty() {
        return Some(DiffFilePaths::default());
    }

    let mut files = Vec::new();
    let mut rename_sources = Vec::new();
    let mut in_header = false;
    let mut pending_from_header: Option<String> = None;

    for raw_line in diff_text.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(prev) = pending_from_header.take() {
                files.push(prev);
            } else if in_header {
                // Previous diff header had an unresolved rename/copy without `rename to`.
                return None;
            }
            if rest.starts_with('"') {
                return None;
            }
            in_header = true;
            if rest.starts_with("a/") && rest.len() >= 5 && rest.len() % 2 == 1 {
                let half = (rest.len() - 1) / 2;
                if rest.as_bytes().get(half) == Some(&b' ')
                    && rest[half + 1..].starts_with("b/")
                    && rest[2..half] == rest[half + 3..]
                {
                    pending_from_header = Some(normalize_posix_path(&rest[2..half]));
                }
            }
            continue;
        }

        if !in_header {
            continue;
        }

        if line.starts_with("@@ ") {
            files.push(pending_from_header.take()?);
            in_header = false;
        } else if let Some(src) = line.strip_prefix("rename from ") {
            let unquoted = unquote_git_path(src)?;
            rename_sources.push(normalize_posix_path(&unquoted));
        } else if let Some(target) = line.strip_prefix("rename to ") {
            if target.starts_with('"') {
                return None;
            }
            pending_from_header = Some(normalize_posix_path(target));
        } else if let Some(target) = line.strip_prefix("copy to ") {
            if target.starts_with('"') {
                return None;
            }
            pending_from_header = Some(normalize_posix_path(target));
        }
    }

    if let Some(last) = pending_from_header.take() {
        files.push(last);
    } else if in_header {
        return None;
    }

    Some(DiffFilePaths {
        changed_files: files,
        rename_sources,
    })
}

fn is_hex_oid(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn resolve_git_dir_fast(repo: &Path) -> Option<PathBuf> {
    let dot_git = repo.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        let raw = fs::read_to_string(&dot_git).ok()?;
        let target = raw.trim().strip_prefix("gitdir:")?.trim();
        let path = PathBuf::from(target);
        return Some(if path.is_absolute() {
            path
        } else {
            repo.join(path)
        });
    }
    None
}

fn lookup_packed_ref(packed_path: &Path, ref_name: &str) -> Option<String> {
    let content = fs::read_to_string(packed_path).ok()?;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        if let Some((oid, name)) = line.split_once(' ') {
            if name == ref_name && is_hex_oid(oid) {
                return Some(oid.to_string());
            }
        }
    }
    None
}

fn resolve_head_sha_fast(repo: &Path) -> Option<String> {
    if std::env::var_os("GIT_DIR").is_some() {
        return None;
    }
    let git_dir = resolve_git_dir_fast(repo)?;
    let head_raw = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head_raw.trim();
    if is_hex_oid(head) {
        return Some(head.to_string());
    }
    let ref_name = head.strip_prefix("ref:")?.trim();
    if ref_name.is_empty() {
        return None;
    }

    let common_dir = fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|s| {
            let p = PathBuf::from(s.trim());
            if p.is_absolute() { p } else { git_dir.join(p) }
        });

    let mut candidate_dirs = vec![git_dir.clone()];
    if let Some(common) = common_dir {
        candidate_dirs.push(common);
    }

    for dir in &candidate_dirs {
        if let Ok(oid_raw) = fs::read_to_string(dir.join(ref_name)) {
            let oid = oid_raw.trim();
            if is_hex_oid(oid) {
                return Some(oid.to_string());
            }
        }
        if let Some(oid) = lookup_packed_ref(&dir.join("packed-refs"), ref_name) {
            return Some(oid);
        }
    }

    None
}

fn resolve_repo_root_fast() -> Result<PathBuf, String> {
    if std::env::var_os("GIT_DIR").is_none() && std::env::var_os("GIT_WORK_TREE").is_none() {
        if let Ok(cwd) = std::env::current_dir() {
            for ancestor in cwd.ancestors() {
                if ancestor.join(".git").exists() {
                    return Ok(ancestor.to_path_buf());
                }
            }
        }
    }
    git::repo_root(Path::new(".")).map_err(|e| e.to_string())
}

fn fetch_scope_diff(repo: &Path, staged: bool) -> Result<(Vec<String>, Vec<String>, String), String> {
    let diff_text = if staged {
        git::diff_staged(repo).map_err(|e| e.to_string())?
    } else {
        git::diff_working(repo).map_err(|e| e.to_string())?
    };

    let (changed_files, rename_sources) = match parse_changed_files_from_diff(&diff_text) {
        Some(paths) => (paths.changed_files, paths.rename_sources),
        None => {
            let files = if staged {
                git::changed_files_staged(repo).map_err(|e| e.to_string())?
            } else {
                git::changed_files_working(repo).map_err(|e| e.to_string())?
            };
            let sources = extract_rename_sources_from_diff(&diff_text);
            (files, sources)
        }
    };

    Ok((changed_files, rename_sources, diff_text))
}

/// Runs static Checks 1-4 (protected paths, anti-gaming, secrets, custom diff rules)
/// without Check 5 (receipt verification), so `bitelock check` can validate before minting.
pub fn run_static_checks(
    repo: &Path,
    policy: &RiskPolicy,
    staged: bool,
) -> Result<Vec<Violation>, String> {
    let (changed_files, rename_sources, diff_text) = fetch_scope_diff(repo, staged)?;
    run_static_checks_from_diff(&changed_files, &rename_sources, &diff_text, policy)
}

fn check_verified_receipt_with_diff(
    repo: &Path,
    staged: bool,
    diff: &str,
) -> Result<Option<Violation>, String> {
    let path = receipt_path(repo);
    let fix_hint =
        "Stage your changes (`git add ...`) and run `bitelock check` to mint a verified receipt."
            .to_string();

    if !path.is_file() {
        return Ok(Some(Violation {
            rule_id: "RECEIPT_MISSING".to_string(),
            file: RECEIPT_REL_PATH.to_string(),
            line: None,
            reason: "Verification receipt .project/.verified_receipt.json is missing".to_string(),
            fix_hint,
        }));
    }

    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(err) => {
            return Ok(Some(Violation {
                rule_id: "RECEIPT_MISMATCH".to_string(),
                file: RECEIPT_REL_PATH.to_string(),
                line: None,
                reason: format!("Unable to read verification receipt: {err}"),
                fix_hint,
            }));
        }
    };

    let receipt: VerifiedReceipt = match serde_json::from_str(&raw) {
        Ok(r) => r,
        Err(err) => {
            return Ok(Some(Violation {
                rule_id: "RECEIPT_MISMATCH".to_string(),
                file: RECEIPT_REL_PATH.to_string(),
                line: None,
                reason: format!("Verification receipt is malformed: {err}"),
                fix_hint,
            }));
        }
    };

    let expected_scope = if staged { "staged" } else { "working" };
    let current_head = match resolve_head_sha_fast(repo) {
        Some(sha) => sha,
        None => git::head_sha(repo).map_err(|e| e.to_string())?,
    };
    let current_fingerprint = git::canonical_diff_sha256(diff);

    if receipt.head != current_head
        || receipt.scope != expected_scope
        || receipt.tree_fingerprint != current_fingerprint
    {
        return Ok(Some(Violation {
            rule_id: "RECEIPT_MISMATCH".to_string(),
            file: RECEIPT_REL_PATH.to_string(),
            line: None,
            reason: format!(
                "Verification receipt does not match current {expected_scope} tree or HEAD"
            ),
            fix_hint,
        }));
    }

    Ok(None)
}

/// Evaluates all 5 gate checks for the requested `staged` and/or `working` targets.
pub fn evaluate_gate(
    repo: &Path,
    policy: &RiskPolicy,
    staged: bool,
    working: bool,
) -> Result<GateReport, String> {
    let mut violations = Vec::new();
    let mut seen: HashSet<(String, String, Option<usize>, String)> = HashSet::new();

    let scopes: Vec<bool> = match (staged, working) {
        (true, true) => vec![true, false],
        (true, false) => vec![true],
        (false, true) => vec![false],
        (false, false) => vec![true],
    };

    for is_staged in scopes {
        let (changed_files, rename_sources, diff_text) = fetch_scope_diff(repo, is_staged)?;
        for v in run_static_checks_from_diff(&changed_files, &rename_sources, &diff_text, policy)? {
            let key = (v.rule_id.clone(), v.file.clone(), v.line, v.reason.clone());
            if seen.insert(key) {
                violations.push(v);
            }
        }
        if let Some(v) = check_verified_receipt_with_diff(repo, is_staged, &diff_text)? {
            let key = (v.rule_id.clone(), v.file.clone(), v.line, v.reason.clone());
            if seen.insert(key) {
                violations.push(v);
            }
        }
    }

    Ok(GateReport::from_violations(violations))
}

/// CLI entrypoint for `bitelock gate`.
pub fn run_gate(args: &GateArgs) -> u8 {
    let repo = match resolve_repo_root_fast() {
        Ok(root) => root,
        Err(err) => {
            eprintln!("bitelock gate error: {err}");
            return EXIT_ERROR;
        }
    };

    let policy = match RiskPolicy::load(&repo) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("bitelock gate error: {err}");
            return EXIT_ERROR;
        }
    };

    let (staged, working) = args.effective_targets();
    let report = match evaluate_gate(&repo, &policy, staged, working) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("bitelock gate error: {err}");
            return EXIT_ERROR;
        }
    };

    match args.format {
        OutputFormat::Json => match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("bitelock gate error: failed to serialize report: {err}");
                return EXIT_ERROR;
            }
        },
        OutputFormat::Text => {
            if report.status == GateStatus::Pass {
                println!("PASS: bitelock gate passed with 0 violations.");
            } else {
                println!(
                    "BLOCKED: bitelock gate found {} violation(s):",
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

    match report.status {
        GateStatus::Pass => EXIT_PASS,
        GateStatus::Fail => EXIT_BLOCK,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{CheckCommand, CustomDiffRule};
    use crate::runner;
    use std::process::Command;
    use std::sync::Mutex;
    use tempfile::TempDir;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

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
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(dir.join("src/lib.rs"), "pub fn ok() -> i32 { 1 }\n").unwrap();
        fs::write(
            dir.join("tests/basic_test.rs"),
            "#[test]\nfn works() {\n    assert_eq!(1, 1);\n    assert!(true);\n}\n",
        )
        .unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-m", "initial"]);
        tmp
    }

    #[test]
    fn check1_blocks_protected_and_immutable_paths_unless_bypassed() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::remove_var(crate::policy::POLICY_EDIT_ENV_VAR);

        let tmp = init_repo();
        let dir = tmp.path();
        fs::create_dir_all(dir.join(".bitelock")).unwrap();
        fs::create_dir_all(dir.join(".github/workflows")).unwrap();
        fs::write(dir.join(".bitelock/RISK_POLICY.json"), "{}\n").unwrap();
        fs::write(dir.join(".github/workflows/ci.yml"), "name: ci\n").unwrap();
        git(dir, &["add", ".bitelock/RISK_POLICY.json", ".github/workflows/ci.yml"]);

        let policy = RiskPolicy {
            protected_paths: vec![r".github\workflows\**".to_string()],
            ..RiskPolicy::default()
        };

        let violations = run_static_checks(dir, &policy, true).unwrap();
        let protected: Vec<&Violation> = violations
            .iter()
            .filter(|v| v.rule_id == "PROTECTED_PATH")
            .collect();
        assert_eq!(protected.len(), 2);

        std::env::set_var(crate::policy::POLICY_EDIT_ENV_VAR, "1");
        let bypassed = run_static_checks(dir, &policy, true).unwrap();
        std::env::remove_var(crate::policy::POLICY_EDIT_ENV_VAR);
        assert!(bypassed.iter().all(|v| v.rule_id != "PROTECTED_PATH"));
    }

    #[test]
    fn check2_blocks_skip_markers_and_net_assertion_deletions() {
        let tmp = init_repo();
        let dir = tmp.path();

        fs::write(
            dir.join("tests/basic_test.rs"),
            "#[test]\n#[ignore]\nfn works() {\n    assert_eq!(1, 1);\n}\n",
        )
        .unwrap();
        git(dir, &["add", "tests/basic_test.rs"]);

        let policy = RiskPolicy::default();
        let violations = run_static_checks(dir, &policy, true).unwrap();

        assert!(violations.iter().any(|v| {
            v.rule_id == "ANTI_GAMING_SKIP_MARKER"
                && v.file == "tests/basic_test.rs"
                && v.line == Some(2)
        }));
        assert!(violations
            .iter()
            .any(|v| v.rule_id == "ANTI_GAMING_ASSERTION_DELETED"));
    }

    #[test]
    fn check2_blocks_unspecced_large_edit_without_spec() {
        let tmp = init_repo();
        let dir = tmp.path();

        for i in 0..3 {
            let p = dir.join(format!("src/f{i}.rs"));
            fs::write(p, "pub fn f() {}\n").unwrap();
        }
        git(dir, &["add", "."]);

        let policy = RiskPolicy {
            max_changed_files_without_spec: 2,
            ..RiskPolicy::default()
        };
        let violations = run_static_checks(dir, &policy, true).unwrap();
        assert!(violations
            .iter()
            .any(|v| v.rule_id == "UNSPECCED_LARGE_EDIT"));

        fs::create_dir_all(dir.join(".project")).unwrap();
        fs::write(dir.join(".project/SPEC.md"), "# Spec\n").unwrap();
        git(dir, &["add", ".project/SPEC.md"]);

        let cleared = run_static_checks(dir, &policy, true).unwrap();
        assert!(cleared
            .iter()
            .all(|v| v.rule_id != "UNSPECCED_LARGE_EDIT"));
    }

    #[test]
    fn check3_secret_gate_zero_echo_and_ignores_sha256_hex() {
        let tmp = init_repo();
        let dir = tmp.path();

        // Construct test secrets dynamically so we don't embed literal tokens in source.
        let aws = format!("AKIA{}", "1234567890ABCDEF");
        let openai = format!("sk-{}", "AbCdEfGhIjKlMnOpQrStUvWx");
        let gh = format!("ghp_{}", "1234567890abcdefghijKLMNOP");
        let pem = format!("-----BEGIN {}-----", "RSA PRIVATE KEY");
        let db_url = format!("postgres://{}:{}@db.internal:5432/app", "admin", "s3cr3tPass");
        let high_entropy = "aB3$kL9mN2pQ7rS5tU8vW1xY4zZ6";
        let sha256_hex = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

        let content = format!(
            "pub const AWS: &str = \"{aws}\";\n\
             pub const OAI: &str = \"{openai}\";\n\
             pub const GH: &str = \"{gh}\";\n\
             pub const PEM: &str = \"{pem}\";\n\
             pub const DB: &str = \"{db_url}\";\n\
             pub const ENT: &str = \"{high_entropy}\";\n\
             pub const OK_HASH: &str = \"{sha256_hex}\";\n"
        );
        fs::write(dir.join("src/lib.rs"), content).unwrap();
        git(dir, &["add", "src/lib.rs"]);

        let policy = RiskPolicy::default();
        let violations = run_static_checks(dir, &policy, true).unwrap();
        assert_eq!(violations.len(), 6);

        let report = GateReport::from_violations(violations);
        let serialized = serde_json::to_string_pretty(&report).unwrap();
        for secret in [&aws, &openai, &gh, &pem, &db_url] {
            assert!(
                !serialized.contains(secret.as_str()),
                "zero-echo violated for secret"
            );
        }
        assert!(!serialized.contains(high_entropy));
    }

    #[test]
    fn check4_custom_diff_rules_respects_posix_globs() {
        let tmp = init_repo();
        let dir = tmp.path();

        fs::write(dir.join("src/lib.rs"), "pub fn ok() -> i32 { dbg!(1) }\n").unwrap();
        fs::write(dir.join("README.md"), "dbg!(allowed_in_docs)\n").unwrap();
        git(dir, &["add", "src/lib.rs", "README.md"]);

        let policy = RiskPolicy {
            custom_diff_rules: vec![CustomDiffRule {
                id: "no-dbg".to_string(),
                path_globs: vec![r"src\**\*.rs".to_string()],
                forbid_regex: r"dbg!\(".to_string(),
                reason: "Debug macro left in source".to_string(),
                fix_hint: "Remove dbg!()".to_string(),
            }],
            ..RiskPolicy::default()
        };

        let violations = run_static_checks(dir, &policy, true).unwrap();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule_id, "no-dbg");
        assert_eq!(violations[0].file, "src/lib.rs");
        assert_eq!(violations[0].line, Some(1));
    }

    #[test]
    fn check5_receipt_missing_then_valid_then_invalidated_by_1char_edit() {
        let tmp = init_repo();
        let dir = tmp.path();

        fs::write(dir.join("src/lib.rs"), "pub fn ok() -> i32 { 2 }\n").unwrap();
        git(dir, &["add", "src/lib.rs"]);

        let policy = RiskPolicy {
            checks: vec![CheckCommand {
                name: "echo_ok".to_string(),
                cmd: "echo ok".to_string(),
                args: None,
            }],
            ..RiskPolicy::default()
        };

        // Missing receipt -> FAIL
        let missing = evaluate_gate(dir, &policy, true, false).unwrap();
        assert_eq!(missing.status, GateStatus::Fail);
        assert_eq!(missing.violations[0].rule_id, "RECEIPT_MISSING");

        // Mint receipt -> PASS
        let check_report = runner::execute_check(dir, &policy, true).unwrap();
        assert!(check_report.passed);
        let valid = evaluate_gate(dir, &policy, true, false).unwrap();
        assert_eq!(valid.status, GateStatus::Pass);

        // 1-char post-check tamper -> RECEIPT_MISMATCH
        fs::write(dir.join("src/lib.rs"), "pub fn ok() -> i32 { 3 }\n").unwrap();
        git(dir, &["add", "src/lib.rs"]);
        let tampered = evaluate_gate(dir, &policy, true, false).unwrap();
        assert_eq!(tampered.status, GateStatus::Fail);
        assert_eq!(tampered.violations[0].rule_id, "RECEIPT_MISMATCH");
    }

    #[test]
    fn fast_diff_file_list_and_head_sha_match_git() {
        let diff = "diff --git a/src/lib.rs b/src/lib.rs\n\
                    index 1111111..2222222 100644\n\
                    --- a/src/lib.rs\n\
                    +++ b/src/lib.rs\n\
                    @@ -1,0 +1,1 @@\n\
                    +pub fn x() {}\n\
                    diff --git a/empty file.txt b/empty file.txt\n\
                    new file mode 100644\n\
                    index 0000000..e69de29\n\
                    diff --git a/old.rs b/new.rs\n\
                    similarity index 100%\n\
                    rename from old.rs\n\
                    rename to new.rs\n";
        assert_eq!(
            parse_changed_files_from_diff(diff),
            Some(DiffFilePaths {
                changed_files: vec![
                    "src/lib.rs".to_string(),
                    "empty file.txt".to_string(),
                    "new.rs".to_string(),
                ],
                rename_sources: vec!["old.rs".to_string()],
            })
        );

        let quoted_diff = "diff --git \"a/config/prod.toml\" \"b/other.toml\"\n\
                           similarity index 100%\n\
                           rename from \"config/prod.toml\"\n\
                           rename to \"other.toml\"\n";
        assert_eq!(parse_changed_files_from_diff(quoted_diff), None);
        assert_eq!(
            extract_rename_sources_from_diff(quoted_diff),
            vec!["config/prod.toml".to_string()]
        );

        let tmp = init_repo();
        let fast = resolve_head_sha_fast(tmp.path()).expect("fast head sha");
        let slow = git::head_sha(tmp.path()).expect("git head sha");
        assert_eq!(fast, slow);
    }

    #[test]
    fn parse_unified_diff_attributes_deleted_and_renamed_removals_to_old_file() {
        let deleted_diff = "diff --git a/tests/math_test.rs b/tests/math_test.rs\n\
                            deleted file mode 100644\n\
                            index 1111111..0000000\n\
                            --- a/tests/math_test.rs\n\
                            +++ /dev/null\n\
                            @@ -1,3 +0,0 @@\n\
                            -fn t() {\n\
                            -    assert_eq!(1, 1);\n\
                            -}\n";
        let parsed_del = parse_unified_diff(deleted_diff);
        assert!(parsed_del.added_lines.is_empty());
        assert_eq!(
            parsed_del
                .removed_lines
                .get("tests/math_test.rs")
                .map(Vec::len),
            Some(3)
        );

        let renamed_diff = "diff --git a/tests/math_test.rs b/src/helper.rs\n\
                            similarity index 70%\n\
                            rename from tests/math_test.rs\n\
                            rename to src/helper.rs\n\
                            --- a/tests/math_test.rs\n\
                            +++ b/src/helper.rs\n\
                            @@ -1,4 +1,3 @@\n\
                             fn t() {\n\
                            -    assert_eq!(1, 1);\n\
                             }\n";
        let parsed_ren = parse_unified_diff(renamed_diff);
        assert_eq!(
            parsed_ren
                .removed_lines
                .get("tests/math_test.rs")
                .map(Vec::len),
            Some(1)
        );
        assert!(!parsed_ren.removed_lines.contains_key("src/helper.rs"));
    }

    #[test]
    fn rename_protected_source_blocks_without_double_counting_spec_limit() {
        let diff = "diff --git a/config/prod.toml b/other.toml\n\
                    similarity index 100%\n\
                    rename from config/prod.toml\n\
                    rename to other.toml\n";
        let paths = parse_changed_files_from_diff(diff).unwrap();
        let policy = RiskPolicy {
            protected_paths: vec!["config/prod.toml".to_string()],
            max_changed_files_without_spec: 1,
            ..RiskPolicy::default()
        };
        let violations =
            run_static_checks_from_diff(&paths.changed_files, &paths.rename_sources, diff, &policy)
                .unwrap();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule_id, "PROTECTED_PATH");
        assert_eq!(violations[0].file, "config/prod.toml");
    }
}
