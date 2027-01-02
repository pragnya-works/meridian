# Host configuration

The desktop starts a private server by default. The data directory is `~/.meridian` unless you set `MERIDIAN_HOME` or pass `--data-dir`. Only one runtime can use a data directory at a time. The desktop and `meridian serve` hold on to theirs until you quit them.

## Standalone server and MCP

Run `meridian serve` to share a runtime or leave it running after closing the desktop. The server binds to `127.0.0.1:7373` by default and prints its master auth token. Set `MERIDIAN_AUTH_TOKEN` for the client, then run `meridian ui --connect ws://127.0.0.1:7373`. Use TLS if you connect from another machine.

Run `meridian mcp` to expose project, thread, and message tools over stdio. When running from source, use `cargo run -p meridian-cli --` in place of `meridian`.

MCP clients work while Meridian is open. They use the runtime of the desktop or `meridian serve`, so what they do shows up there right away, and you approve requests there. With neither running, `meridian mcp` starts a runtime in the background. It makes way when you open the desktop. If one of its agents is still working or waits for your approval, the desktop uses that runtime instead, so you can answer there; `meridian serve` does not start until the agent is done. The background runtime quits shortly after the last MCP client and the desktop are gone, which stops any agent still at work. `--acp` only applies to a runtime that `meridian mcp` starts.

A client's threads ask for approval by default. To allow more, pass `--max-access` with `auto-accept-edits`, `auto`, or `full-access`. This is the most any thread can have that the client creates or sends messages to. The client can ask for less with `runtimeMode` when it creates a thread. Only you can raise the limit, because it is part of the command that starts the server:

```json
{
  "mcpServers": {
    "meridian": {
      "command": "meridian",
      "args": ["mcp", "--max-access", "auto-accept-edits"]
    }
  }
}
```

The connection goes through `mcp.sock` in the data directory, which only your user account can open. Socket paths are limited to about 100 bytes. If the data directory's path is longer than that, `meridian mcp` runs only while Meridian is closed, and only one client at a time.

## Branching a thread

A branch is a new thread that starts with a copy of another thread's conversation through a turn you choose. Make one from the branch button under a finished reply, from **Edit in a branch** under an earlier message, or with **Branch thread** in the thread menu or the command palette, which branches from the last finished turn.

- The original is not changed, and either thread can be archived or deleted without affecting the other.
- The new agent session is given Meridian's record of the kept turns. A long history is shortened to fit, as it is when a session is restored.
- **Files are not rewound.** A branch in the project folder sees the files as they are now. A branch of a thread with its own worktree gets a worktree with the original's commit and uncommitted files, but not ignored files. Git repositories, submodules and worktrees inside it come along as repositories of their own, with their history, settings and hooks. Meridian copies the files as soon as the branch is made, so it keeps them even if the original is deleted before the branch is used, and the original's next turn waits until the copy is done. If the original is working at that moment, the files are copied as they are then. Until the branch is used, the copy waits in Meridian's data directory in a folder only you can open, never in your project's repository. If the files cannot be copied, the branch's first turn says why instead of starting from other files. A branch that has already run a turn is like any other thread: a worktree it gets after that starts from the last commit.
- A branch shows the file changes it inherited, but only the original can revert them.
- A branch shares the attachments of the original. They take no extra room and stay until the last thread that uses them is deleted.

## Search and the command palette

Press ⌘K (Ctrl K off macOS), or click **Search** in the sidebar. Arrows move, Return picks and Esc closes. Off macOS, Ctrl K in a terminal that has the keyboard stays with the shell.

- Before you type, the palette lists actions and your 12 most recent threads.
- Typing finds projects, threads by their title, project or branch, and messages by what you or the agent said. Every word must occur, in any order and either case. Picking a project starts a new thread in it, and picking a message opens its thread at that message.
- Start with `>` to list actions only.

Message search shows the newest match of each thread, for up to 20 threads, archived ones included. It reads the messages of a thread's own agent: not what sub-agents said, tool output, reasoning or attached files, and not a queued message you took back. Letters with accents match only when both are written the same way in Unicode.

