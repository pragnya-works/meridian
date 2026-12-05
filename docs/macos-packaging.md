# macOS packaging

On a Mac with Rust, Python 3.10 or newer, and the Xcode Command Line Tools, build both architectures and smoke-test the DMG:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
python3 -m venv target/macos-tools
target/macos-tools/bin/python -m pip install -r scripts/macos-dmg/requirements.txt
MACOSX_DEPLOYMENT_TARGET=13.0 cargo build --release --locked -p meridian-cli \
  --bin meridian --target-dir target --target aarch64-apple-darwin --target x86_64-apple-darwin
bash scripts/package-macos.sh
bash tests/macos-dmg.sh target/macos/Meridian-macOS-universal.dmg
```

Append `arm64 x86_64` to the smoke-test command to run both slices on an Apple Silicon Mac with Rosetta. For signed distribution, set `MACOS_SIGNING_IDENTITY` when packaging, submit the DMG with `xcrun notarytool`, and staple the accepted ticket.

Edit the Finder background and icon positions together in [scripts/macos-dmg](../scripts/macos-dmg). Open the finished DMG in Finder to review the layout.

The [Codemagic workflow](../codemagic.yaml) builds previews on qualifying pushes to `main`. Configure `MERIDIAN_RELEASE_TOKEN` as a secret in the `meridian_github_release` group. Use a token scoped to this repository with Contents write and Actions read permissions. The [publisher](../scripts/publish-macos-preview.sh) waits for GitHub CI on the same commit before publishing. Manual builds produce artifacts without publishing.

After the GitHub release is published, the [R2 publisher](../scripts/publish-macos-r2.sh) uploads the same DMG to the `meridian-downloads` R2 bucket, reads it back to check its SHA-256, then moves `macos/latest.json` forward. The landing page serves downloads from that bucket, so it never needs a GitHub credential. Add `MERIDIAN_R2_TOKEN` to the same group: a Cloudflare API token with **Workers R2 Storage: Edit** on this account. Re-running an older build re-uploads its DMG but never moves the pointer back. To backfill a release by hand, sign in with `npx wrangler login` and run `scripts/publish-macos-r2.sh <dmg> <tag> <build>`.

With the DMG and checksum in the same directory, verify a download with `shasum -a 256 -c Meridian-macOS-universal.dmg.sha256`.
