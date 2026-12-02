# Meridian

Meridian is a Rust-native control plane for coding agents. It runs agent processes on the machine that owns the workspace, keeps durable thread state in SQLite, and exposes local desktop, WebSocket, and MCP clients against the same orchestration runtime.

The project is independent and unaffiliated with T3 Tools, Inc. It uses ideas visible in public agent-orchestration systems, but the implementation is clean-room Rust.

## What it does

- Runs multiple coding agents in separate persistent threads.
- Streams assistant messages, reasoning, plans, tool calls, command output, approvals, and turn outcomes.
- Persists commands, events, projections, receipts, and side-effect intents in SQLite before executing effects.
- Optionally captures per-turn Git checkpoints and shows an expandable file-change summary only when there are changes to review.
- Uses hidden bare Git repositories under Meridian's data directory; checkpoints never write to the project's normal index, branch, or refs.
- Discovers installed agents, exposes provider capabilities to clients, and avoids provider-name branching in orchestration.
- Can also run as a stdio MCP server so other tools can orchestrate Meridian threads.

## Architecture

| Crate | Responsibility |
| --- | --- |
| `meridian-core` | Domain types, commands, events, pure orchestration decisions |
| `meridian-store` | SQLite event store, projections, command receipts, outbox rows |
| `meridian-acp` | ACP JSON-RPC clients over stdio |
| `meridian-mcp` | MCP client/server protocol support and Meridian's MCP server |
| `meridian-provider` | Provider adapter trait, agent catalog, process control, replay provider |
| `meridian-server` | Serialized runtime actor, effect workers, HTTP/WebSocket transport, auth |
| `meridian-ui` | Rust desktop GUI and client-side event model |
| `meridian-cli` | `meridian` command line entry point |
| `meridian-testkit` | Shared end-to-end test helpers (currently minimal) |

The important invariant is that `meridian-core` is pure. A client command is first turned into a deterministic orchestration decision. The store commits command receipt, events, projections, and outbox intents in one SQLite transaction. Provider launches, permission waiting, interruption, and checkpoint capture happen later in effect workers and report results back as new commands.

## Running

### Install on macOS

Open `Meridian-macOS-universal.dmg`, drag Meridian into **Applications**, then open it from there. The disk image contains a universal app for Apple Silicon and Intel Macs and requires macOS 13 or later. You don't need Rust, Cargo, or a separate Meridian server. Install and sign in to any agent CLI you want to use separately.

