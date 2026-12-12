# Working on OxiTone

## Process
- Work in a feature branch off `develop` (`feature/<topic>`, `fix/<topic>`). Never commit to `main`, and don't push to `develop` directly.
- When the work is done, open a PR into `develop`. CI (`check`: fmt, clippy `-D warnings`, tests on debian:sid) must pass. The user merges it, with squash or rebase.
- At milestones the user merges `develop` into `main` (merge commit) and runs the Release workflow; see `docs/releasing.md`. Don't start releases or touch `main`.
- Commit in small, logical commits.

## Before pushing
```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Conventions
- Record decisions in `docs/decisions.md` (decision, alternatives, reason). Keep `docs/plan.md`, `docs/architecture.md` and `docs/performance.md` current.
- The audio thread never allocates, locks, logs or makes system calls. Nothing polls or uses timers; everything is event-driven.
- Code comments are short and objective, explaining only decisions that came from learnings about this use case.
