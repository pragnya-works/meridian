<div align="center">
  <img src="crates/meridian-ui/assets/app-icon.png" width="80" alt="Meridian app icon">

  <h1>Meridian</h1>

  <p><strong>One place for your coding agents.</strong></p>

  <p>
    <a href="https://getmeridian-app.com/download/macos">Download for macOS</a> ·
    <a href="https://github.com/shubho0908/meridian/releases">GitHub Releases</a> ·
    <a href="https://getmeridian-app.com/setup/">Setup guide</a> ·
    <a href="https://getmeridian-app.com/changelog/">Changelog</a>
  </p>

  <img src=".github/readme/hero.webp" alt="Meridian desktop app with many agent threads, a payment bug fix in progress, a queued follow-up, changed files, and pull request actions">
</div>

Meridian is a local-first desktop workspace for coding agents. It is extremely lightweight, quick to open, and convenient to work with. Keep it beside your editor for the small, constant back-and-forth of real agent work.

Run Codex, Claude Code, OpenCode, and other supported agents in persistent threads on the machine that holds your code. Watch a run as it thinks and edits, answer questions in place, approve the actions that matter, and queue what should happen next. When the turn is finished, review the changes, commit the result, push the branch, and open a pull request without breaking your flow.

Thread history is saved locally in SQLite. A thread can use its own Git worktree, so parallel agent runs do not have to fight over one checkout.

## Everything in one workspace

- **Persistent threads.** Leave a conversation and pick it up later with its history intact.
- **Branch a conversation.** Try another approach from any finished reply, or edit an earlier message, without losing the original.
- **Agents side by side.** Keep separate agent threads moving across the same workspace.
- **The whole run, visible.** Responses, reasoning, tool calls, commands, and file edits as they happen.
- **Control without friction.** Approve the actions that matter, or choose how much freedom the agent has.
- **Conversation that keeps moving.** Answer questions in place and queue the next instruction while work continues.
- **Find anything.** Press ⌘K to search threads and what was said in them, or to run an action.
- **Room for parallel work.** Give a thread its own Git worktree instead of sharing one checkout.
- **Review and ship.** Inspect turn, uncommitted, and branch diffs, then commit, push, and open a pull request.
- **Custom model endpoints.** Connect compatible OpenAI or Anthropic endpoints through OpenCode 2.x.
- **More than one way to run.** Use the desktop app, the standalone server, or MCP.

## Install

### macOS app

[Download Meridian for macOS](https://getmeridian-app.com/download/macos) or choose `Meridian-macOS-universal.dmg` from [GitHub Releases](https://github.com/shubho0908/meridian/releases), then drag Meridian into Applications.

The universal build supports Apple Silicon and Intel Macs running macOS 13 or later. Preview builds are not notarized.

Install and sign in to your agent's CLI separately. In Meridian, add a project folder, select an agent, and start a thread.

### From source

Meridian requires Rust 1.95 or newer.

```sh
git clone https://github.com/shubho0908/meridian.git
cd meridian
cargo run -p meridian-cli -- ui
```

## Supported agents

Meridian works with the agent CLIs already on your machine. It detects Codex, Claude Code, OpenCode, Grok Build, Kiro, Devin, Factory Droid, Gemini CLI, Qwen Code, Kilo Code, Goose, and Auggie. Claude Code is connected through the Claude Agent ACP bridge.

Open **Settings**, choose **Agents**, and turn on the agents you want to use. To check what Meridian can find on your machine, run:

```sh
cargo run -p meridian-cli -- doctor
```

## Documentation

- [Setup guide](https://getmeridian-app.com/setup/)
- [Host configuration](docs/configuration.md)
- [macOS packaging](docs/macos-packaging.md)
- [Development rules](AGENTS.md)

## Credits

- The [command palette](docs/configuration.md#search-and-the-command-palette) follows the one in [T3 Code](https://github.com/pingdotgg/t3code) by T3 Tools (MIT).
- [Sub-agents that Meridian runs](docs/configuration.md#sub-agents-that-meridian-runs) follow T3 Code's way of offering delegation to any agent: an MCP server handed to each one, with tools to start, check and stop tasks.
- The desktop's pixel-grid loaders and shimmering status text are adapted from [Beautiful UI](https://beautifului.dev)'s Loading State (MIT, Copyright (c) Shane Levine).

## License

Meridian is available under the [MIT license](LICENSE).
