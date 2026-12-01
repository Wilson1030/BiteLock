//! Compile-time embedded templates so the `bitelock` binary operates 100% offline.

#[allow(dead_code)] // Stage 2 (T04) init/doctor templates
pub const PROTOCOL_MD: &str = include_str!("../templates/PROTOCOL.md");
#[allow(dead_code)]
pub const RISK_POLICY_JSON: &str = include_str!("../templates/RISK_POLICY.json");
#[allow(dead_code)]
pub const RUNNERS_JSON: &str = include_str!("../templates/runners.json");

#[allow(dead_code)]
pub const SPEC_MD: &str = include_str!("../templates/project/SPEC.md");
#[allow(dead_code)]
pub const PROGRESS_MD: &str = include_str!("../templates/project/PROGRESS.md");
#[allow(dead_code)]
pub const DECISIONS_MD: &str = include_str!("../templates/project/DECISIONS.md");
#[allow(dead_code)]
pub const UNVERIFIED_MD: &str = include_str!("../templates/project/UNVERIFIED.md");
#[allow(dead_code)]
pub const TASK_TEMPLATE_MD: &str = include_str!("../templates/project/TASK_TEMPLATE.md");

#[allow(dead_code)]
pub const SKILL_INTERROGATE_MD: &str = include_str!("../templates/skills/interrogate.md");
#[allow(dead_code)]
pub const SKILL_SPEC_HYGIENE_MD: &str = include_str!("../templates/skills/spec-hygiene.md");
#[allow(dead_code)]
pub const SKILL_PROOF_OF_BITE_MD: &str = include_str!("../templates/skills/proof-of-bite.md");
#[allow(dead_code)]
pub const SKILL_HANDOFF_MD: &str = include_str!("../templates/skills/handoff.md");

/// All embedded skill templates as `(relative_filename, contents)`.
#[allow(dead_code)] // Stage 2 (T04) init/doctor iteration
pub const SKILLS: &[(&str, &str)] = &[
    ("interrogate.md", SKILL_INTERROGATE_MD),
    ("spec-hygiene.md", SKILL_SPEC_HYGIENE_MD),
    ("proof-of-bite.md", SKILL_PROOF_OF_BITE_MD),
    ("handoff.md", SKILL_HANDOFF_MD),
];

/// All embedded `.project/` templates as `(relative_filename, contents)`.
#[allow(dead_code)] // Stage 2 (T04) init iteration
pub const PROJECT_TEMPLATES: &[(&str, &str)] = &[
    ("SPEC.md", SPEC_MD),
    ("PROGRESS.md", PROGRESS_MD),
    ("DECISIONS.md", DECISIONS_MD),
    ("UNVERIFIED.md", UNVERIFIED_MD),
    ("TASK_TEMPLATE.md", TASK_TEMPLATE_MD),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::RiskPolicy;

    #[test]
    fn protocol_md_within_line_budget_and_contains_markers() {
        let lines = PROTOCOL_MD.lines().count();
        assert!(
            lines <= 60,
            "PROTOCOL.md must be <= 60 lines, got {lines}"
        );
        assert!(PROTOCOL_MD.contains("<!-- BEGIN BITELOCK -->"));
        assert!(PROTOCOL_MD.contains("<!-- END BITELOCK -->"));
        assert!(PROTOCOL_MD.contains("Proof-of-Bite"));
        assert!(PROTOCOL_MD.contains("Two-Strike Rule Demotion"));
    }

    #[test]
    fn skills_within_line_budget_and_no_todos() {
        assert_eq!(SKILLS.len(), 4);
        for (name, body) in SKILLS {
            let lines = body.lines().count();
            assert!(lines <= 80, "skill {name} must be <= 80 lines, got {lines}");
            assert!(!body.contains("TODO"), "skill {name} must not contain TODO");
        }
    }

    #[test]
    fn embedded_risk_policy_parses_and_validates() {
        let policy = RiskPolicy::parse_and_validate(RISK_POLICY_JSON)
            .expect("embedded RISK_POLICY.json must parse and validate");
        assert!(!policy.protected_paths.is_empty());
        assert!(!policy.test_paths.is_empty());
        assert_eq!(policy.max_changed_files_without_spec, 5);
    }

    #[test]
    fn embedded_runners_json_is_valid_argument_array_schema() {
        // CHANGED: Use the strict parser and check exact argv and empty default authority.
        use crate::routing::{Capability, RoutingMode, RunnerConfig, Tier};
        let json: serde_json::Value = serde_json::from_str(RUNNERS_JSON).unwrap();
        assert_eq!(json["version"], "0.2");
        let config = RunnerConfig::parse(RUNNERS_JSON.as_bytes()).unwrap();
        assert_eq!(config.routing_mode, RoutingMode::UserLocked);
        assert!(config.default_worker.is_none());
        assert!(config.scout.is_none());
        let expected = [
            ("cargo-test", "cargo", &["test"][..]),
            (
                "cargo-clippy",
                "cargo",
                &["clippy", "--all-targets", "--", "-D", "warnings"][..],
            ),
            ("pytest", "pytest", &["-q"][..]),
            ("npm-test", "npm", &["test"][..]),
        ];
        assert_eq!(json["runners"].as_array().unwrap().len(), expected.len());
        for (id, cmd, args) in expected {
            let runner = config.runner(id).unwrap();
            assert_eq!(runner.cmd, cmd);
            assert_eq!(runner.args, args);
            assert_eq!(runner.tier, Tier::Standard);
            assert_eq!(runner.capabilities, [Capability::Check]);
            assert!(!runner.write_access);
            assert!(!runner.allow_orchestrator_select);
        }
    }

    #[test]
    fn project_templates_contain_expected_sections() {
        assert_eq!(PROJECT_TEMPLATES.len(), 5);
        assert!(SPEC_MD.contains("## Goal"));
        assert!(SPEC_MD.contains("## Scope"));
        assert!(SPEC_MD.contains("## Acceptance Criteria"));
        assert!(PROGRESS_MD.contains("[PROOF-OF-BITE]"));
    }
}
