# Contributing to Meridian

Thanks for your interest in Meridian. The project is young and its architecture is deliberate, so a little coordination up front saves everyone time.

## Before you start

- **Open an issue first for anything larger than a small fix.** Describe the problem and the change you have in mind, so we can agree on the approach before you write code.
- Small, self-contained fixes (typos, a clear bug with a test) can go straight to a pull request.
- Security problems do not belong in public issues. Use [GitHub private vulnerability reporting](https://github.com/shubho0908/meridian/security/advisories/new) instead.

## Build and run

Meridian is a Rust workspace. The exact toolchain is pinned in `rust-toolchain.toml`, and `rustup` installs it automatically.

```sh
git clone https://github.com/shubho0908/meridian.git
cd meridian
cargo run -p meridian-cli -- ui
```

The website and Cloudflare worker live in `web/` and use `pnpm`.

## Checks your change must pass

For any Rust change, run these from the repository root:

```sh
cargo fmt --all --check
python3 scripts/check-architecture.py
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

For website changes, run `(cd web && pnpm test)`.

If you change dependencies, also run `cargo-deny`, `cargo-audit` and `cargo-machete` at the versions pinned in `scripts/supply-chain-tools.env`, and `python3 scripts/check-duplicate-dependencies.py`.

CI runs the full set, including coverage and binary-size checks.

## Quality gates are not negotiable

The committed baselines (`rustdoctor-baseline.json`, `coverage-baseline.json`, `binary-size-baseline.json`, `dependency-duplicates-baseline.json`), `scripts/check-architecture.py`, `deny.toml` and `clippy.toml` are hard floors. Do not lower a baseline, suppress a lint, weaken a test or add a retry to get a pull request green. If a gate fails, fix the cause. If you believe a gate itself is wrong, open an issue and explain why.

## Architecture rules

- `meridian-core` stays pure: command decisions do no I/O. Side effects go through outbox intents and workers.
- Provider-specific behavior belongs behind adapters. Orchestration reads capabilities, not provider names.
- Transport handlers decode input, call one service and map errors. They contain no domain logic.
- Do not add to a file over 2,000 lines. Split it first.
- Tests that cross a process, network, persistence or UI boundary should drive the real boundary. Do not use sleeps or polling loops in tests.

[`AGENTS.md`](AGENTS.md) is the full version of these rules, including the validation matrix for other kinds of change.

## Pull requests

- Keep each pull request to one change. Keep refactors and behavior changes in separate pull requests.
- Use a short, conventional title such as `fix: keep the conversation when an agent session is lost`.
- Say what you changed, how you verified it, and what you did not verify.
- Maintainers link pull requests to their Linear ticket (`PRA-xx`) when merging. You do not need a Linear account.

## License

By contributing, you agree that your contribution is licensed under the [MIT license](LICENSE).
