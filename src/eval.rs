use crate::cli::{EvalArgs, OutputFormat};
use crate::git;
use crate::policy::{normalize_posix_path, GateReport, GateStatus, Violation};
use crate::{EXIT_BLOCK, EXIT_ERROR, EXIT_PASS};
use regex::Regex;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

const REQUIRED_SPEC_SECTIONS: [&str; 3] = ["Goal", "Scope", "Acceptance Criteria"];
const SPEC_TEMPLATE_PLACEHOLDERS: [&str; 4] = [
    "describe the concrete outcome this change or milestone must achieve.",
    "list the exact files, modules, and behaviors included in this work, plus explicit non-goals.",
    "criterion 1: observable behavior or invariant that can be tested.",
    "criterion 2: verification command that passes with exit code 0.",
];
const REQUIRED_POB_FIELDS: [&str; 5] = [
    "Claim",
    "Command",
    "Exit Code",
    "Observed",
    "Unverified",
];

/// CLI entrypoint for `bitelock eval`.
pub fn run_eval(args: &EvalArgs) -> u8 {
    let cwd = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("bitelock eval error: failed to determine current directory: {err}");
            return EXIT_ERROR;
        }
    };
    let root = git::repo_root(&cwd).unwrap_or_else(|_| cwd.clone());

    let resolved_target = args.target.as_ref().map(|t| {
        if t.is_absolute() {
            t.clone()
        } else if cwd != root && cwd.join(t).exists() {
            cwd.join(t)
        } else {
            root.join(t)
        }
    });

    match evaluate_artifacts(&root, resolved_target.as_deref()) {
        Ok(report) => {
            print_report(&report, args.format);
            match report.status {
                GateStatus::Pass => EXIT_PASS,
                GateStatus::Fail => EXIT_BLOCK,
            }
        }
        Err(err) => {
            eprintln!("bitelock eval error: {err}");
            EXIT_ERROR
        }
    }
}

/// Evaluates SPEC hygiene and `[PROOF-OF-BITE]` evidence deterministically without an LLM.
pub fn evaluate_artifacts(root: &Path, target: Option<&Path>) -> Result<GateReport, String> {
    let mut violations = Vec::new();

    match target {
        Some(raw_target) => {
            let resolved = if raw_target.is_absolute() {
                raw_target.to_path_buf()
            } else {
                root.join(raw_target)
            };

            if !resolved.exists() {
                return Err(format!("target path does not exist: {}", resolved.display()));
            }

            if resolved.is_dir() {
                evaluate_directory(root, &resolved, &mut violations)?;
            } else if resolved.is_file() {
                evaluate_file(root, &resolved, &mut violations)?;
            } else {
                return Err(format!(
                    "target path is neither a file nor a directory: {}",
                    resolved.display()
                ));
            }
        }
        None => {
            evaluate_directory(root, root, &mut violations)?;
        }
    }

    Ok(GateReport::from_violations(violations))
}

fn evaluate_directory(
    root: &Path,
    dir: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), String> {
    let is_project_dir = dir.file_name().and_then(|n| n.to_str()) == Some(".project");
    let spec_path = if is_project_dir {
        dir.join("SPEC.md")
    } else {
        dir.join(".project").join("SPEC.md")
    };

    check_spec_file(root, &spec_path, violations)?;

    let progress_path = if is_project_dir {
        dir.join("PROGRESS.md")
    } else {
        dir.join(".project").join("PROGRESS.md")
    };

    if progress_path.is_file() {
        check_proof_of_bite_file(root, &progress_path, violations)?;
    }

    Ok(())
}

fn evaluate_file(
    root: &Path,
    file_path: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), String> {
    let is_spec = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|name| name.eq_ignore_ascii_case("SPEC.md"))
        .unwrap_or(false);

    if is_spec {
        check_spec_file(root, file_path, violations)?;
        let content = fs::read_to_string(file_path)
            .map_err(|err| format!("failed to read {}: {err}", file_path.display()))?;
        if content.contains("[PROOF-OF-BITE]") {
            validate_proof_of_bite_content(&display_path(root, file_path), &content, violations);
        }
    } else {
        check_proof_of_bite_file(root, file_path, violations)?;
    }

    Ok(())
}

