# What still needs testing

Features that shipped with unit tests and end-to-end runs against the mock provider
(or fake local servers), but haven't been checked against the real thing: a real
provider's API, real hardware, or a person using the window. The mock proves the
mechanics; only the real thing catches wrong field names, different error wording,
and how it feels to use.

**Keeping this file current:**
- When you ship something you couldn't fully check, add it under the right heading:
  what it is, why it's unchecked, and how to check it.
- When you check something, move it to **Checked** with the date and how. If it
  failed, fix it, or leave it here with what went wrong.
- Remove nothing silently: an item leaves the list only by being checked or by the
  feature being removed.

## Providers (needs an account or key)

- [ ] **OpenAI Responses API** (GPT-5, Codex on api.openai.com). Mock and e2e only.
  Check: a few turns with tool calls and an `apply_patch` edit. The second request
  should carry the first reply's `reasoning` item, `apply_patch` should arrive as a
  `custom_tool_call`, and usage should show cached tokens. The streaming event names
  are the most likely thing to differ from the mock.
- [ ] **GPT-5 over chat completions** (Azure, or `responses = false`): `developer`
  role, `verbosity: low`, `strict: false`, `prompt_cache_key`. Check that a turn works
  and nothing is refused.
- [ ] **DeepSeek**: `reasoning_content` on every assistant turn (a space when empty)
  in thinking mode with tool calls; images replaced by a note. Check: a tool-using
  turn with thinking on, then another turn.
- [ ] **Kimi**: on Moonshot's API, temperature 0.6 (1.0 for thinking models) and the
  schema rules; on the Kimi Code plan, no temperature. Check: an MCP tool with a
  complex schema, and a tool-using turn on each endpoint.
- [ ] **Mistral / Devstral**: nine-character tool call ids, and an assistant "Done."
  between tool results and the next user text. Check: two tool-using turns.
- [ ] **Gemini** (OpenAI-compatible API): its schema subset including inlined `$ref`,
  `max_tokens` 65,535, temperature 1.0 / top_p 0.95. Check: an MCP server whose schema
  uses `$ref`, and high effort on a long answer. Also note whether Gemini 3 needs its
  thought signatures sent back: MAGE doesn't send them yet.
- [ ] **OpenRouter**: cache markers for Claude, Kimi and Qwen. Check that `mage
  usage` shows cache reads on the second request.
- [ ] **Older Claude** (4.5 and earlier): the interleaved-thinking beta with budget
  thinking. Check: a tool-using turn at high effort.
- [ ] **Switching Claude models mid-session**: thinking signed by one model isn't
  sent to the other. Check: a few turns on Sonnet, switch to Opus, continue.
- [ ] **Claude web search** (`web_search = "anthropic"`), including a long search that
  pauses (`pause_turn`).
- [ ] **Learned refusals against real servers**: MAGE drops a field a server refuses
  and retries. The error wording is matched loosely; check with a server that
  refuses `temperature` or `reasoning_content` (some vLLM and LiteLLM setups do).
- [ ] **Quota and billing errors**: the message that retrying won't help. Check with
  an exhausted or unfunded key on OpenAI, Anthropic and Z.ai (codes 1113 and 1305).
- [ ] **Stalled streams**: the idle timeout and the resend when nothing had arrived.
  Hard to provoke; watch the log on a slow reasoning model.
- [ ] **Context overflow**: compact and retry when a provider says the prompt is too
  long. Check by setting a model's `context` higher than it really is and filling it.

- [ ] **`/review pr <number>`** with `gh` signed in, and `/review branch` on a repo whose
  default branch is `master` or only on the remote. `/review` of uncommitted changes
  was checked on GLM.

- [ ] **Formatters other than rustfmt** (gofmt, prettier, biome, ruff, black,
  clang-format, shfmt): each in a project that uses it. Only rustfmt is exercised in
  tests. Also a project-local `node_modules/.bin/prettier` inside the sandbox.

- [ ] **Reading images with a vision model** (Claude, GPT, Gemini): the image arrives
  and the model describes it. Delivery is checked against the mock in both API shapes.
