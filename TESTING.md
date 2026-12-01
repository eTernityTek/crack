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
  thought signatures sent back: crack doesn't send them yet.
- [ ] **OpenRouter**: cache markers for Claude, Kimi and Qwen. Check that `crack
  usage` shows cache reads on the second request.
- [ ] **Older Claude** (4.5 and earlier): the interleaved-thinking beta with budget
  thinking. Check: a tool-using turn at high effort.
- [ ] **Switching Claude models mid-session**: thinking signed by one model isn't
  sent to the other. Check: a few turns on Sonnet, switch to Opus, continue.
- [ ] **Claude web search** (`web_search = "anthropic"`), including a long search that
  pauses (`pause_turn`).
- [ ] **Learned refusals against real servers**: crack drops a field a server refuses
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

- [ ] **ctrl-x o with real editors**: vim/nvim in each terminal crack knows (kitty,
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

## Learning

- [ ] **Background review on Claude**: what it saves, and the share of the replay read
  from the prompt cache (checked on GLM only: about 95%).
- [ ] **Session titles from a small model**: Claude should pick Haiku and OpenAI a
  mini model. Checked on GLM, which has no smaller model configured.

## The window (needs a person clicking)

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
- 2026-11-28: **`crack run --goal`** (GLM as worker and judge): one turn, judged met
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
