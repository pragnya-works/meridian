# Meridian agent notes

## Prime directive

Build the correct end state, not the smallest patch that appears to work. Quality is a hard constraint, not a cleanup task. Do not trade correctness, reliability, security, test fidelity, or maintainability for speed.

A change is not done because it compiles. It is done only when the implementation is complete, the relevant real boundaries are tested, the quality gates pass without weakening them, the evidence is reported honestly, and no unrelated behavior changed.

When rules conflict, protect things in this order: user data and secrets, security, correctness, reliability, compatibility, maintainability, performance, then elegance. If two higher-priority rules conflict, stop and ask.

## Enforcement hierarchy

This file is policy. It is not proof. A rule written here is weaker than a rule enforced by code. When an invariant matters, prefer enforcement in this order:

1. Make invalid states impossible through types, schemas, APIs, or data structure design.
2. Make the safe call the obvious call at the public seam.
3. Add or strengthen an executable guard, test, fuzz target, or CI check.
4. Use code review and documentation for judgment calls that cannot be mechanical.

Do not rely on future agents remembering a hidden convention when the seam can enforce it. Do not add comments as a substitute for removing a footgun. Do not fix only the named call site when the seam itself invites misuse.

## Hard quality ratchets

Treat the committed quality baselines and executable guards as hard floors:

- `rustdoctor-baseline.json`
- `coverage-baseline.json`
- `binary-size-baseline.json`
- `dependency-duplicates-baseline.json`
- `scripts/check-architecture.py`
- `deny.toml`
- `clippy.toml`

Do not lower, rewrite, delete, or bypass a baseline to make a failing change pass. Do not widen an allowlist, ignore an advisory, suppress a lint, weaken an assertion, remove a test, reduce input coverage, add a retry, increase a timeout, or raise a deadline merely to force a green result. A failing gate is information. Fix the root cause or stop and ask.

A deliberate baseline or policy change must be small, separate, evidence-backed, and explicitly called out in the commit or pull request. The reason must explain why the new baseline is correct, not merely why the old one was inconvenient.

Do not game metrics. Do not move code to hide it from a checker, delete assertions to improve pass rates, mark tests ignored without approval, suppress broad rule groups, or optimize the score instead of fixing the underlying problem. Health metrics are signals, not targets to manipulate.

## Engineering standard

### Architecture and seams

- `meridian-core` stays pure. Command decisions must not perform I/O.
- Side effects go through durable outbox intents and workers.
- Provider behavior belongs behind adapters. Orchestration reads capabilities, not provider names.
- Transport handlers decode input, call one service, and map errors. No domain logic in handlers.
- Raw command output streams through a bounded live channel, not the event log.
- Keep I/O at the edges. Do not leak provider names, transport details, storage details, or UI concerns across architectural boundaries.
- Keep every code file at 500 lines or fewer. The architecture guard refuses a longer one. Split by responsibility before a file gets there.
- Write no comments, doc comments included. Names, types and structure carry the meaning. Only what tooling needs stays: shebangs, lint directives, and the `// SAFETY:` notes that Clippy requires.
- Do not create god objects, grab-bag modules, or copy-pasted near-duplicates. Reuse an existing service or abstraction when one exists, but do not invent an abstraction for one caller.
- Put invariants at the seam that owns them. Search real callers before preserving compatibility. Delete dead compatibility paths instead of maintaining parallel meanings.

### Correctness and user data

- Protect local conversation history, workspace files, Git state, credentials, and update artifacts above convenience.
- Persistent-format and database changes need migration, corruption, empty-state, and rollback thinking. Do not guess at destructive migrations.
- Concurrent work must have explicit ownership, cancellation, bounded queues, bounded retries, and cleanup of child processes.
- Do not add new blocking filesystem, process, network, or database calls inside async execution. Use async-native APIs or explicitly bounded blocking workers.
- Do not add global mutable state, hidden singletons, unbounded fan-out, or uncontrolled background work.

### Test fidelity

- When a feature crosses process, network, persistence, or UI boundaries, add an end-to-end or integration test that drives the real boundary. Unit tests may complement that proof, but they do not replace it.
- Do not use sleeps or polling loops in tests. Wait on explicit events, channels, or state queries with a bounded deadline.
- Do not make a test flaky and then hide the flake with retries.
- Wait at least 60 seconds for something that must happen. CI runners are several times slower than a development Mac, and a short deadline there reports a slow machine as a broken product. `scripts/check-test-waits.py` refuses a shorter one. A wait that must expire asserts `.is_err()`.
- Do not reduce payload sizes, input diversity, concurrency, or boundary coverage unless the test still proves the same production requirement through at least one real path.
- Test exact boundaries when they matter: one byte under, exactly at, and one byte over a limit; empty and maximum valid inputs; duplicate and conflicting operations; retry behavior; persistence after restart; authentication failure; malformed input; and rollback after partial failure.
- Test failure paths as deliberately as success paths. A feature that cannot fail cleanly is not robust.
- A green test suite is evidence only when the tests still exercise the production behavior they claim to protect. If a test is changed, explain how the new version preserves or improves that proof.