- [ ] **Spreadsheets** (.xlsx, .xls, .ods) with real files; and PDFs from the wild (the
  test PDF is generated). Notebook plots arriving as images.

- [ ] **`/goal` with a real judge**: the verdicts (done, next instruction, blocked) on a
  real task, in the window. `/loop` over a real interval. Both checked with the mock.

- [ ] **`execute` with a real model**: whether models write useful scripts unprompted,
  and an approval asked from inside a script (the card should appear mid-script).

- [ ] **The browser on a real site and with a real model**: logins, single-page apps,
  `browser_attach` to the user's own Chrome, and Brave/Edge. Checked: a local form in
  headless Chromium (test).

- [ ] **Fallback across providers** with real ones (an outage or a bad key on the first),
  and **key rotation** with real rate limits. Both checked against the mock.

- [ ] **Scheduled jobs over real time**: a repeating job across hours, two windows open
  (only one should run each occurrence), the desktop notification, and jobs created by
  the model's `schedule` tool (the approval card). Checked: CLI add/list/run/remove,
  and a late one-off run when the window opened.

- [ ] **ctrl-x o with real editors**: vim/nvim in each terminal MAGE knows (kitty,
  alacritty, foot, konsole, gnome-terminal), and `code --wait`. Checked with a stand-in
  editor script.
- [ ] **keybindings.toml on macOS** (cmd- keys). Checked on Linux: a rebind and an unbind.

- [ ] **Importing real Codex logs** (only synthetic ones checked), and real Claude Code
  logs continued on a live model. Checked: a real Claude Code log imported, exported
  as JSON, re-imported and moved; a synthetic one continued on GLM; `/import` in the
  window.

- [ ] **Cache warming on Anthropic**: a turn, an idle wait past five minutes, and the
  next turn reading the cache (`cache_read_tokens` in `/usage`). Checked against the
  mock: the keep-alive goes out at 4½ minutes with the turn's exact prefix.

