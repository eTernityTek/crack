# Changelog

Each release's notes. The release workflow publishes the section for a tag as that
release's description, so write it before tagging.

## Unreleased

### Safer file snapshots

- The home folder, folders above it and private folders are no longer snapshotted, and
  files that look like secrets are never copied into a snapshot.
- Interrupting a turn now stops a snapshot in progress, including the one taken after
  the reply. Snapshots give up after two minutes or at more than 2 GB of new files.

### crack is now MAGE (Matrix AGEnt)

- **New name, new logo.** The binary is `mage`, the app is MAGE, and the icons are the
  new M. Full-size originals of the logo are kept in `assets/brand/`.
- **Folders:** `~/.config/mage`, `~/.local/share/mage` (the database is `mage.db`),
  `~/.local/state/mage` for logs, and `.mage/` in projects. MAGE doesn't read the old
  `crack` folders: copy them over to keep your settings, keys, sessions and memories
  (`cp -a ~/.config/crack ~/.config/mage`, and the same for the data folder, renaming
  `crack.db*` to `mage.db*`).
- **Environment variables** are `MAGE_*` (`MAGE_BASE_URL`, `MAGE_CONFIG_DIR`,
  `MAGE_API_KEY`, …); the `CRACK_*` names are no longer read.
- **Voice:** the wake word is "hey mage".
- Earlier entries below say MAGE where they were written for crack.

### Selecting and copying text, and smaller windows

- **Select and copy from the conversation.** Drag over messages, code blocks and tool
  output, including across several of them; double-click takes a word, triple-click a
  paragraph, and shift-click extends the selection. `ctrl-c` copies the selection (with
  nothing selected it still clears the prompt) and `ctrl-shift-c` always copies. On Linux,
  selecting also fills the middle-click selection.
- **Paste:** `ctrl-v`, `ctrl-shift-v` and `shift-insert` paste into the prompt, and a
  middle click in the prompt pastes the selection on Linux.
- **The window can be much smaller.** The minimum is 560x400 instead of 900x750, so it
  can share a small screen. New windows still open at 900x750 or larger. The start
  screen drops the logo in a short window and scrolls what is above the prompt, so the
  prompt always stays on screen.

### Opening the database from several processes at once

- **`mage batch` and other processes started together no longer lose their session.**
  Processes that opened a new or older database at the same moment could fail with
  "table message_text already exists", "duplicate column name" or "database is locked",
  and the one that failed fell back to an in-memory database. Opening it now takes the
  write lock before reading the schema version, so the others wait their turn.

## v0.3.0

### Kanban, built in

- **Autokan is part of MAGE.** Boards, cards, teams, projects and an admin page are
  drawn natively in the window (`/kanban`, or the icon bar, which you can turn on in
  Settings). They're styled like autokan's web pages: striped column panels, card
  tiles, label pills and avatars.
- **Cards:** labels, assignees, comments, and attached files with image previews.
  "Attach files…" uploads them, and clicking a file opens it.
- **Send to agent:** a column's "✦ Send to agent" starts a local session on the
  column's cards using the column's prompt.
- **The `kanban` tool** lets the model list, read, add, move, comment on and update
  cards. It replaces `/board` and the board tool (`/board` now opens the kanban).
- **`mage kanban serve`** shares boards with other people. It has a JSON API, an
  admin API, SSO (OIDC, LDAP, SAML with the `kanban-saml` feature), roles,
  GitHub/GitLab sync, Jira issues per card, and a server image. Locally, the window
  signs in with the break-glass account.
- **Compiling it out:** builds without `kanban` have no kanban. Builds without
  `cloud` keep it on the local network: non-local addresses are refused.

### Settings

- **A real Settings page (ctrl-,)** with sections for Providers, Agent, Appearance,
  Permissions, Sandbox, Extensions, Project, Voice, Access, Usage and Keyboard. It
  also has search and a button to open the config file.
- Providers, models, agents, effort and everything the old menu offered are now in
  Settings.
- **The command palette is gone,** along with ctrl-p and ctrl-x p. Commands such as
  `/goal` are typed in the chat. The hint under the prompt points to ctrl-,.

### New tools and modes

- **Goal mode and loops:** `/goal <objective>` keeps working until a judge says it's
  done or only you can unblock it. `/loop <interval> <prompt>` repeats a prompt.
  `mage run --goal` does the same without a window.