### Dependencies and supply chain

- Do not add a dependency for something the standard library or an existing workspace dependency already does well.
- Every new dependency needs a concrete justification, an acceptable license, active maintenance, and a pinned version policy consistent with the workspace.
- Avoid new duplicate major versions. Do not introduce vulnerable, unmaintained, banned, or unnecessary transitive dependencies.
- The lockfile duplicate ratchet forbids new duplicate crates and additional versions of already duplicated crates. Existing duplicates may only decrease unless a deliberate baseline review approves otherwise.
- Exceptions must be narrow, dated, and justified. Broad or timeless exceptions are not acceptable.
- Run the supply-chain checks when changing dependencies. `cargo-deny`, `cargo-audit`, `cargo-machete`, and the duplicate-lockfile ratchet are not noise. Fix them or stop and ask before changing the policy.

### Security and privacy

- Never write secrets to logs, events, tests, fixtures, screenshots, or committed files.
- Validate untrusted input at the boundary.
- Do not build SQL or shell commands with uncontrolled string interpolation.
- Do not execute downloaded content without verification.
- Do not weaken authentication, authorization, path validation, update verification, or audit logging.
- Keep crash reports local unless the user explicitly chooses otherwise.

### Product performance and resource use

Meridian is a lightweight desktop product. Do not waste startup time, memory, CPU, disk, network, or binary size. Avoid unnecessary polling, repainting, recomputation, dependency graph growth, and duplicated large assets. Use explicit lifecycles and cleanup. Binary growth must be deliberate and within the committed ratchet.

### Scope and change shape

Infrastructure, quality, test, and refactoring work must not change product behavior unless the user explicitly asked for that behavior change. If behavior must change, isolate it in its own commit, state it plainly, and test the before-and-after behavior.

Do not settle for a narrow patch when the seam is wrong. Also do not use quality as permission for a speculative rewrite. The correct diff is the smallest complete change that fixes the root cause at the right layer and leaves no dead compatibility path behind.

## Health measurement scope

Rust Doctor measures the Rust workspace only. It does not measure TypeScript, Python, shell, workflow YAML, documentation quality, product usability, packaging correctness, or whether features actually work end to end. Do not call its score a whole-repository or whole-product score.

Coverage measures executed lines, not correctness. Mutation testing measures whether tests catch selected injected faults, not whether every feature works. CI passing means the configured automated evidence passed. It does not prove real external providers, manual desktop behavior, signing, installation, or updates.

When this constitution was added on 2026-12-10, the full Rust workspace scored 75/100 with zero errors. Known debt included structural complexity, blocking calls in async contexts, duplicate major dependency versions, and unmaintained transitive dependencies. Existing debt is not permission to add more. The committed baselines and their checker scripts are authoritative, not this historical paragraph.

The Rust Doctor baseline records the score, dimension scores, and per-rule diagnostic occurrence counts. Existing findings may decrease or disappear, but their counts must not increase and new rule findings must not appear without a deliberate baseline review. This makes the existing debt visible without letting it multiply behind an unchanged score.

For significant structural or dependency work, capture a Rust Doctor before report before editing and an after report when finished, using the pinned version in `.github/workflows/rustdoctor.yml`. Do not regress the score, dimensions, or per-rule diagnostic counts. Do not introduce avoidable production findings. If a new diagnostic is unavoidable, explain why and choose the narrowest justified suppression rather than hiding a broad class of findings.

## Validation matrix

Use the strongest applicable proof for every changed surface. If a surface is not listed, choose the closest stronger row and disclose what remains unverified.

