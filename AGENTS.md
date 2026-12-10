# Meridian agent notes

## Engineering constitution

This file is the operating contract for every agent working in this repository. These rules are not suggestions. Quality is a hard constraint, not a cleanup task. Do not trade correctness, reliability, security, test fidelity, or maintainability for speed.

A change is not done because it compiles. It is done only when the implementation is complete, the relevant real boundaries are tested, the quality gates pass without weakening them, the evidence is reported honestly, and no unrelated behavior changed.

### Hard quality ratchets

Treat the committed quality baselines and executable guards as hard floors:

- `rustdoctor-baseline.json`
- `coverage-baseline.json`
- `binary-size-baseline.json`
- `scripts/check-architecture.py`
- `deny.toml`
- `clippy.toml`

Do not lower, rewrite, delete, or bypass a baseline to make a failing change pass. Do not widen an allowlist, ignore an advisory, suppress a lint, weaken an assertion, remove a test, reduce input coverage, add a retry, increase a timeout, or raise a deadline merely to force a green result. A failing gate is information. Fix the root cause or stop and ask.

A deliberate baseline or policy change must be small, separate, evidence-backed, and explicitly called out in the commit or pull request. The reason must explain why the new baseline is correct, not merely why the old one was inconvenient.

Do not game metrics. Do not move code to hide it from a checker, delete assertions to improve pass rates, mark tests ignored without approval, suppress broad rule groups, or optimize the score instead of fixing the underlying problem. Health metrics are signals, not targets to manipulate.

### Current health posture

Before changing architecture, dependencies, or large amounts of Rust code, inspect the current baselines. For significant structural or dependency work, capture a before report and an after report with the pinned Rust Doctor version used by `.github/workflows/rustdoctor.yml`. Do not regress the workspace score or introduce new Rust Doctor findings. If the tool reports an existing problem in touched code, fix it when it is in scope instead of carrying it forward.

When this constitution was added on 2026-12-10, the full Rust workspace scored 75/100 with zero errors. Treat that score as historical context, not as a permanent floor. The committed baseline files are authoritative. Coverage, mutation testing, architecture checks, supply-chain checks, binary-size checks, and the Rust Doctor trend exist so the codebase does not decay quietly.

### Test fidelity

When a feature crosses process, network, persistence, or UI boundaries, add an end-to-end or integration test that drives the real boundary. Unit tests may complement that proof, but they do not replace it.

Do not use sleeps or polling loops in tests. Wait on explicit events, channels, or state queries with a bounded deadline. Do not make a test flaky and then hide the flake with retries. Do not reduce payload sizes, input diversity, concurrency, or boundary coverage unless the test still proves the same production requirement through at least one real path.

Test exact boundaries when they matter: one byte under, exactly at, and one byte over a limit; empty and maximum valid inputs; duplicate and conflicting operations; retry behavior; persistence after restart; authentication failure; malformed input; and rollback after partial failure.

A green test suite is evidence only when the tests still exercise the production behavior they claim to protect. If a test is changed, explain how the new version preserves or improves that proof.

### Production behavior and regression control

Infrastructure, quality, test, and refactoring work must not change product behavior unless the user explicitly asked for that behavior change. If behavior must change, isolate it in its own commit, state it plainly, and test the before-and-after behavior.

Do not claim “no regression”, “fully tested”, or “end-to-end validated” unless the evidence supports those exact words. Report what was not tested. Report skipped tests. Distinguish automated integration coverage from manual desktop validation, real external provider access, packaging, signing, installation, and update verification.

### Complexity and architecture

Do not add to a file that is already too large. The architecture guard forbids growth in files over 2,000 lines. Split the file first. Even below that limit, do not create god objects, grab-bag modules, or copy-pasted near-duplicates. Reuse an existing service or abstraction when one exists, but do not invent an abstraction for one caller.

Keep domain decisions pure. Keep I/O at the edges. Keep transport handlers thin. Provider-specific behavior belongs in adapters. Do not leak provider names, transport details, storage details, or UI concerns across architectural boundaries.

Do not add new blocking filesystem, process, network, or database calls inside async execution. Use async-native APIs or explicitly bounded blocking workers. Do not add global mutable state, hidden singletons, unbounded queues, unbounded retries, or unbounded fan-out.

### Dependencies and supply chain

Do not add a dependency for something the standard library or an existing workspace dependency already does well. Every new dependency needs a concrete justification, an acceptable license, active maintenance, and a pinned version policy consistent with the workspace. Avoid new duplicate major versions. Do not introduce vulnerable, unmaintained, banned, or unnecessary transitive dependencies.

Run the supply-chain checks when changing dependencies. `cargo-deny`, `cargo-audit`, and `cargo-machete` findings are not noise. Fix them or stop and ask before changing the policy.

### Security and privacy

Never write secrets to logs, events, tests, fixtures, screenshots, or committed files. Validate untrusted input at the boundary. Do not build SQL or shell commands with uncontrolled string interpolation. Do not execute downloaded content without verification. Do not weaken authentication, authorization, path validation, update verification, or audit logging. Keep crash reports local unless the user explicitly chooses otherwise.

### Verification honesty

Use the repository checks required for the surfaces you changed. For Rust changes, the baseline commands are below. For website changes, run the relevant `web` build or test command. For CI/workflow changes, inspect the resulting GitHub Actions run. For release or packaging changes, validate the produced artifact when possible.

