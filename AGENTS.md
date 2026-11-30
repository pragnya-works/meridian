# Meridian agent notes

## Verification

Run these before committing:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

When a feature crosses process, network, persistence, or UI boundaries, add an end-to-end test under `tests/` or crate-level integration coverage that drives the real boundary. Do not use sleeps or polling loops in tests. Wait on explicit events, channels, or state queries with a bounded deadline.

## Architecture rules

- `meridian-core` stays pure. Command decisions must not perform I/O.
- Side effects go through durable outbox intents and workers.
- Provider behavior belongs behind adapters. Orchestration reads capabilities, not provider names.
- Transport handlers decode input, call one service, and map errors. No domain logic in handlers.
- Raw command output streams through a bounded live channel, not the event log.
- Never write secrets to logs, events, tests, fixtures, or committed files.

## Git workflow for this project

The user explicitly requested small commits directly on `main` for this repository. Verify before every push.