| Changed surface | Required targeted proof | Required broader proof |
|---|---|---|
| Rust production or test code | `cargo fmt --all --check`, `python3 scripts/check-architecture.py`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` | CI nextest/llvm-cov coverage and doctests before merge |
| Test timing, coverage, websocket, or persistence behavior | The exact nextest/llvm-cov CI path for the affected crate or test | Full remote CI before merge |
| `meridian-core` orchestration behavior | Focused unit/integration proof plus workspace checks | Diff-scoped `cargo-mutants` on the pull request |
| Dependency or manifest changes | Pinned `cargo-deny`, `cargo-audit`, and `cargo-machete` from `scripts/supply-chain-tools.env`, plus `python3 scripts/check-duplicate-dependencies.py` | Supply-chain CI |
| Update manifest parsing, signature, or verification | Focused tests for valid, malformed, tampered, and boundary inputs | Weekly update-manifest fuzzing after merge; explain if the fuzz target itself must change |
| Release, packaging, license, or binary changes | Relevant packaging script tests and artifact inspection when the platform is available | Binary-size, license, attribution, and DMG/publish CI on `main` |
| Website or Cloudflare code | `(cd web && pnpm test)` | Cloudflare build/preview |
| Python guard or CI helper scripts | The matching `tests/*.py` unit test plus the real script | CI run that executes the script |
| GitHub workflow changes | Static review plus the closest executable script test | Inspect the real GitHub Actions result; never assume YAML is correct |
| Documentation or governance only | `git diff --check` and factual review of every command/file reference | No code validation unless the documentation changes required commands |

Local validation is preferred, but remote CI is authoritative for expensive full-matrix evidence. If hardware, time, credentials, or platform access prevent complete local validation, say so plainly. Never present partial validation as complete.

## Stop conditions

Stop and ask instead of shipping when the only available path forward is to weaken a gate, hide a failure, bypass review, commit a secret, weaken security or privacy, change product behavior outside the requested scope, or guess at a migration or destructive operation. Do not patch around a problem you do not understand. Reproduce it, isolate the cause, and fix that cause.

Do not silently expand scope. If the correct fix requires a large refactor, dependency migration, protocol change, database migration, or product behavior change, surface that cost before doing it.

## Required final report

Every completed task must report:

- what changed and what intentionally did not change
- exact verification commands and results
- whether validation was local, remote, manual, automated, or absent
- skipped tests and unverified surfaces
- quality-gate impact for every touched gate, or an explicit statement that a gate is unaffected and why
- any intentional baseline, policy, dependency, compatibility, or behavior change, with the reason

“Passed”, “tested”, or “done” without that evidence is not an acceptable final report. Do not claim “no regression”, “fully tested”, or “end-to-end validated” unless the evidence supports those exact words.

## Toolchain

`rust-toolchain.toml` pins the exact Rust release that local builds and the GitHub Actions checks and DMG builds all use, so a new stable compiler or clippy lint cannot break `main` by itself. Upgrade on purpose in one commit: change `channel` there, raise `rust-version` in `Cargo.toml` and the version in `README.md` to match, fix what the new clippy reports, and run the checks above.

## CI runners

macOS arm64 runners are scarce and sometimes never come online; GitHub then cancels the job after 15 minutes with zero steps. Keep jobs that do not need macOS on Linux, build both architectures and the DMG in the one `macos-package` job so a release needs as few macOS runners as possible, and leave recovery to `ci-followup.yml`, which keeps re-running only jobs with the "not acquired by Runner" annotation until one gets a machine. Every macOS job asks for an Intel Mac first and an Apple Silicon Mac on even attempts, and `main` saves the Rust checks' cache from the Intel run. The DMG smoke test runs only the slices its Mac can execute, so an Intel attempt does not run the arm64 app; `tests/retry-starved-ci.py` holds every macOS workflow to this. Check a slow job's steps and annotations (`gh api repos/shubho0908/meridian/check-runs/<job-id>/annotations`) before treating it as a build problem.

Actions caches stay under half of GitHub's 10 GB repository limit. Only `main` saves them, and `ci-followup.yml` runs `scripts/prune-ci-caches.py` after every `ci` run to keep the newest cache per key family and at most 2.5 GB in total. End every new cache key in its content hashes, save from `main` only, and fetch a dependency cache only in steps that compile.

## Git workflow for this project

Use a branch and pull request for substantial, risky, user-visible, multi-agent, or reviewable work. Small direct commits on `main` are allowed only when the user explicitly instructs that for the task. Never interpret speed, confidence, or a green local run as permission to bypass review. When a task already has a branch or pull request, finish the work there instead of mixing it into another branch. Never force-push `main`.

## Linear and pull requests

Work is tracked in the Meridian Linear project (team prefix `PRA`). Every pull request links its ticket by appending the identifier in parentheses at the end of the title — `feat: … (PRA-47)` — and stating `Fulfills **PRA-47**.` at the top of the summary, matching the convention in `pragnya-works/Edward`. Linear's GitHub integration attaches the PR from the title; no Linear URL goes in the body. To find the ticket for a branch without a Linear API key, read the public snapshot at `https://getmeridian-app.com/api/changelog` and match the leaf issue titles to the PR's branch and scope.

## Desktop UI conventions

- Colors, radii and type come from `crates/meridian-ui/src/theme.rs`. Surfaces are one graphite ramp; primary actions are off-white (`PRIMARY`); the periwinkle `ACCENT` is only for focus, selection and live work.
- Icons are white SVGs so `tint` works: Phosphor bold in `crates/meridian-ui/assets/phosphor`, Lucide in `assets/lucide` for agents, and original 1.75-stroke outlines on a 24px grid in `assets/meridian` for the composer access, plan and worktree glyphs. Add new ones to `widgets::Icon`; the raster test checks every icon.
- Spacing sits on a 4px grid. Rows are 32px, and tool calls, reasoning and live status share the timeline rail in `timeline.rs`.
- Tool output, diffs and code blocks sit on a borderless `timeline/sheet.rs` panel or its fill, never a bordered or black box. Long output folds in place through `Fold`; it does not scroll inside the page.
- Looping animations repaint through `request_repaint_after`, never every frame.
- Scroll bars are hidden everywhere: `theme::install` sets an invisible scroll style, and `clippy.toml` forbids `ScrollArea::scroll_bar_visibility` and the stock `ScrollStyle` presets. Areas still scroll by wheel, drag and keyboard. The website hides them with a global rule in `web/styles/base.css`. `tests/shell/transcript.rs` and `web/tests/scrollbars.spec.ts` guard both.