If hardware, time, credentials, or platform access prevent complete local validation, say so plainly. Use targeted local checks plus remote CI where appropriate, but never present partial validation as complete. The correct report names the exact commands, commit, pass/fail result, skipped coverage, and remaining unverified surface.

### Stop conditions

Stop and ask instead of shipping when the only available path forward is to weaken a gate, hide a failure, bypass review, commit a secret, weaken security or privacy, change product behavior outside the requested scope, or guess at a migration or destructive operation. Do not patch around a problem you do not understand. Reproduce it, isolate the cause, and fix that cause.

Do not silently expand scope. If the correct fix requires a large refactor, dependency migration, protocol change, database migration, or product behavior change, surface that cost before doing it.

### Required final report

Every completed task must report:

- what changed and what intentionally did not change
- exact verification commands and results
- whether validation was local, remote, manual, automated, or absent
- skipped tests and unverified surfaces
- quality-gate impact, including coverage, architecture, supply-chain, binary-size, and Rust Doctor impact when relevant
- any intentional baseline, policy, or behavior change, with the reason

“Passed”, “tested”, or “done” without that evidence is not an acceptable final report.

## Verification

Run these before committing Rust changes:

```sh
cargo fmt --all --check
python3 scripts/check-architecture.py
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

For dependency or manifest changes, also run the pinned `cargo-deny`, `cargo-audit`, and `cargo-machete` versions from `scripts/supply-chain-tools.env`. For website changes, run `(cd web && pnpm test)` when the dependencies are installed. For changes that affect test timing, coverage, or websocket/persistence boundaries, prefer the exact nextest/llvm-cov path used by CI over a weaker local approximation.

When a feature crosses process, network, persistence, or UI boundaries, add an end-to-end test under `tests/` or crate-level integration coverage that drives the real boundary. Do not use sleeps or polling loops in tests. Wait on explicit events, channels, or state queries with a bounded deadline.

## Toolchain

`rust-toolchain.toml` pins the exact Rust release that local builds and the GitHub Actions checks and DMG builds all use, so a new stable compiler or clippy lint cannot break `main` by itself. Upgrade on purpose in one commit: change `channel` there, raise `rust-version` in `Cargo.toml` and the version in `README.md` to match, fix what the new clippy reports, and run the checks above.

## CI runners

macOS arm64 runners are scarce and sometimes never come online; GitHub then cancels the job after 15 minutes with zero steps. Keep jobs that do not need macOS on Linux, keep the matrix `fail-fast: false`, and leave recovery to `ci-followup.yml`, which re-runs only jobs with the "not acquired by Runner" annotation. Check a slow job's steps and annotations (`gh api repos/shubho0908/meridian/check-runs/<job-id>/annotations`) before treating it as a build problem.

Actions caches stay under half of GitHub's 10 GB repository limit. Only `main` saves them, and `ci-followup.yml` runs `scripts/prune-ci-caches.py` after every `ci` run to keep the newest cache per key family and at most 2.5 GB in total. End every new cache key in its content hashes, save from `main` only, and fetch a dependency cache only in steps that compile.

## Architecture rules

- `meridian-core` stays pure. Command decisions must not perform I/O.
- Side effects go through durable outbox intents and workers.
- Provider behavior belongs behind adapters. Orchestration reads capabilities, not provider names.
- Transport handlers decode input, call one service, and map errors. No domain logic in handlers.
- Raw command output streams through a bounded live channel, not the event log.
- Never write secrets to logs, events, tests, fixtures, or committed files.

## Git workflow for this project

The user explicitly requested small commits directly on `main` for this repository. Verify before every push.

## Linear and pull requests

Work is tracked in the Meridian Linear project (team prefix `PRA`). Every pull request links its ticket by appending the identifier in parentheses at the end of the title — `feat: … (PRA-47)` — and stating `Fulfills **PRA-47**.` at the top of the summary, matching the convention in `pragnya-works/Edward`. Linear's GitHub integration attaches the PR from the title; no Linear URL goes in the body. To find the ticket for a branch without a Linear API key, read the public snapshot at `https://meridian.shubhojeet.me/api/changelog` and match the leaf issue titles to the PR's branch and scope.

## Desktop UI conventions

- Colors, radii and type come from `crates/meridian-ui/src/theme.rs`. Surfaces are one graphite ramp; primary actions are off-white (`PRIMARY`); the periwinkle `ACCENT` is only for focus, selection and live work.
- Icons are Phosphor bold SVGs in `crates/meridian-ui/assets/phosphor`, recolored white so `tint` works. Add new ones there and to `widgets::Icon`; the raster test checks every icon.
- Spacing sits on a 4px grid. Rows are 32px, and tool calls, reasoning and live status share the timeline rail in `timeline.rs`.
- Looping animations repaint through `request_repaint_after`, never every frame.
- Scroll bars are hidden everywhere: `theme::install` sets an invisible scroll style, and `clippy.toml` forbids `ScrollArea::scroll_bar_visibility` and the stock `ScrollStyle` presets. Areas still scroll by wheel, drag and keyboard. The website hides them with a global rule in `web/styles.css`. `tests/shell.rs` and `web/tests/scrollbars.spec.ts` guard both.
