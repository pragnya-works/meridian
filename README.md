# Meridian

Meridian is a Rust-native control plane for coding agents. It runs agent processes on the machine that owns the workspace, keeps durable thread state in SQLite, and exposes one fast interface for local and remote clients.

The project is independent and unaffiliated with T3 Tools, Inc. It uses ideas visible in public agent-orchestration systems, but the implementation is clean-room Rust.

## Goals

- Run many agent harnesses and CLI tools through one adapter boundary.
- Support ACP agents, MCP servers and tools, and provider-specific CLI adapters.
- Keep user subscriptions and credentials on the host machine. Meridian does not resell tokens.
- Persist intent before side effects, then execute provider, Git, and checkpoint work through an outbox worker.
- Stream live agent output without flooding the event store.
- Use capabilities reported by each provider instead of provider-name branching.
- Treat end-to-end tests as part of the feature, not a later cleanup task.

## Current state

The repository is in its first implementation phase. The core domain model and pure orchestration decision layer exist with unit coverage. Server, GUI, provider adapters, MCP, ACP, Git checkpoints, and end-to-end scenarios are being added in small commits on `main`.

## Architecture

| Crate | Responsibility |
| --- | --- |
| `meridian-core` | Domain types, commands, events, pure orchestration decisions |
| `meridian-store` | SQLite event store, projections, command receipts, outbox rows |
| `meridian-acp` | ACP v1/v2 JSON-RPC clients over stdio |
| `meridian-mcp` | MCP client and server protocol support |
| `meridian-provider` | Provider adapter trait, process control, replay and CLI adapters |
| `meridian-server` | HTTP, WebSocket, orchestration runtime, effect worker, auth |
| `meridian-ui` | Rust desktop GUI |
| `meridian-cli` | `meridian` command line entry point |
| `meridian-testkit` | Scripted agents, fixtures, end-to-end helpers |

## Development checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

End-to-end scenarios live in `tests/` and use scripted providers. They must pass before each push once the server runtime lands.

## License

MIT. See [LICENSE](LICENSE).