- [ ] **MCP tools on demand with a real many-tool server** (GitHub's, say) and a live
  model finding what it needs. Checked with the mock MCP server and mock model: only
  `mcp_search` at first, the matches in the next request.

- [ ] **Terminal pane with full-screen programs** (vim, htop, less: application
  cursor keys, the alternate screen), on macOS and Windows, and with a person typing.
  Checked in a window on Linux: bash, colors, ctrl-c, the width fit, hide and refocus.

- [ ] **Web UI by a person**: a phone on the same network over HTTPS (a real
  certificate), a long turn with a browser reconnecting midway, the question card with
  options, Stop, and the Settings switch. Checked: the e2e test (token, cookie,
  approval round trip), headless Chromium driven through send → approval card → allow
  → result, desktop and phone-width layouts, `/web` starting it from the window, and
  HTTPS with a self-signed certificate.

- [ ] **Image generation against each real service** (OpenAI, xAI, Google, fal,
  Replicate, Black Forest Labs, MiniMax): request shapes and replies are written from
  their docs. Checked against the mock (OpenAI's shape): files saved, shown inline in
  the window and the web UI, and sent to the model.

- [ ] **Video generation against each real service** (Sora, Veo, fal, Replicate,
  Luma, Runway, MiniMax, Wan), and **sound** while a clip plays (`ffplay`). Checked:
  the mock's Sora shape end to end; a clip playing in the window (frames advancing,
  pause label), its poster frame, and the frame sent to the model.

- [ ] **Password managers for real**: 1Password (`op`, with its desktop-app unlock),
  Bitwarden (`bw` with a session), `pass` with gpg-agent, `secret-tool`, the macOS
  keychain. Checked with a stand-in `pass` end to end.

- [ ] **The egress allow list with real traffic through a corporate proxy** (`proxy`
  plus `allow`), and with providers' streaming responses. Checked: example.com allowed
  and example.org refused for a sandboxed curl, with the mock provider on localhost.
- [ ] **Organisation policy on macOS and Windows paths**, and `require_sandbox` with
  someone toggling the sandbox off in the window. Checked on Linux via `MAGE_POLICY`
  (deny rules, disabled tools refused even when the model asks for them by name).

- [ ] **The SSH shell backend against a real host** (`remote_dir`, quoting, a
  dropped connection), and Podman. Checked: Docker with `ubuntu:22.04` (same path, the
  user's uid, the file made in the project), and a project's `[shell]` being ignored.
- [ ] **Outside memory services, live**: mem0, Zep and Honcho with real keys: a
  remembered fact reaches each, a later prompt gets it back in the reminder, and
  `recall` shows it. mem0 and Honcho requests are checked against mock servers built
  from their API references (Zep's only by reading its reference); none against the
  real services. Also whether a `mage run` that ends right after `remember` still
  sends it (it's sent in the background).
- [ ] **Modal shell backend**: with the `modal` CLI signed in, run a command in a fresh
  container (`image`, `gpu`, the project uploaded to /mnt) and in a running sandbox;
  check output, a failing command's exit code, and how long uploading a big project
  takes. The command lines are unit-tested; Modal itself isn't.

## Learning

- [ ] **Background review on Claude**: what it saves, and the share of the replay read
  from the prompt cache (checked on GLM only: about 95%).
- [ ] **Session titles from a small model**: Claude should pick Haiku and OpenAI a
  mini model. Checked on GLM, which has no smaller model configured.

## Notes (`[notes]` in the config; built for small local models)

Measured with the evals in `~/workspace/think` (111 personal-notes tasks; `evals/run.py
--agent MAGE --mage-profile core`), against Granite 4.1 8B on llama-server.

- [x] **`search_notes` with embeddings**: hybrid ranking against EmbeddingGemma on
  llama-server `--embeddings`, with dated updates linked under older sections. 111 tasks
  x 5 at T=0.3 (2026-11-30): 89.7 with MAGE's coding prompt and an AGENTS.md; **92.4 ±
  1.2 with `[notes] assistant = true`** (`--mage-profile core-lean`), against 91.4 for
  think's own Python harness, at 4.6 s a task.
- [x] **Embeddings server down**: `search_notes` falls back to keywords and says so
  (unit-tested against a closed port).
- [ ] **`[notes] assistant = true` in the window**: the short prompt replaces the coding
  prompt for every turn; AGENTS.md is still appended (unit-tested, not looked at in the UI).
- [ ] **`run_python` approvals in the window**: it asks like `bash` in normal mode (the
  policy check is unit-tested through `bash`, not clicked through).

## The window (needs a person clicking)

- [ ] **Interrupting a snapshot in the window**: unit tests cover stopping git, but
  pressing esc twice during a slow snapshot (before the first tool, and after the
  reply) hasn't been tried by a person. Check: in a project with a few gigabytes of
  unignored files, interrupt at both points; the prompt should come back at once.
- [ ] **Text selection**: drag-selecting while a reply is still streaming, dragging past
  the top or bottom of the transcript (it doesn't scroll by itself yet), selecting in a
  subagent's transcript, an input method (IME) alongside it, and middle-click paste on
  Wayland. Selecting, copying and pasting are checked on X11 (see Checked).
- [ ] **Resizing and selection on macOS, Windows and Wayland**: checked on X11 only.

- [ ] **Patch review, hunk by hunk**: review mode with a GPT model, untick some hunks
  in a multi-file patch, check only the kept ones are written. The partial write is
  unit-tested; the clicking isn't.
- [ ] **Answering the model's questions**: click options (single and multiple choice),
  type an answer in the prompt, enter and esc. The card is checked by screenshot and
  the headless paths by e2e; the clicking isn't.
- [ ] **Memory panel actions on learned skills**: Keep, Open SKILL.md, Open the session
  it came from, Archive, and ctrl-d. Rendering is checked by screenshot; the actions
  aren't.
- [ ] **Prompt history keeps your draft**: type, press up past several prompts, press
  down back to the draft. Unit-tested.
- [ ] **Prompt box**: dragging the scroll bar thumb, clicking the track, the mouse
  wheel, and typing with an input method (IME). Growth to three rows is checked by
  screenshot.
- [ ] **Language-server errors after `apply_patch`** with a real language server
  installed.
- [ ] **The kanban in the window**: turn it on in Settings, switch with the left bar,
  drag cards between columns and columns to reorder, open a card and change its
  labels, assignees, description and comments, add cards ("+ Add a card") and columns
  ("+ Add a column") and delete them, the ⋯ column menu, and "✦ Send to agent" on a
  column. The home, team, board and card pages, in the web pages' style, are checked
  by screenshot (weston, with the debug hook); the clicking and dragging aren't.
- [ ] **Kanban attachments**: "Attach files…" on a comment and on the description
  (the file picker, several files at once), clicking an image and a document to open
  them, and a large video. Previews are checked by screenshot and the upload and
  download by a unit test; the picker and opening aren't.
- [ ] **Kanban project, board settings and admin pages**: save each form (sign-in
  methods, roles and mappings, agent services, Jira, board sync) and check the server
  kept it. The JSON API behind them is tested (`crates/autokan/tests/api.rs`); the
  forms aren't.
- [ ] **An air-gapped kanban against real local services**: a build without `cloud`,
  with a Keycloak, an LDAP server, a Jira and a GitLab on the local network, works with
  each, and refuses a public address when saving it. The address rule is unit-tested
  and the refusal is tested against the HTTP client; real services aren't.
- [ ] **Signing in to a shared kanban server**: set `kanban_server`, sign in with a
  password, LDAP, and single sign-on through the browser (the localhost callback).

- [ ] **Voice with a real microphone and speakers**: `ctrl-x v` and the talk button
  (including pressing again to stop), `/voice on` with a person saying the wake word
  and a request, Speak replies, Esc stopping speech, and that the assistant doesn't
  hear itself. OpenAI transcription and speech with a real key; Piper, espeak-ng and
  `say` reading an answer; the default inputs on macOS (avfoundation) and Windows
  (dshow). Checked: recording, silence detection, the wake word and whisper.cpp
  transcription on a synthesized recording standing in for the microphone (the
  ignored test `voice::tests::records_hears_the_wake_word_and_transcribes`), and the
  talk control on the prompt line by screenshot.

- [ ] **Desktop control on a real desktop**: Wayland with `grim` and with `spectacle`
  (KDE) and `ydotool`, macOS with `cliclick` (a Retina screen: clicks land where the
  screenshot shows), Windows with PowerShell (and display scaling), and the approval
  card for each action. Checked: X11 on an Xvfb display of its own (screenshot scaled
  from 2560×1600, a click, typing and keys reaching an xterm; the ignored test
  `desktop_control::tests::screenshots_clicks_and_types_on_x11`).

- [ ] **Idle CPU on a real desktop, with the prompt and with a kanban board open**.
  In the test setup (weston nested in Xvfb, software rendering) the window redraws
  about 60 times a second while idle, for two reasons found so far: the prompt's
  blinking caret is an animation, and it redraws the whole window every frame; and on a
  board, the buttons with a hover style (the "+" under each column) get mouse-move
  events whose hover state keeps flipping, so they ask for a redraw each time. Without
  that hover style the board goes quiet. Check `top` with the window idle on KDE and
  on macOS; if it's busy there too, blink the caret on a timer and look into the hover
  flipping.

- [ ] **The Settings page by mouse**: click each section, every switch, choice and
  list (and that the change shows at once and is kept after a restart), every button
  (MCP servers, extensions, skills, AGENTS.md, reload, trust hooks, memory, export,
  usage), connecting a provider in the Providers section (and esc there going back to
  the list, then closing), type in the search, "Open config file", and close by esc,
  the Close link and a click outside. Each section, an open list and a search are
  checked by screenshot; the clicking isn't.

- [ ] **The queued message's remove button**: now a larger, bold, red "×" with a
  background on hover. Check: queue two messages during a turn, see that the "×"
  stands out without crowding the row, and click one to drop just that message.

- [ ] **Long commands on the approval card**: more than 4 lines show the first 4 (each
  cut to one row) and "… N more lines, click to show all"; a click opens the whole
  command in a box up to 80% of the window that scrolls, and another click closes it.
  Check: in normal mode, have the model run a long multi-line command; the Allow and
  Deny buttons stay on screen collapsed, the open box scrolls with the wheel without
  closing, and the next approval starts collapsed.

- [ ] **Background commands in the sidebar**: each row is the id and a coloured state
  (yellow while running, green done, red failed), with no command text; clicking a row
  opens the whole command and the last 200 lines of output (esc or a click outside
  closes it), and "stop" stops it without opening it. Check with a few background
  commands, one long and multi-line, one that fails.

- [ ] **Goal turn limit in Settings → Agent**: 10, 25, 50 or 100 turns, saved to the
  config file; a value set by hand in the file shows as picked. Check: pick 25, start
  a `/goal`, and see "turn 1 of 25" above the prompt; restart and see it kept.

- [ ] **Changing the working directory by mouse**: the directory at the foot of the
  sidebar and on the start screen, with "change…", opens a folder picker; picking one
  moves there as `/cd` does (a new session, its config, models and MCP servers).
  Check on Linux (the XDG portal picker) and macOS: pick a folder, see the location,
  title and sidebar update; cancel the picker and see nothing change; try it during a
  turn and get "Wait for the turn to finish first."

- [ ] **Recovering an interrupted turn doesn't hold up the window**: the repair (which
  snapshots the project) runs in the background; the window opens at once, then tabs
  are restored and the Recover picker opens when it's done. Check: close mage mid-turn
  (kill it) in a big project, relaunch, see the window straight away and the picker a
  moment later, with "reopen_tabs" on and off.

- [ ] **Switching mode during a turn applies at once**: the running turn (and its
  subagents) uses the new mode from its next tool call, sandbox included, and an
  approval already waiting is allowed if the new mode would allow it (commits and
  scheduled jobs still ask). Check: start a turn in normal mode, wait for an approval
  card, type `/yolo`, and see the card go and the command run; then `/normal` and see
  the next risky command ask again.

- [ ] **YOLO mode skips the sandbox**: commands run unsandboxed in YOLO (not with a
  forced build or `require_sandbox`), so writes outside the project go through; the
  sidebar's Sandbox line says "off in YOLO mode". The e2e test covers `mage run`.
  Check in the window: in YOLO, have the model write a file outside the project, then
  switch back to normal and see the sandbox on again.

## Platforms (needs the hardware)

- [ ] **macOS**: CI builds only. The Seatbelt sandbox, the window, and the release
  archive on a real Mac.
- [ ] **Windows**: CI builds only. Git Bash and PowerShell, `taskkill` process cleanup,
  the window, and the release zip.
- [ ] **Self-update with a real signed release**: needs the release signing secret set
  in GitHub Actions.

## Checked

- 2026-11-28: **GLM on Z.ai** (`glm-5.4`): `clear_thinking: false`, `tool_stream`,
  temperature 1.0 and `reasoning_effort` together; `thinking: disabled` on GLM 5.2,
  5.3 and 5.4.
- 2026-11-28: **Learning review on GLM**: wrote a release skill and two memories from a
  real session; a later session loaded the skill and the review patched it.
- 2026-11-28: **`search_sessions` on real sessions** (GLM): found an earlier bug fix
  and a stated preference.
- 2026-11-28: **Prompt box grows with wrapped text** in an open session, capped at
  three rows with the scroll bar (screenshots in the isolated display).
- 2026-11-28: **Session title from the model** (GLM): "Rename most_common to mode".
- 2026-11-28: **`mage run --goal`** (GLM as worker and judge): one turn, judged met
  with the test run as evidence.
- 2026-11-28: **`/review`** of uncommitted changes (GLM): read-only tools only, findings
  with `path:line`, most serious first.
- 2026-12-01: **Send now, resizing, and select/copy/paste** (X11, Xvfb 1024x768 with
  the Muffin window manager, scripted mouse and keys against a local mock provider):
  ctrl-enter on an empty prompt delivers queued messages; it ends a foreground `task`
  wait and a `wait_for_agents` wait within a second, leaving the subagent working; the
  window shrinks to 560x400 and grows again with the prompt still on screen; drag,
  double and triple click, wrapped lines, several messages and tool output copy as
  expected; ctrl-v, ctrl-shift-v, shift-insert and middle click paste.
