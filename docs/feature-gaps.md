# What Meridian is missing

Compared with [T3 Code](https://github.com/pingdotgg/t3code) at `8c08da1f`, 24 December 2026. Priority order is a judgement call.

## P1: core product

| Missing | What to build |
|---|---|
| Agent delegation | Give agents orchestration tools from the running server, with permission, depth and concurrency limits |
| Sub-agent control | Stop or message one sub-agent from the Agents panel |
| Revert to checkpoint | Restore files from the turn snapshots Meridian already takes |
| Finding things | Thread search and a command palette |
| Notifications | Alert when an agent finishes, fails or needs approval |
| Composer menus | `@` for files, `/` for agent commands, skills |

## P2: reach and review

| Missing | What to build |
|---|---|
| Other devices | Web and mobile clients, simple remote pairing |
| Other platforms | Windows and Linux releases |
| Diff feedback | Inline comments on a diff that go back to the agent |
| Pull requests | Merge and watch from the app |
| Code hosts | GitLab, Bitbucket, Azure DevOps (pull requests are GitHub only) |
| Branching a chat | Forks and side chats |
| Automation | Scheduled tasks and multi-step workflows |

## P3: later

- Built-in browser preview
- Settings screen for MCP servers
- Worktree setup scripts
- Usage and limits dashboard
- Issue tracker integration
- Voice input
- Import existing CLI sessions
- Pin, snooze and settle threads

## How this was checked

Gaps come from reading Meridian's source and T3 Code's docs and source. An earlier version listed four P0 gaps: sub-agents of Claude Code and Codex, and the access and database sharing of `meridian mcp`. They are closed. The Codex fixes were checked with real Codex 0.178 sessions. The Claude Code one was only checked with a stand-in agent and the source of its ACP adapter.