Download the DMG directly from the **Assets** section on [GitHub Releases](https://github.com/shubho0908/meridian/releases). You need access to the private repository.

Preview builds are not notarized by Apple, so Gatekeeper may block them on first open. Use preview builds only if you trust the source.

To update, quit Meridian and replace the old app in Applications with the new one. Your data stays in `~/.meridian` by default. Meridian does not update itself.

### Build from source

Building from source requires Rust 1.95 or newer. The desktop renderer uses system fonts for additional scripts and bundles [Noto Sans Bengali](https://github.com/google/fonts/tree/main/ofl/notosansbengali).

### Desktop app with an embedded server

```sh
cargo run -p meridian-cli -- ui
```

This starts a private loopback server in the same process and opens the desktop interface. The default data directory is platform-specific; pass one explicitly when testing:

```sh
cargo run -p meridian-cli -- ui --data-dir /tmp/meridian-data
```

### Standalone server

```sh
cargo run -p meridian-cli -- serve --bind 127.0.0.1:7373 --data-dir /tmp/meridian-data
```

The server prints its master auth token. A UI can connect to it with:

```sh
MERIDIAN_AUTH_TOKEN='<token>' cargo run -p meridian-cli -- ui --connect ws://127.0.0.1:7373
```

Use `serve` when several clients should share one runtime, or when the server should outlive the desktop window. Use plain `ui` for the normal local single-user path.

### Follow-up messages

While the agent works, press Enter or click **Queue message** to send a follow-up after the current turn finishes. Meridian saves queued prompts on the server and runs them in submission order within each thread. The queue appears above the composer, where you can cancel any prompt that has yet to start. Each new turn uses the thread settings in effect when it starts.

For Codex, click **Steer active turn** or press Cmd+Enter on macOS or Ctrl+Enter elsewhere to send your draft to the current turn. You can also steer a prompt that's already queued. If the turn has finished or cannot accept the input, the prompt goes through the regular queue. Meridian flags unconfirmed delivery so you can check the transcript before resending.

Stopping a turn, a turn failure, or recovering an interrupted turn after restart pauses any pending prompts. Click **Resume queue** to continue. Use one Meridian runtime per database. Multiple clients can connect to the same `serve` process.

### File attachments

Click **Attach files** in the desktop composer or drop files into the Meridian window. Remove any file from the draft before sending. You can send files with or without a message, including when starting a thread, queueing a follow-up, or steering an active turn.

To paste a screenshot or copied image, focus the composer and press Cmd+V on macOS or Ctrl+V elsewhere. If the source copies text alongside the image, use Cmd+Shift+V or Ctrl+Shift+V to paste the image instead. Meridian prepares it as a PNG. Pasted images are limited to 16 megapixels, 8,192 pixels on either side, and the same file size limits as other attachments.

Click an attachment in the draft, queue, or transcript to preview it. Use the arrow buttons or Left and Right to browse files in the same message, and Escape to close. The preview displays PNG, JPEG, GIF, WebP, BMP, TIFF, and ICO images, and excerpts of plain-text files. Animated images show their first frame. On macOS, PDFs display inline with separate page controls. Use **Fit width** for a larger, scrollable view. Quick Look can show previews for supported files such as Office documents and HEIC images. Files without a renderer show their type and size instead. **Save a copy** is available for every loaded file.

Attach up to 8 regular files, no more than 16 MiB per file or 20 MiB total. Meridian accepts PDFs, images, documents, code, archives, audio, and other non-video files. It rejects common video extensions and recognized video formats. It does not unpack archives or fetch links. Directories and symbolic links are not attachments.

Meridian copies the files when you send. The original files can change or disappear after the host accepts the message, without affecting a queued turn. The transcript shows file names. Codex and ACP agents that advertise image input can receive small PNG and JPEG files as images; other attachments are passed as readable files on the agent host. The agent must have tools that understand the file format.

Desktop uploads require a local connection or WebSocket TLS. Attachment bytes stay out of the event stream, but Meridian keeps them in the host database and materializes local copies for agents. The database allows up to 1 GiB of attachment data. Archiving a thread does not delete its files. Only attach files you are willing to share with the selected agent and its model provider.

### Agent questions

When a provider asks a structured question, Meridian shows an **Agent question** card above the composer. Choose an option, select multiple options when offered, or type a custom answer when the question allows it. For several questions, use **Back** and **Next**, then **Send answers**. **Skip request** answers without supplying any choices. A card answers the current turn directly; it does not send a chat message or approve a tool.

- **Codex:** Select **Plan** before sending a prompt such as “Use your structured question tool to ask which database I want.” Codex controls whether the tool is also available in Default mode. Meridian handles native [`requestUserInput`](https://developers.openai.com/codex/app-server#toolrequestuserinput) requests in either mode.
- **Claude Code:** Use a current [Claude Agent ACP bridge](https://github.com/agentclientprotocol/claude-agent-acp) that exposes [`AskUserQuestion`](https://code.claude.com/docs/en/agent-sdk/user-input#handle-clarifying-questions) through ACP form elicitation. Other ACP agents can use the same card for text, choices, and yes/no fields. The card does not handle URL elicitations or arbitrary JSON Schema forms. A question asked in ordinary chat text stays a chat message.
- **OpenCode and custom models:** The card handles OpenCode's [`question` tool](https://opencode.ai/docs/cli/acp/#questions), including through Meridian's custom model connection. The model must support tool calls. For a single-choice question, a typed answer replaces the selection. For a multiple-choice question, it adds to the selections.

You can switch threads or reopen the desktop and answer while the same host and turn are still waiting. Stopping the turn, restarting the host, or the provider withdrawing the request closes the card. Meridian stores the questions and delivery status, not the submitted values. Private fields are masked, and the desktop only sends them over loopback or TLS. The provider still receives the answers and may retain them in its own history.

### MCP server

```sh
cargo run -p meridian-cli -- mcp --data-dir /tmp/meridian-data
```

The MCP server exposes project/thread/message orchestration over stdio. Thread rename and archive are currently desktop/server operations and are not yet exposed as MCP tools.

### Provider health

```sh
cargo run -p meridian-cli -- doctor
```

`doctor` lists configured and discovered agents, whether their executables were found, and install hints.

## Supported agents and connection mechanisms

Codex is special: Meridian speaks directly to `codex app-server` using its JSON-RPC protocol. Other agents are launched as stdio processes and spoken to through ACP.

| Agent preset | Protocol | Launch command | Live-test status |
| --- | --- | --- | --- |
| Codex | Codex app-server JSON-RPC | `codex app-server` | Tested with real prompts |
| OpenCode | ACP | `opencode acp` | Tested with real prompts; default model may require a paid account |
| Kiro | ACP | `kiro-cli acp` | Tested with real prompts |
| Devin | ACP | `devin acp` | Tested with real prompts |
| Factory Droid | ACP | `droid exec --output-format acp` | Detected when the Droid CLI is installed |
| Claude Code | ACP bridge | `claude-agent-acp` or `@agentclientprotocol/claude-agent-acp` | ACP question flow tested with a protocol fixture; not tested against a live Claude account |
| Gemini CLI | ACP | `gemini --experimental-acp` | Configured, untested here because the binary is absent |
| Qwen Code | ACP | `qwen --experimental-acp` | Configured, untested here because the binary is absent |
| Kilo Code | ACP | `kilo acp` | Configured, untested here because the binary is absent |
| Goose | ACP | `goose acp` | Configured, untested here because the binary is absent |
| Auggie | ACP | `auggie --acp` | Configured, untested here because the binary is absent |

Claude Code currently uses the ACP bridge preset. A direct adapter for Claude's own streaming output mode remains a design decision, not a partially hidden implementation.

## Custom models

Install [OpenCode 2.x](https://opencode.ai/docs/) on the machine running Meridian. In the desktop sidebar, open **Custom models** and choose **Add custom model**, then enter:

- **API compatibility:** OpenAI Chat Completions or Anthropic Messages. The endpoint and model must support streaming and tool calls to work as a coding agent. OpenAI Responses-only endpoints are not supported.
- **Display name**, a unique **Custom ID** for Meridian, and the exact **Upstream model ID** expected by the endpoint. The two IDs can differ.
- **Endpoint URL:** the API base, such as `https://gateway.example.com/v1`, or the full Chat Completions or Messages URL. A bare host defaults to `/v1`. HTTP is allowed only on loopback, for example `http://127.0.0.1:11434/v1`. For a connected desktop, loopback refers to the machine running Meridian.
- **API key:** optional for a keyless endpoint. OpenAI uses bearer authentication. Anthropic uses `x-api-key` by default and can use bearer authentication if your gateway requires it.
- **Token limits:** set the model's context window and maximum output based on the endpoint's documentation.
- **Reasoning (optional):** enter only the values listed in your endpoint's documentation, separated by commas. OpenAI-compatible endpoints use `reasoning_effort`. Anthropic-compatible endpoints can use adaptive effort (`output_config.effort`) or manual thinking budgets (`thinking.budget_tokens`), depending on the model. The choices appear in the composer's **Reasoning** picker. **Model default** does not send a reasoning override.

Use **Test connection** to send a short prompt from the Meridian host with the selected API, model ID, and key. It does not save the model or send workspace data. It tests the default request, not reasoning overrides, streaming, or tool calls.

Save the model, then select its display name in the composer's agent picker. OpenCode runs the tools in the selected project, and Meridian handles the thread, approvals, and run history. The configured endpoint receives conversation and tool data, including workspace content read by the agent; use only endpoints you trust.

Model settings persist on the host in `<data-dir>/custom-models.json`. On macOS and Linux, pasted keys are stored in this owner-only file, not in the event log or the agent's configuration. The file is not encrypted at rest. Do not share or commit it. Keyed setups require a local desktop connection or WebSocket TLS. Other host platforms support keyless endpoints only. To edit or remove an entry, shut down the Meridian host before editing the file, preserve its permissions, and restart. Changing an existing custom ID leaves threads pointing at the old ID.

To change a saved model's choices, open **Custom models** in the sidebar, click **Edit reasoning** next to the model, and click **Save reasoning**. You don't need to enter the API key again. Select a level in the composer's **Reasoning** picker. Changes apply on the next turn. Existing threads that selected a removed level use **Model default** until you pick another level.

## `providers.json`

For a custom ACP agent, add it to `<data-dir>/providers.json` and restart the Meridian process hosting the workspace. The default path on macOS and Linux is `~/.meridian/providers.json`. The `disabled` array hides built-in agents by ID. You can also pass `--acp id=command,arg1,arg2` for a single launch.

```json
{
  "disabled": ["goose"],
  "providers": [
    {
      "id": "my-agent",
      "name": "My Agent",
      "command": "my-agent-cli",
      "args": ["acp"],
      "protocol": "acp",
      "env": {
        "MY_AGENT_PROFILE": "work"
      },
      "mcp_servers": []
    }
  ]
}
```

Fields:

- `disabled`: preset ids that should not be registered even if installed.
- `providers[].id`: unique instance id shown to clients.
- `name`: optional display name.
- `command`, `args`: process used to start the agent.
- `protocol`: `acp` or `codex-app-server`.
- `env`: extra environment variables for the process.
- `mcp_servers`: provider-specific MCP configuration forwarded to ACP agents.

Do not put secrets in `providers.json` unless you intentionally accept that they are local plaintext configuration. Prefer agent-native sign-in and credentials.

## Git checkpoints

Meridian does not scan or snapshot the workspace on a normal turn. To opt in to per-turn file diffs, start the process that hosts the Meridian runtime with `MERIDIAN_CHECKPOINTS=1` (for example, `MERIDIAN_CHECKPOINTS=1 meridian ui`). This applies to new turns; historic diffs remain visible either way. The option snapshots the workspace, including nested repositories, so point the project at the directory you actually want to track.

With checkpoints enabled, Meridian records a baseline before calling the provider without generating a diff against the previous turn. After a run reaches a terminal state, the runtime emits a durable `CaptureCheckpoint` outbox intent. The checkpoint worker:

1. uses a hidden bare repository at `<data-dir>/checkpoints/<project-id>/git`;
2. stages the workspace through that repository's temporary index, never the user's normal `.git/index` when the project itself is a Git repository;
3. respects `.gitignore` rules in the workspace;
4. writes a tree and commit on a hidden per-thread ref;
5. records file paths, added/removed line counts, and the unified diff as durable domain state.

The timeline hides unchanged snapshots. When a turn changes files, expand its file-change summary to see the affected paths and unified diff. If capture fails, the timeline shows **File changes unavailable** with expandable details.

Threads can opt into per-thread Git worktree isolation with the composer's **Worktree** control. On the first turn Meridian creates or reuses `<data-dir>/worktrees/<thread-id>` on a deterministic `meridian/<thread-id>` branch based on the project repository's current `HEAD`. Provider processes and filesystem access use that isolated worktree, as do checkpoints if enabled. Agent edits do not appear in the original checkout. Worktree isolation requires the project root to be inside a Git repository with a commit; non-Git projects can still run with the control off. A worktree starts from committed `HEAD`, so uncommitted changes in the original checkout are not copied into it.

## Tests

Required before pushing:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The workspace includes:

- pure orchestration tests;
- SQLite atomicity, reopen, receipt, projection, and outbox tests;
- runtime/provider end-to-end tests using real event broadcast and persistence boundaries;
- checkpoint tests using real temporary Git repositories;
- WebSocket/UI-client tests using a live server;
- egui click-through tests for sending, approval, switching agents, renaming, and archiving.

### Live agent smoke tests

These are intentionally ignored because they require installed, signed-in agents and can consume model quota.

The custom-model tests use OpenCode 2.x and local streaming test endpoints. They do not need sign-in or consume model quota:

```sh
cargo test -p meridian-server --test custom_models -- --ignored
```

Any ACP agent:

```sh
MERIDIAN_ACP_SMOKE='opencode acp' \
  cargo test -p meridian-provider --test real_agent real_agent_answers_a_prompt -- --ignored --nocapture
```

Use another agent by replacing the command, for example `kiro-cli acp`, `devin acp`, or `gemini --experimental-acp`. `MERIDIAN_ACP_SMOKE_MODEL` optionally exercises a model switch.

Codex:

```sh
cargo test -p meridian-provider --test real_agent real_codex_answers_a_prompt -- --ignored --nocapture
cargo test -p meridian-provider --test real_agent real_codex_asks_before_writing -- --ignored --nocapture
```

`MERIDIAN_CODEX_SMOKE` can point at a nonstandard `codex` binary.

## Build a macOS DMG

### On Codemagic

1. Add Meridian to a personal Codemagic account. When you [install the Codemagic GitHub App](https://docs.codemagic.io/getting-started/adding-apps/), grant it access to Meridian only. Select **Other** as the project type and use [codemagic.yaml](codemagic.yaml).
2. In the application settings, add a **Secret** environment variable named `MERIDIAN_RELEASE_TOKEN` to the group `meridian_github_release`. Use a [fine-grained GitHub token](https://github.com/settings/personal-access-tokens/new) limited to `shubho0908/meridian` with **Contents: Read and write** and **Actions: Read-only**. Keep this workflow on trusted branches and renew the token before it expires.
3. Verify that Codemagic receives push events under **Webhooks**. If the GitHub App doesn't already deliver them, follow the [Codemagic webhook setup](https://docs.codemagic.io/yaml-running-builds/webhooks/) for push events.

Codemagic checks pushes to `main` for changes to app source, assets, Cargo manifests, the lockfile, or macOS build and release inputs. Changes to the packaging script, publisher, DMG smoke test, or `codemagic.yaml` also trigger a build. Docs-only pushes and changes to other standalone tests do not rebuild or publish a DMG.

After the DMG passes its smoke test and GitHub CI passes for the same commit, Codemagic publishes `v<version>-preview.<Codemagic build number>` with the direct DMG and checksum attached. Tags, pull requests, and manual builds do not publish. For a manual preview, choose **Start new build → Meridian macOS preview DMG** and download the artifact ZIP from Codemagic.

With the DMG and checksum in the same directory, run `shasum -a 256 -c Meridian-macOS-universal.dmg.sha256` to verify the download.

### On a Mac

Run these commands on a Mac with Rust and the Xcode Command Line Tools:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
MACOSX_DEPLOYMENT_TARGET=13.0 cargo build --release --locked -p meridian-cli \
  --bin meridian --target-dir target --target aarch64-apple-darwin --target x86_64-apple-darwin
bash scripts/package-macos.sh
bash tests/macos-dmg.sh target/macos/Meridian-macOS-universal.dmg
```

The smoke test mounts the DMG, copies the app, and runs the installed binary. To test both slices on an Apple Silicon Mac with Rosetta, append `arm64 x86_64` to the test command.

For distribution outside your team, set `MACOS_SIGNING_IDENTITY` to a Developer ID Application identity when running the packaging script. Then submit the signed DMG using `xcrun notarytool submit` and a Keychain credential profile. After Apple returns `Accepted`, staple and validate the ticket with `xcrun stapler`. Keep signing keys out of the repository.

## Known limitations

- The desktop client does not reconnect after losing the server; it shows a banner and asks for a restart.
- Codex MCP tool prompts and custom tool calls are only partly handled.
- Codex plan mode is disabled because upstream support is experimental.
- CI currently runs on macOS only.

## License

MIT. See [LICENSE](LICENSE).
