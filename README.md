# Meridian

Meridian is a desktop app for running coding agents in separate threads. It runs agents on the machine that hosts the workspace and saves conversations in SQLite.

## Get started

Download `Meridian-macOS-universal.dmg` from [GitHub Releases](https://github.com/shubho0908/meridian/releases) and drag Meridian into Applications. It runs on Apple Silicon and Intel Macs with macOS 13 or newer. Preview builds are not notarized.

Install and sign in to your agent's CLI separately. In Meridian, add a project folder, select an agent, and start a thread.

To run from source with Rust 1.95 or newer:

```sh
cargo run -p meridian-cli -- ui
```

## Supported agents

Meridian detects Codex, OpenCode, Kiro, Devin, Factory Droid, Gemini CLI, Qwen Code, Kilo Code, Goose, and Auggie when installed. Claude Code uses the Claude Agent ACP bridge. Open **Settings**, choose **Agents**, and turn one on. Meridian starts it with that agent’s own command. Run `cargo run -p meridian-cli -- doctor` to check what Meridian can find.

See [host configuration](docs/configuration.md) for custom agents and models, standalone server mode, and MCP.

## Development

Run `cargo test --workspace` to test locally. See [AGENTS.md](AGENTS.md) for all checks and repository rules, and [macOS packaging](docs/macos-packaging.md) for release builds.

[MIT license](LICENSE)
