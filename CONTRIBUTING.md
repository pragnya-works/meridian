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

Closing an agent session kills its process. When a test does that while the agent is writing its coverage file, the file is left incomplete. CI skips such a file with a warning, as `--failure-mode all` asks, and the coverage floor still applies to the rest.

## Quality gates are not negotiable

The committed baselines (`rustdoctor-baseline.json`, `coverage-baseline.json`, `binary-size-baseline.json`, `dependency-duplicates-baseline.json`), `scripts/check-architecture.py`, `deny.toml` and `clippy.toml` are hard floors. Do not lower a baseline, suppress a lint, weaken a test or add a retry to get a pull request green. If a gate fails, fix the cause. If you believe a gate itself is wrong, open an issue and explain why.

### Security advisories

The advisory database changes on its own, so each check asks one question and blocks only what the answer concerns. [`scripts/check-advisories.py`](scripts/check-advisories.py) runs all but the full daily scan.

| Check | Question | What it blocks |
|---|---|---|
| `supply-chain` in `ci` | Does this change add an advisory, on any platform? | The change |
| `release-advisories` in `ci` | Does the `meridian` binary we ship have an advisory? | The release |
| `supply-chain`, daily | Is there an advisory on any platform, an unused ignore, or an exception past its review date? | Nothing; a failed run is the alert |

`targets` in `about.toml` is the list of shipped platforms. Add a platform there when it starts to ship, or its advisories will not hold a release. If the database cannot be reached or there is no earlier commit to compare with, the check fails rather than passes.

### Reviewed exceptions

Each exception is narrow, dated and reviewed, and an ignored advisory needs a `Review by` date. `deny.toml` records its own reasons; the other policy files have no field for one, so they are listed here.

| Exception | Where | Reason |
|---|---|---|
| `RUSTSEC-2026-0543` (chrono) | `.cargo/audit.toml`, `deny.toml` | Recorded 2026-12-09. Unmaintained, no known vulnerability in the API Meridian uses, and no fixed release. Moving to `jiff` is a deliberate future project. Review by 2027-03-09. |
| `RUSTSEC-2026-0370`, `RUSTSEC-2026-0371`, `RUSTSEC-2026-0372` (zvariant, zbus_names) | `.cargo/audit.toml` | Recorded 2026-12-09. They enter only through the Linux clipboard portal used by `arboard` and `rfd`, are not in the macOS release, and have no fixed release. Review by 2027-03-09. |
| Sort mutations in `ThreadState::apply` | `.cargo/mutants.toml` | Turn items are already sorted by ordinal, so the mutations only add a redundant sort. |
| `+ 1` to `* 1` in `derive_title` | `.cargo/mutants.toml` | The result is identical. |

`cargo-machete` stays on 0.9.1 because 0.10 needs unstable standard library APIs on Rust 1.95.

## Architecture rules

- `meridian-core` stays pure: command decisions do no I/O. Side effects go through outbox intents and workers.
- Provider-specific behavior belongs behind adapters. Orchestration reads capabilities, not provider names.
- Transport handlers decode input, call one service and map errors. They contain no domain logic.
- Keep every code file at 500 lines or fewer. The architecture guard refuses a longer one.
- Write no comments. Names, types and structure carry the meaning; only shebangs, lint directives and `// SAFETY:` notes stay.
- Tests that cross a process, network, persistence or UI boundary should drive the real boundary. Do not use sleeps or polling loops in tests.

[`AGENTS.md`](AGENTS.md) is the full version of these rules, including the validation matrix for other kinds of change.

## Pull requests

- Keep each pull request to one change. Keep refactors and behavior changes in separate pull requests.
- Use a short, conventional title such as `fix: keep the conversation when an agent session is lost`.
- Say what you changed, how you verified it, and what you did not verify.
- Maintainers link pull requests to their Linear ticket (`PRA-xx`) when merging. You do not need a Linear account.

## License

By contributing, you agree that your contribution is licensed under the [MIT license](LICENSE).
