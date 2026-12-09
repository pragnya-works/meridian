# Meridian agent notes

## Verification

Run these before committing:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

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