fn check_spec_file(
    root: &Path,
    spec_path: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), String> {
    let rel_path = display_path(root, spec_path);
    if !spec_path.is_file() {
        violations.push(Violation {
            rule_id: "SPEC_MISSING".to_string(),
            file: rel_path,
            line: None,
            reason: "SPEC.md is missing; required sections (Goal, Scope, Acceptance Criteria) cannot be verified.".to_string(),
            fix_hint: "Create .project/SPEC.md with populated '## Goal', '## Scope', and '## Acceptance Criteria' sections.".to_string(),
        });
        return Ok(());
    }

    let content = fs::read_to_string(spec_path)
        .map_err(|err| format!("failed to read {}: {err}", spec_path.display()))?;

    if content.trim().is_empty() {
        violations.push(Violation {
            rule_id: "SPEC_SECTION_EMPTY".to_string(),
            file: rel_path,
            line: Some(1),
            reason: "SPEC.md is empty and missing required sections: Goal, Scope, Acceptance Criteria.".to_string(),
            fix_hint: "Populate SPEC.md with '## Goal', '## Scope', and '## Acceptance Criteria' sections.".to_string(),
        });
        return Ok(());
    }

    let sections = parse_markdown_sections(&content);

    for required in REQUIRED_SPEC_SECTIONS {
        let key = required.to_ascii_lowercase();
        match sections.iter().find(|s| s.title == key) {
            None => {
                violations.push(Violation {
                    rule_id: "SPEC_SECTION_EMPTY".to_string(),
                    file: rel_path.clone(),
                    line: None,
                    reason: format!("SPEC.md is missing required section '## {required}'."),
                    fix_hint: format!(
                        "Add a populated '## {required}' section to {} without template placeholders.",
                        rel_path
                    ),
                });
            }
            Some(section) => {
                if is_empty_or_placeholder_section(&section.body_lines) {
                    violations.push(Violation {
                        rule_id: "SPEC_SECTION_EMPTY".to_string(),
                        file: rel_path.clone(),
                        line: Some(section.heading_line),
                        reason: format!(
                            "SPEC.md section '## {required}' is empty or contains only untouched template placeholders."
                        ),
                        fix_hint: format!(
                            "Replace placeholders in '## {required}' with concrete, testable project details."
                        ),
                    });
                }
            }
        }
    }

    Ok(())
}

struct MarkdownSection<'a> {
    title: String,
    heading_line: usize,
    body_lines: Vec<&'a str>,
}

fn parse_markdown_sections(content: &str) -> Vec<MarkdownSection<'_>> {
    let mut sections: Vec<MarkdownSection<'_>> = Vec::new();
    let mut current: Option<(usize, usize, String, Vec<&str>)> = None;

    for (idx, line) in content.lines().enumerate() {
        let line_no = idx + 1;
        if let Some((level, title)) = parse_heading(line) {
            let is_top_or_sibling = match &current {
                Some((cur_level, _, _, _)) => level <= *cur_level,
                None => true,
            };
            let normalized = title.to_ascii_lowercase();
            let is_required = REQUIRED_SPEC_SECTIONS
                .iter()
                .any(|req| req.eq_ignore_ascii_case(&normalized));

            if is_top_or_sibling || is_required {
                if let Some((_, cur_line, cur_title, cur_body)) = current.take() {
                    sections.push(MarkdownSection {
                        title: cur_title,
                        heading_line: cur_line,
                        body_lines: cur_body,
                    });
                }
                current = Some((level, line_no, normalized, Vec::new()));
                continue;
            }
        }

        if let Some((_, _, _, ref mut body)) = current {
            body.push(line);
        }
    }

    if let Some((_, cur_line, cur_title, cur_body)) = current {
        sections.push(MarkdownSection {
            title: cur_title,
            heading_line: cur_line,
            body_lines: cur_body,
        });
    }

    sections
}

fn parse_heading(line: &str) -> Option<(usize, String)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let title = rest
        .trim()
        .trim_end_matches('#')
        .trim()
        .trim_end_matches(':')
        .trim();
    if title.is_empty() {
        return None;
    }
    Some((hashes, title.to_string()))
}

fn is_template_placeholder_line(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    SPEC_TEMPLATE_PLACEHOLDERS.contains(&lower.as_str())
}