The palette's sections and their order, `>` for actions only, and the recent threads shown before you type follow the command palette of [T3 Code](https://github.com/pingdotgg/t3code) (MIT).

## Archived threads

Archiving hides a thread and stops new turns. Thirty days after a thread is archived, the host deletes it, and you can also delete an archived thread from its menu. Deleting removes the thread's messages, attachments, and checkpoints from the data directory, along with the worktree Meridian created for it. A file attached in several threads is stored once, counts once toward the 1 GiB limit on attachments, and stays until the last thread that uses it is deleted. The thread's `meridian/<id>` branch stays in your repository. A worktree you chose yourself is never removed. If a Meridian worktree has uncommitted changes, automatic deletion skips the thread, and deleting it from the menu discards those changes. Unarchiving a thread restarts its 30 days.

Freed database pages are reused for new data, so the database file stops growing but does not shrink. Conversations the agent's own CLI saved outside Meridian are not affected.

## Deleting a project

Hover a project in the sidebar and click the trash icon to delete it. After you confirm, Meridian deletes the project and all of its threads, archived ones included, the same way it deletes a single thread. Each thread's Meridian worktree is removed with any uncommitted changes, and its `meridian/<id>` branch stays. The project folder and its files are not touched. If a thread still has a turn running or queued, or a commit or push in progress, Meridian deletes nothing and names that thread. The database change is all or nothing, so a failure leaves the whole project in place.

## Agents and models

Meridian talks directly to `codex app-server`. The other presets use ACP over stdio. Run `meridian doctor` for the installed commands and install hints.

Open **Settings**, choose **Agents**, and turn an installed agent on or off. Enable uses the command Meridian already knows for that agent, including the Claude Agent ACP bridge when `claude-agent-acp` itself is not installed but `claude` and `npx` are. An agent that is not on this machine stays off, and Enable does not ask for a path. Meridian writes `providers.json` and updates the running registry immediately.

A thread set to **Ask first** or **Accept edits** puts an ACP agent that has a mode for asking, such as Claude Code's `default`, into that mode, whatever mode the agent would start in by itself. The turn does not run if the agent refuses the switch.

For a single launch, pass `--acp my-agent=my-agent-cli,acp`. That process wins over the saved agent with the same id until restart. A hand-edited `providers.json` is picked up by **Rescan** in Agents, or by restarting:

```json
{
  "disabled": ["goose"],
  "providers": [
    {
      "id": "my-agent",
      "name": "My Agent",
      "command": "my-agent-cli",
      "args": ["acp"],
      "protocol": "acp"
    }
  ]
}
```

Use agent-native sign-in rather than putting credentials in `providers.json`.

### Grok Build

Install it with `curl -fsSL https://x.ai/cli/install.sh | bash` and sign in with `grok login`. Meridian finds `grok` on your `PATH` or in `~/.grok/bin`.

Meridian's access mode decides what Grok may do. Meridian turns approvals back on before every message, so `permission_mode` in your Grok config and `/always-approve` in a chat have no effect here. Grok still runs its own safe list, such as `ls`, `cat`, `git status`, `touch` and `mkdir`, without asking, and allow rules you wrote in Grok or Claude settings still apply.

- Grok reads and writes files itself, so images and PDFs work. **Accept edits** asks before an edit outside the project.
- Declining an action ends Grok's turn, as it does in Grok's terminal app.
- **Allow for session** on a command or tool is kept by Meridian for the running agent. **Always allow** is stored by Grok and also applies in its terminal app.
- In plan mode, commands ask even with full access, and the finished plan waits for your approval.
- A turn lasts until Grok's sub-agents are done. It does not wait for background commands such as a dev server. What Grok says about one that ends later appears at the start of the next reply.

To use a custom model, install OpenCode 2.x on the host and open **Custom models** in the sidebar. The endpoint must support streaming and tools over OpenAI Chat Completions or Anthropic Messages. Set the upstream model ID and token limits from the provider's documentation. A successful **Test connection** checks the default request, not tools or reasoning settings.

