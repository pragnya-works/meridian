# macOS packaging

On a Mac with Rust and the Xcode Command Line Tools, build both architectures and smoke-test the DMG:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
MACOSX_DEPLOYMENT_TARGET=13.0 cargo build --release --locked -p meridian-cli \
  --bin meridian --target-dir target --target aarch64-apple-darwin --target x86_64-apple-darwin
bash scripts/package-macos.sh
bash tests/macos-dmg.sh target/macos/Meridian-macOS-universal.dmg
```

Append `arm64 x86_64` to the smoke-test command to run both slices on an Apple Silicon Mac with Rosetta. For signed distribution, set `MACOS_SIGNING_IDENTITY` when packaging, submit the DMG with `xcrun notarytool`, and staple the accepted ticket.

The [Codemagic workflow](../codemagic.yaml) builds previews on qualifying pushes to `main`. Configure `MERIDIAN_RELEASE_TOKEN` as a secret in the `meridian_github_release` group. Use a token scoped to this repository with Contents write and Actions read permissions. The [publisher](../scripts/publish-macos-preview.sh) waits for GitHub CI on the same commit before publishing. Manual builds produce artifacts without publishing.

With the DMG and checksum in the same directory, verify a download with `shasum -a 256 -c Meridian-macOS-universal.dmg.sha256`.