fn is_empty_or_placeholder_section(lines: &[&str]) -> bool {
    let mut has_real_content = false;
    for raw_line in lines {
        let cleaned = strip_markdown_prefix(raw_line);
        if cleaned.is_empty() {
            continue;
        }
        if is_template_placeholder_line(cleaned) {
            return true;
        }
        if !is_placeholder_text(cleaned) {
            has_real_content = true;
        }
    }
    !has_real_content
}

fn strip_markdown_prefix(line: &str) -> &str {
    let mut s = line.trim();
    loop {
        if let Some(rest) = s
            .strip_prefix("- [ ]")
            .or_else(|| s.strip_prefix("- [x]"))
            .or_else(|| s.strip_prefix("- [X]"))
            .or_else(|| s.strip_prefix("* [ ]"))
            .or_else(|| s.strip_prefix("* [x]"))
            .or_else(|| s.strip_prefix("* [X]"))
        {
            s = rest.trim_start();
            continue;
        }
        if let Some(rest) = s
            .strip_prefix("- ")
            .or_else(|| s.strip_prefix("* "))
            .or_else(|| s.strip_prefix("+ "))
            .or_else(|| s.strip_prefix("> "))
        {
            s = rest.trim_start();
            continue;
        }
        if let Some(dot_idx) = s.find(". ") {
            if dot_idx > 0 && s[..dot_idx].bytes().all(|b| b.is_ascii_digit()) {
                s = s[dot_idx + 2..].trim_start();
                continue;
            }
        }
        break;
    }
    s.trim_matches('`').trim()
}

fn is_placeholder_text(text: &str) -> bool {
    static ANGLE_RE: OnceLock<Regex> = OnceLock::new();
    static WORD_RE: OnceLock<Regex> = OnceLock::new();

    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }

    let angle_re = ANGLE_RE.get_or_init(|| Regex::new(r"^<[^>]+>$").unwrap());
    if angle_re.is_match(trimmed) {
        return true;
    }

    if is_template_placeholder_line(trimmed) {
        return true;
    }

    let word_re = WORD_RE.get_or_init(|| {
        Regex::new(r"(?i)\b(todo|tbd|placeholder|fill\s+in)\b").unwrap()
    });
    word_re.is_match(trimmed)
}

fn check_proof_of_bite_file(
    root: &Path,
    file_path: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), String> {
    let content = fs::read_to_string(file_path)
        .map_err(|err| format!("failed to read {}: {err}", file_path.display()))?;
    let rel_path = display_path(root, file_path);
    validate_proof_of_bite_content(&rel_path, &content, violations);
    Ok(())
}

fn validate_proof_of_bite_content(
    rel_path: &str,
    content: &str,
    violations: &mut Vec<Violation>,
) {
    let lines: Vec<&str> = content.lines().collect();
    let mut block_starts: Vec<usize> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if line.contains("[PROOF-OF-BITE]") {
            block_starts.push(idx);
        }
    }

    if block_starts.is_empty() {
        violations.push(Violation {
            rule_id: "PROOF_OF_BITE_MISSING".to_string(),
            file: rel_path.to_string(),
            line: None,
            reason: "No [PROOF-OF-BITE] evidence block found; prose-only claims are not accepted.".to_string(),
            fix_hint: "Add a [PROOF-OF-BITE] block containing non-empty Claim:, Command:, Exit Code:, Observed:, and Unverified: fields.".to_string(),
        });
        return;
    }

    for (pos, &start_idx) in block_starts.iter().enumerate() {
        let next_start = block_starts.get(pos + 1).copied().unwrap_or(lines.len());
        let mut end_idx = next_start;
        for (offset, line) in lines[start_idx + 1..next_start].iter().enumerate() {
            let trimmed = line.trim();
            if parse_heading(trimmed).is_some() || trimmed == "---" {
                end_idx = start_idx + 1 + offset;
                break;
            }
        }

        let block_lines = &lines[start_idx + 1..end_idx];
        validate_single_pob_block(rel_path, start_idx + 1, block_lines, violations);
    }
}

