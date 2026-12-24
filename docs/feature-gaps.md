# What Meridian is missing

Compared with [T3 Code](https://github.com/pingdotgg/t3code) at `8c08da1f`, 24 December 2026. Priority order is a judgement call.

## P0: broken or unsafe today

| Gap | Impact |
|---|---|
| Claude Code sub-agents are not separated | Their tool calls and text look like the main agent's |
| Codex sub-agents are not handled | Their output is dropped and their approval requests are refused without asking you |
| `meridian mcp` threads always get Full access | A restricted agent given these tools could start an unrestricted one |
| `meridian mcp` cannot share the app's database | It will not start while the app is open |

## P1: core product

| Missing | What to build |
|---|---|
| Agent delegation | Give agents orchestration tools from the running server, with permission, depth and concurrency limits |
| Sub-agent UI | Parent and child threads, live status, stop, child approvals |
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

Gaps come from reading Meridian's source and T3 Code's docs and source. The P0 items were reproduced or confirmed with stand-in agents, not with real Claude Code or Codex sessions.
