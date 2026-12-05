use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// Zero-trust Rust verification gates for coding agents.
#[derive(Debug, Parser)]
#[command(
    name = "bitelock",
    version,
    about = "Zero-trust Rust verification gates for coding agents. No Proof-of-Bite, no git commit.",
    long_about = None
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    Text,
    Json,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Initialize .bitelock/, protocol, skills, and agent adapter hooks
    Init(InitArgs),
    /// Run zero-trust diff and policy gates before commit
    Gate(GateArgs),
    /// Execute configured verification checks and mint a SHA-256 receipt
    Check(CheckArgs),
    /// Validate spec hygiene and Proof-of-Bite evidence (zero-LLM)
    Eval(EvalArgs),
    /// Promote a recurring mistake into a deterministic RISK_POLICY.json rule
    Promote(PromoteArgs),
    /// Inspect and optionally repair bitelock installation and hooks
    Doctor(DoctorArgs),
    /// Generate a deterministic repository map in .project/CODEMAP.md
    Codemap(CodemapArgs), // CHANGED
    /// Run a read-only scout over a committed subdirectory and update .project/BRIEF.md
    Scout(ScoutArgs),
    /// Dispatch opted-in tasks to isolated worktrees with bounded supervision
    Dispatch(DispatchArgs),
    /// Verify and merge ready dispatched task worktrees into the checked-out base branch
    Merge(MergeArgs),
}

#[derive(Debug, Args)]
pub struct MergeArgs {
    /// Merge all ready tasks for the checked-out base ref
    #[arg(long)]
    pub all: bool,

    /// Merge a specific ready task ID (e.g. T01)
    #[arg(long)]
    pub task: Option<String>,
}

#[derive(Debug, Args)]
pub struct ScoutArgs {
    /// Repository-relative directory path to snapshot and review
    pub path: PathBuf,
}

#[derive(Debug, Args)]
pub struct DispatchArgs {
    /// Preview task routing and scope checks without creating files or spawning processes
    #[arg(long)]
    pub dry_run: bool,

    /// Global worker runner ID override
    #[arg(long)]
    pub worker: Option<String>,

    /// Per-task runner mappings (comma-separated TXX=id pairs)
    #[arg(long)]
    pub map: Vec<String>,
}

#[derive(Debug, Args)] // CHANGED
pub struct CodemapArgs { // CHANGED
    /// Maximum output size in KiB
    #[arg(long, default_value_t = 16)] // CHANGED
    pub max_kb: usize, // CHANGED
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Comma-separated agent adapters to configure (e.g. grok,claude,codex,pi,antigravity,cursor) or 'all'
    #[arg(long, default_value = "all")]
    pub agents: String,

    /// Preview planned changes without writing files
    #[arg(long)]
    pub dry_run: bool,

    /// Allow initialization outside a Git repository
    #[arg(long)]
    pub allow_non_git: bool,
}

#[derive(Debug, Args)]
pub struct GateArgs {
    /// Check staged changes (default if neither --staged nor --working is passed)
    #[arg(long)]
    pub staged: bool,

    /// Check unstaged working tree changes
    #[arg(long)]
    pub working: bool,

    /// Output format
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

impl GateArgs {
    /// Returns `(check_staged, check_working)`, defaulting to `(true, false)` if neither flag is set.
    #[allow(dead_code)] // Stage 2 (T02) gate handler contract
    pub fn effective_targets(&self) -> (bool, bool) {
        if !self.staged && !self.working {
            (true, false)
        } else {
            (self.staged, self.working)
        }
    }
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Bind verification receipt to currently staged diff
    #[arg(long)]
    pub staged: bool,