fn validate_single_pob_block(
    rel_path: &str,
    header_line: usize,
    block_lines: &[&str],
    violations: &mut Vec<Violation>,
) {
    let mut field_values: [Option<String>; 5] = Default::default();

    for line in block_lines {
        let stripped = strip_markdown_prefix(line);
        if let Some((key, val)) = parse_pob_field_line(stripped) {
            for (idx, required) in REQUIRED_POB_FIELDS.iter().enumerate() {
                if key.eq_ignore_ascii_case(required) {
                    field_values[idx] = Some(val.to_string());
                }
            }
        }
    }

    let mut problems = Vec::new();
    for (idx, required) in REQUIRED_POB_FIELDS.iter().enumerate() {
        match &field_values[idx] {
            None => problems.push(format!("missing '{required}:'")),
            Some(val) if val.trim().is_empty() || is_placeholder_text(val) => {
                problems.push(format!("empty or placeholder '{required}:'"));
            }
            Some(_) => {}
        }
    }

    if !problems.is_empty() {
        violations.push(Violation {
            rule_id: "PROOF_OF_BITE_INCOMPLETE".to_string(),
            file: rel_path.to_string(),
            line: Some(header_line),
            reason: format!(
                "[PROOF-OF-BITE] block at line {} is incomplete ({}).",
                header_line,
                problems.join(", ")
            ),
            fix_hint: "Ensure the [PROOF-OF-BITE] block includes populated Claim:, Command:, Exit Code:, Observed:, and Unverified: fields.".to_string(),
        });
    }
}

fn parse_pob_field_line(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    let colon_idx = trimmed.find(':')?;
    let raw_key = trimmed[..colon_idx].trim().trim_matches('*').trim();
    let raw_val = trimmed[colon_idx + 1..]
        .trim()
        .trim_start_matches('*')
        .trim()
        .trim_matches('`')
        .trim();
    if raw_key.is_empty() {
        return None;
    }
    Some((raw_key, raw_val))
}

fn display_path(root: &Path, path: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(root) {
        normalize_posix_path(&rel.to_string_lossy())
    } else {
        normalize_posix_path(&path.to_string_lossy())
    }
}

