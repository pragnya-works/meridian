# macOS packaging

On a Mac with Rust, Python 3.10 or newer, and the Xcode Command Line Tools, build both architectures and smoke-test the DMG:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
python3 -m venv artifacts/macos-tools
artifacts/macos-tools/bin/python -m pip install -r scripts/macos-dmg/requirements.txt
MACOSX_DEPLOYMENT_TARGET=13.0 cargo build --release --locked -p meridian-cli \
  --bin meridian --target-dir target --target aarch64-apple-darwin --target x86_64-apple-darwin
bash scripts/package-macos.sh
bash tests/macos-dmg.sh target/macos/Meridian-macOS-universal.dmg
```

Append `arm64 x86_64` to the smoke-test command to run both slices on an Apple Silicon Mac with Rosetta. For signed distribution, set `MACOS_SIGNING_IDENTITY` when packaging, submit the DMG with `xcrun notarytool`, and staple the accepted ticket.

Edit the Finder background and icon positions together in [scripts/macos-dmg](../scripts/macos-dmg). Open the finished DMG in Finder to review the layout.

The [ci workflow](../.github/workflows/ci.yml) builds previews on pushes to `main` that change desktop, packaging or publishing inputs. [CI routing](../scripts/ci-plan.py) compares both sides of moves and deletions. Changes to packaging inputs also exercise both builds and DMG verification on pull requests without publishing or saving caches. The required `rust` check verifies every selected job, including the Worker and browser suite on web changes. The two `macos-binary` jobs compile one architecture each in parallel, cache that binary by the exact hash of its inputs, and hand both slices to the `dmg` job. The `dmg` job packages and smoke-tests the universal binary while the Rust checks run in parallel, then caches the verified DMG for that commit so reruns reuse it. The `publish` job releases the commit only after those checks pass, using the workflow's own `GITHUB_TOKEN` with Contents write. It runs on Linux because nothing in it needs macOS.

macOS arm64 runners are the scarce resource. GitHub sometimes assigns a job a machine that never comes online, requeues it twice and cancels it 15 minutes after queueing with no step run and the annotation "The job was not acquired by Runner of type hosted even after multiple attempts" ([actions/runner-images#15291](https://github.com/actions/runner-images/issues/15291)). The account also runs at most five macOS jobs at once. So a newer push cancels the older run's macOS jobs, and the [ci-followup workflow](../.github/workflows/ci-followup.yml) re-runs the failed jobs of a run when every failure is that starvation, up to four attempts and only while no newer run supersedes it. On `main`, only a newer desktop build supersedes release recovery. A job that ran and failed is never retried. Workflow actions are pinned to full commit hashes, with the release tag in a trailing comment, because `publish` holds the update signing key; bump them on purpose by resolving the new tag's commit. The build number is `main`'s commit count, so it moves forward on every push no matter which machine recomputes it. Manual `workflow_dispatch` runs produce artifacts without publishing.

Only `main` saves Actions caches; a pull request restores `main`'s and rebuilds only the dependencies it changed. After every `ci` run, ci-followup runs the [cache pruner](../scripts/prune-ci-caches.py) first. It groups caches by key with the trailing content hashes stripped and keeps the newest of each group on each live ref. It deletes everything on closed pull requests and deleted branches, then evicts the least recently used caches until the total is at most 2.5 GB, `main`'s last. Between runs the repository holds about 2 GB of its 10 GB limit, and even a run that changes every dependency stays under half of it. A new cache key must end in its content hashes for this grouping to work. If the pruner warns that it evicted a `main` cache, the jobs cache more than the budget allows; shrink what they save instead of raising it. Run `GH_REPO=shubho0908/meridian python3 scripts/prune-ci-caches.py --dry-run` to see what it would delete.

After the GitHub release is published, the [R2 publisher](../scripts/publish-macos-r2.sh) uploads the same DMG to the `meridian-downloads` R2 bucket, reads it back to check its SHA-256, then moves `macos/latest.json` forward. The landing page serves downloads from that bucket, so it never needs a GitHub credential. Once the pointer is correct, the publisher removes objects belonging to other preview tags; R2 keeps only the live download while GitHub Releases remains the archive. Cleanup also runs when a re-run does not move the pointer, so retrying a failed publish finishes any incomplete deletion. Store `MERIDIAN_R2_TOKEN` as a GitHub Actions secret on the repository: a Cloudflare API token with **Workers R2 Storage: Edit** on this account. Re-running an older build re-uploads its DMG but never moves the pointer back. To backfill a release by hand, export `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN`, then run `scripts/publish-macos-r2.sh <dmg> <tag> <build>`. Do not run manual publishes at the same time as another publish; the GitHub workflow already serializes automatic runs.

With the DMG and checksum in the same directory, verify a download with `shasum -a 256 -c Meridian-macOS-universal.dmg.sha256`.