Meridian stores custom model settings in `custom-models.json`. Saved keys are not encrypted at rest. The configured provider receives conversation data and any workspace content the agent sends.

## Sub-agents

**Agents** beside the chat lists every sub-agent of the thread and shows what each one does. Sub-agents come from the agent itself, or are [run by Meridian](#sub-agents-that-meridian-runs). You can also step in while one works. For an agent's own sub-agents, only as far as that agent allows:

- **Stop** ends one sub-agent and those it launched. The others and the turn go on, and the agent that launched it is told, so that it does not wait. Codex stops any of its sub-agents, one that has not begun yet as soon as it does. So does OpenCode 2.x. Claude Code, and other ACP agents that run sub-agents in sessions of their own, say which ones can be stopped.
- With Codex and OpenCode 2.2.7 or newer, write to a sub-agent in the box below its steps. Return sends and Shift Return adds a line.

Stopping the turn stops its sub-agents too.

Current Codex models take messages for a sub-agent only from their own agent. Meridian then asks that agent to pass yours on word for word. That costs it a step, and Meridian cannot check that it repeated the message exactly.

A message shows **Not delivered** when the sub-agent did not get it, and **Not confirmed** when nobody can tell. Sent again, one that was not confirmed may arrive twice. A message still on its way when Meridian quits is not sent later.

OpenCode runs its sub-agents in the background. A turn lasts until they are done and OpenCode has replied to what they reported. It asks for one approval at a time, so the next shows once you answer. It does not say when its own reply to a report is over, so Meridian asks it until it is idle, which needs 2.2.7 or newer. With an older 2.x, a reply that comes after the last sub-agent ends is lost.

A turn lasts until its sub-agents are done, also once the agent has replied. Of the sub-agents an agent does not report to Meridian, such as those of OpenCode 1.x, you see the call that launched each one and nothing more.

### Sub-agents that Meridian runs

Meridian offers every agent an MCP server, `meridian-agents`, with three tools: `delegate_task` starts a sub-agent, `task_status` reads one and `cancel_task` stops one. So an agent without sub-agents of its own can have them, and any agent can hand a task to another one you have set up. Ask for sub-agents and name the tools if the agent picks its own instead. An agent that ignores the MCP servers it is offered does not get them.

A sub-agent is a session of its own in the same folder, with the thread's access mode and, unless it is given to another agent, the same model. It sees only the task it is given. Its approvals and questions appear in the thread. Results go back to the agent that started it once they are all in, or with your next message if that comes first. An agent is given at most 16 KiB of each result, and the timeline keeps all of it.

You can stop any of them and write to any of them. A message to one that is **Queued** goes with its task. An agent that cannot take input while it works is interrupted, then given your message.

The limits, per turn:

- 24 sub-agents.
- Six work at once, and four at once among those that sub-agents started. The rest are queued.
- A sub-agent can start sub-agents, and those cannot.

Stopping the turn stops all of them. Quitting Meridian ends them, and they are not resumed.

Agents reach the tools through a port that only listens on this computer, with a token made for their thread. A call is refused unless that thread's agent is at work. Each agent you delegate to is billed by its own provider.

## Git

Meridian records the files every turn changes, whichever tool the agent changed them with. Before and after each turn it snapshots the thread's folder into a separate Git repository under the data directory; your workspace's own index, branches and refs are left alone. **Changed files** lists these snapshots in its Agent tab together with the edits agents report.

- Snapshots leave out what each repository ignores: its `.gitignore` files, `.git/info/exclude` and your global ignore file. A file you ignore later leaves the next snapshot; earlier snapshots keep what they recorded. A folder that is not a repository also leaves out `node_modules`, `target`, `dist`, `build`, `.next`, `.cache` and `.venv`. Nested repositories are snapshotted on their own, even when the outer folder ignores them.
- Files are stored as they are on disk, without Git LFS or other filters, in a folder only your user can open. Files over 10 MiB, and files Meridian may not read, are recorded by size and modification time, not content. A turn keeps up to 256 KiB of patch; past that, files are listed with their line counts but without their lines. A folder with more than 250,000 new or changed files is refused; point the project at the folder you work in.
- The first turn in a folder reads every file once, which takes seconds in a very large folder. Later turns read only files whose size or time changed.
- Snapshots are kept for 30 days. Each thread also keeps those of its last change and of the turns after it, however old they are, so that change can still be taken back. A revert of it keeps its own too, so it can still be undone. All snapshots together are held under 5 GiB: over that, Meridian packs them, then drops those older than 7 days, then older than 1 day, then older than an hour, always sparing what each thread keeps. If what remains is still over 5 GiB, it is kept. Meridian checks at launch and every hour. What a turn changed stays listed after its snapshots are gone, but it can no longer be reverted.
- Snapshots also cover Git repositories outside the thread's folder that the agent worked in during the turn: the project's other worktrees, new worktrees and clones, and repositories it worked in before. Their files are listed by full path, and only in the thread whose agent worked there. Up to 16 of these are recorded before a turn, recently used ones first.
- Some changes outside the folder show only when the agent reports them: files that are not in a Git repository, an unrelated repository in the first turn the agent goes there, and a worktree it deletes before the turn ends. The Agent list names folders where the agent ran commands that no snapshot covered.
- Threads that share a folder and run at the same time each see the other's changes. Use **Worktree** to keep them apart.

**Rewind to here** on your message hides that turn and the turns after it. A follow-up the agent takes in while it is still working belongs to that turn. A message that waits for the agent to finish is a turn of its own. You can rewind just the conversation, review the files to take back as well, or revert files alone. A missing or failed snapshot can prevent a file rewind. A conversation rewind leaves the files on disk.

- The message returns to an empty composer. If you have a draft, clear it to see the returned message. **Undo rewind** leaves edited drafts alone.
- Undo is available until you send a message or rewind again. Only the latest rewind can be undone. Hidden turns remain in the local database until the thread is deleted.
- On your next message, Meridian can ask Codex to fork its session at the last completed turn you kept. If the position is missing or Codex cannot confirm the fork, Meridian starts a new session with the visible conversation history. The original session stays intact.
- Keep the desktop and server on the same version. Older releases can show hidden messages and cannot undo a rewind. The database rejects updates that would discard an active rewind marker. Use a rewind-aware release to finish or undo it before downgrading.

**Revert** on a turn's card takes back that turn's file changes and those of every later turn in the thread. A review lists each file first, and points out files that were also edited outside those turns.

- Only files the turns changed are touched, each going back to how the first of those turns found it. Commits, branches, the Git index and the conversation stay as they are. The agent is told with your next message. **Changed files** stops listing what was taken back until you undo the revert.
- Files recorded by size only, files that are ignored now, and files in a repository the turn itself created are left alone and listed.
- If the files change between the review and the click, nothing is written and Meridian asks you to review again. A revert that is cut off by a restart is finished on the next launch.
- **Undo** puts back what the revert replaced, except files that changed after it. Once the thread has moved to a worktree, neither works for the turns before.
- A revert waits its turn: it is refused while an agent works in the same folder, and messages sent meanwhile start when the files are back.

Set `MERIDIAN_CHECKPOINTS=0` on the host to turn snapshots off. New reverts are then unavailable; undoing an earlier one still works while its snapshots are kept.

Use **Worktree** in the composer with any agent to give a thread a separate Git checkout. It starts from committed `HEAD`; uncommitted changes in the original checkout are not copied. Once Meridian creates the worktree, the thread stays in it even if you switch agents. Start a new thread to return to the original checkout.

Turning on **Worktree** in an existing ACP thread starts a fresh agent session in the new checkout. The earlier transcript stays visible in Meridian. A worktree separates checkouts but does not sandbox the agent or change its access settings.
