# Contributing to tend

Thank you for your interest in contributing!

## Development Without a GPU

You do not need an NVIDIA GPU or Linux container to work on the TUI, CLI, or policy state machine:

```bash
# Run interactive TUI with deterministic simulated telemetry
cargo run -- --mock

# Run the full test suite and strict lints
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

## Guidelines

- Keep dependencies minimal and binary size lean.
- Avoid introducing `systemd`, databases, or listening TCP ports.
- Any change to idle policy or container cgroup parsing should include deterministic unit tests in `tests/`.
- Use [Conventional Commits](https://www.conventionalcommits.org/) for commit messages (`feat:`, `fix:`, `docs:`, `refactor:`).