    /// Output format
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct EvalArgs {
    /// Optional path to a task spec or project directory to evaluate
    #[arg(long)]
    pub target: Option<PathBuf>,

    /// Output format
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct PromoteArgs {
    /// Unique identifier for the new custom diff rule
    #[arg(long)]
    pub id: String,

    /// POSIX glob pattern of files targeted by the rule
    #[arg(long)]
    pub glob: String,

    /// Regular expression forbidden in added diff lines
    #[arg(long)]
    pub regex: String,

    /// Explanation of why this pattern is forbidden
    #[arg(long)]
    pub reason: String,

    /// Actionable hint shown when the rule triggers
    #[arg(long)]
    pub fix_hint: String,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Attempt to automatically repair missing or stale bitelock files
    #[arg(long)]
    pub fix: bool,

    /// Output format
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_init_defaults() {
        let cli = Cli::try_parse_from(["bitelock", "init"]).unwrap();
        match cli.command {
            Commands::Init(args) => {
                assert_eq!(args.agents, "all");
                assert!(!args.dry_run);
                assert!(!args.allow_non_git);
            }
            _ => panic!("expected Init command"),
        }
    }

    #[test]
    fn parse_gate_defaults_to_staged_text() {
        let cli = Cli::try_parse_from(["bitelock", "gate"]).unwrap();
        match cli.command {
            Commands::Gate(args) => {
                assert!(!args.staged);
                assert!(!args.working);
                assert_eq!(args.effective_targets(), (true, false));
                assert_eq!(args.format, OutputFormat::Text);
            }
            _ => panic!("expected Gate command"),
        }
    }

    #[test]
    fn parse_gate_working_json() {
        let cli = Cli::try_parse_from(["bitelock", "gate", "--working", "--format", "json"]).unwrap();
        match cli.command {
            Commands::Gate(args) => {
                assert_eq!(args.effective_targets(), (false, true));
                assert_eq!(args.format, OutputFormat::Json);
            }
            _ => panic!("expected Gate command"),
        }
    }

    #[test]
    fn parse_promote_all_required_flags() {
        let cli = Cli::try_parse_from([
            "bitelock",
            "promote",
            "--id",
            "no-dbg",
            "--glob",
            "src/**/*.rs",
            "--regex",
            "dbg!\\(",
            "--reason",
            "Debug macro left in code",
            "--fix-hint",
            "Remove dbg!() before commit",
        ])
        .unwrap();
        match cli.command {
            Commands::Promote(args) => {
                assert_eq!(args.id, "no-dbg");
                assert_eq!(args.glob, "src/**/*.rs");
                assert_eq!(args.regex, "dbg!\\(");
            }
            _ => panic!("expected Promote command"),
        }
    }

    #[test]
    fn parse_scout_and_dispatch_flags() {
        let scout = Cli::try_parse_from(["bitelock", "scout", "src/sub"]).unwrap();
        match scout.command {
            Commands::Scout(args) => assert_eq!(args.path, PathBuf::from("src/sub")),
            _ => panic!("expected Scout command"),
        }

        let dispatch = Cli::try_parse_from([
            "bitelock",
            "dispatch",
            "--dry-run",
            "--worker",
            "local-w",
            "--map",
            "T01=w1,T02=w2",
        ])
        .unwrap();
        match dispatch.command {
            Commands::Dispatch(args) => {
                assert!(args.dry_run);
                assert_eq!(args.worker.as_deref(), Some("local-w"));
                assert_eq!(args.map, vec!["T01=w1,T02=w2"]);
            }
            _ => panic!("expected Dispatch command"),
        }

        let merge_all = Cli::try_parse_from(["bitelock", "merge", "--all"]).unwrap();
        match merge_all.command {
            Commands::Merge(args) => {
                assert!(args.all);
                assert!(args.task.is_none());
            }
            _ => panic!("expected Merge command"),
        }

        let merge_task = Cli::try_parse_from(["bitelock", "merge", "--task", "T01"]).unwrap();
        match merge_task.command {
            Commands::Merge(args) => {
                assert!(!args.all);
                assert_eq!(args.task.as_deref(), Some("T01"));
            }
            _ => panic!("expected Merge command"),
        }
    }
}
