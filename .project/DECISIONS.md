# Decision & Rule-Demotion Log

- **2026-12-01 (Architecture):** Use `std::process::Command::new("git")` with `String::from_utf8_lossy` instead of `git2` to stay C-toolchain-free and Windows GBK-safe.
- **2026-12-01 (Architecture):** Normalize all file paths to POSIX `/` and strip leading `./` before `globset` matching to prevent Windows backslash bypasses.
- **2026-12-01 (Orchestration):** Split v0.1 into 4 user-confirmed stages (`Stage 1: T01`, `Stage 2: T02-T04`, `Stage 3: T05 + TIER_AUDIT`, `Stage 4: T06-T07 -> Gate B`) to bound per-run quota and keep single cold-start Pro audit at Stage 3.