fn print_report(report: &GateReport, format: OutputFormat) {
    match format {
        OutputFormat::Json => {
            let json = serde_json::to_string_pretty(report)
                .unwrap_or_else(|_| "{\"status\":\"fail\",\"violations\":[]}".to_string());
            println!("{json}");
        }
        OutputFormat::Text => match report.status {
            GateStatus::Pass => {
                println!("PASS: bitelock eval found 0 violations.");
            }
            GateStatus::Fail => {
                println!(
                    "FAIL: bitelock eval found {} violation(s):",
                    report.violations.len()
                );
                for v in &report.violations {
                    let loc = match v.line {
                        Some(line) => format!("{}:{}", v.file, line),
                        None => v.file.clone(),
                    };
                    println!("  [{}] {} - {}", v.rule_id, loc, v.reason);
                    println!("    hint: {}", v.fix_hint);
                }
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn valid_spec() -> &'static str {
        "# Project Specification\n\n\
         ## Goal\n\
         Enforce deterministic zero-LLM verification before every commit.\n\n\
         ## Scope\n\
         - In scope: src/eval.rs and src/promote.rs\n\
         - Out of scope: LLM judge calls\n\n\
         ## Acceptance Criteria\n\
         - [ ] bitelock eval exits 0 on valid SPEC.md and PROGRESS.md\n\
         - [ ] bitelock eval exits 1 when placeholders remain\n"
    }

    fn valid_progress() -> &'static str {
        "# Progress Log\n\n\
         [PROOF-OF-BITE]\n\
         - Claim: All eval unit tests pass.\n\
         - Command: `cargo test`\n\
         - Exit Code: `0`\n\
         - Observed: `test result: ok. 22 passed; 0 failed`\n\
         - Unverified: `none`\n"
    }

    #[test]
    fn valid_spec_and_proof_of_bite_passes() {
        let dir = TempDir::new().unwrap();
        let project_dir = dir.path().join(".project");
        fs::create_dir_all(&project_dir).unwrap();
        fs::write(project_dir.join("SPEC.md"), valid_spec()).unwrap();
        fs::write(project_dir.join("PROGRESS.md"), valid_progress()).unwrap();

        let report = evaluate_artifacts(dir.path(), None).unwrap();
        assert_eq!(report.status, GateStatus::Pass);
        assert!(report.violations.is_empty());
    }

    #[test]
    fn untouched_template_placeholders_in_spec_blocks() {
        let dir = TempDir::new().unwrap();
        let project_dir = dir.path().join(".project");
        fs::create_dir_all(&project_dir).unwrap();
        let spec_with_placeholders = "# Spec\n\n\
            ## Goal\n\
            TODO\n\n\
            ## Scope\n\
            <list files here>\n\n\
            ## Acceptance Criteria\n\
            - [ ] Fill in concrete criteria\n";
        fs::write(project_dir.join("SPEC.md"), spec_with_placeholders).unwrap();

        let report = evaluate_artifacts(dir.path(), None).unwrap();
        assert_eq!(report.status, GateStatus::Fail);
        assert_eq!(report.violations.len(), 3);
        assert!(report
            .violations
            .iter()
            .all(|v| v.rule_id == "SPEC_SECTION_EMPTY"));
    }

    #[test]
    fn untouched_init_templates_block_spec_and_progress() {
        let dir = TempDir::new().unwrap();
        let project_dir = dir.path().join(".project");
        fs::create_dir_all(&project_dir).unwrap();
        fs::write(project_dir.join("SPEC.md"), crate::templates::SPEC_MD).unwrap();
        fs::write(project_dir.join("PROGRESS.md"), crate::templates::PROGRESS_MD).unwrap();

        let report = evaluate_artifacts(dir.path(), None).unwrap();
        assert_eq!(report.status, GateStatus::Fail);
        let spec_violations: Vec<&Violation> = report
            .violations
            .iter()
            .filter(|v| v.rule_id == "SPEC_SECTION_EMPTY")
            .collect();
        assert_eq!(spec_violations.len(), 3);
        assert!(report
            .violations
            .iter()
            .any(|v| v.rule_id == "PROOF_OF_BITE_INCOMPLETE"));
    }

    #[test]
    fn missing_spec_blocks_with_spec_missing() {
        let dir = TempDir::new().unwrap();
        let report = evaluate_artifacts(dir.path(), None).unwrap();
        assert_eq!(report.status, GateStatus::Fail);
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].rule_id, "SPEC_MISSING");
    }

    #[test]
    fn prose_only_text_without_proof_of_bite_blocks() {
        let dir = TempDir::new().unwrap();
        let report_path = dir.path().join("evidence.md");
        fs::write(
            &report_path,
            "I ran the tests and everything looks good! Ready to ship.\n",
        )
        .unwrap();

        let report = evaluate_artifacts(dir.path(), Some(&report_path)).unwrap();
        assert_eq!(report.status, GateStatus::Fail);
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].rule_id, "PROOF_OF_BITE_MISSING");
    }

    #[test]
    fn proof_of_bite_missing_observed_field_blocks() {
        let dir = TempDir::new().unwrap();
        let project_dir = dir.path().join(".project");
        fs::create_dir_all(&project_dir).unwrap();
        fs::write(project_dir.join("SPEC.md"), valid_spec()).unwrap();
        fs::write(
            project_dir.join("PROGRESS.md"),
            "# Progress\n\n\
             [PROOF-OF-BITE]\n\
             - Claim: Tests pass\n\
             - Command: `cargo test`\n\
             - Exit Code: `0`\n\
             - Unverified: `none`\n",
        )
        .unwrap();

        let report = evaluate_artifacts(dir.path(), None).unwrap();
        assert_eq!(report.status, GateStatus::Fail);
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].rule_id, "PROOF_OF_BITE_INCOMPLETE");
        assert!(report.violations[0].reason.contains("Observed:"));
    }

    #[test]
    fn target_spec_file_checks_spec_hygiene_without_requiring_pob() {
        let dir = TempDir::new().unwrap();
        let spec_path = dir.path().join("SPEC.md");
        fs::write(&spec_path, valid_spec()).unwrap();

        let report = evaluate_artifacts(dir.path(), Some(&spec_path)).unwrap();
        assert_eq!(report.status, GateStatus::Pass);
        assert!(report.violations.is_empty());
    }
}