- **Questions:** the model can ask you multiple-choice questions, which show as a
  card.
- **`/review`:** a read-only code review of uncommitted changes, a branch, a commit
  or a pull request. The old review mode for edits is now `/review-edits`.
- **`execute`:** short JavaScript programs, run in an embedded sandboxed engine, that
  call MAGE's tools under the usual permission rules.
- **A browser tool** that drives Chrome, Chromium, Brave or Edge. It reads pages as
  text, clicks and types, and takes screenshots. Air-gapped builds keep it local.
- **`read`** shows images and reads PDFs, notebooks and Office files.
- **Image and video generation:** `generate_image` (OpenAI, xAI, Google, fal,
  Replicate, …) and `generate_video` (Sora, Veo, Luma, Runway, …). Videos play in the
  chat.
- **A mixture tool** asks several models the same question and weighs their answers
  into one.
- **Desktop control:** the `desktop` tool sees the screen and uses the mouse and
  keyboard. It's off unless enabled, and asks before each action.
- **Voice:** ctrl-x v (or "talk") turns speech into a prompt. `/voice on` listens for
  a wake word and reads answers aloud, and "Speak replies" reads every answer.
- **Learning from sessions:** a background review saves memories and creates or
  patches skills. `search_sessions` searches past conversations message by message.
- **Outside memory services:** mem0, Zep and Honcho, from your own config.

### Running commands elsewhere

- **The shell backend** runs commands in Docker or Podman, over SSH, or on Modal
  (with GPUs and volumes). Only your own config can set it, never a project's.
  Container and SSH paths use `/` on every host.
- **Egress allow list:** `[network] allow` passes only the listed hosts, for MAGE and
  everything it starts.
- **Organisation policy:** a machine-wide `policy.toml` limits providers, turns off
  tools and features, and can require the sandbox.

### The window

- **A terminal pane** (ctrl-`).
- **A web UI** that runs MAGE in a browser (`mage serve`, or Settings).
- **`/stats`:** a usage dashboard by day, model and project.
- **User themes** in `~/.config/mage/themes/`.
- **Prompt conveniences:**
  - `!command` runs a shell command and sends its output with your next message.
  - `@agent` hands a task to that subagent.
  - ctrl-x o edits the prompt in `$EDITOR`, and ctrl-x s stashes it.
  - `keybindings.toml` rebinds keys.
- **The prompt** grows to three wrapped rows, then scrolls. Prompt history keeps what
  you were typing.
- **Session titles** are written by a model.

### Providers and models

- **The Responses API** for GPT-5 and Codex, with freeform `apply_patch` and kept
  reasoning.
- **Model tuning:**
  - Fields and schema features a provider refuses are learned and dropped.
  - Prompts are tuned per model family.
  - Retries are clearer.
  - Images are kept from text-only models.
- **Fallback models** (`fallback = [...]`), and rotation across several API keys.
- **Keys from password managers:** `op://`, `bw://`, `pass://` and `keyring://`.
- **Coding Plan presets** for Kimi and Alibaba, and the right MiniMax China address.
- **Keeping the prompt cache warm** while idle (`cache_warm_minutes`, opt-in).
- **MCP tools on demand,** for servers with many tools.

### Projects and sessions

- **Profiles:** `--profile <name>`.
- **Batch runs:** `mage batch`, optionally in git worktrees.
- **Scheduled jobs:** `mage schedule` and a schedule tool.
- **Moving sessions:** JSON export and import (also from Claude Code and Codex), and
  `mage move`.
- **Mercurial repositories** get hg tools, a sidebar section and project roots.
- **Formatting:** files are formatted after edits with the project's own formatter.

### Builds

- **New `intl` feature** for services based outside the USA and China, and a US-only
  build (`us`).
- **The kanban is in every release build.** The air-gapped build keeps it on the
  local network.
- **The US-only build has downloads,** which v0.2.0 left out.

### Fixes

- **Subagent approvals:** the wait has a time limit, and the parent is told when a
  subagent is blocked. Thanks to @swgsais (#1).
- **Long-running scripts:** `execute` says when a script ran out of memory.
- **Windows:** the web UI builds, and container paths are right.
