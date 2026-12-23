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
packaging/notices.py check
```

## Conventions
- Record decisions in `docs/decisions.md` (decision, alternatives, reason). Keep `docs/plan.md`, `docs/architecture.md` and `docs/performance.md` current.
- The audio thread never allocates, locks, logs or makes system calls. Nothing polls or uses timers; everything is event-driven.
- A module begins with a few lines: what it is for, how it fits in, and its thread if that is not obvious. Types and functions that are not obvious get a sentence.
- Other code comments are short and objective, explaining only decisions that came from learnings about this use case. No comment repeats the code.
- What could not be tested says so where it stands: `UNTESTED:`, then what is done, known, unknown and left to do.
- A new direct dependency goes into `docs/Credits.md`, which `packaging/notices.py check` compares with the manifests in CI.
- No claim that a graphics card works unless somebody tested it (`TESTED` in `crates/oxitone-stems/src/cards.rs`).
