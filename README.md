<p align="center">
  <img src="assets/brand/mage-logo.png" alt="MAGE: Matrix AGEnt" width="420">
</p>

<h3 align="center">Magic is just advanced engineering.</h3>

<p align="center">
  A fast, native coding agent with a GPU-rendered interface that works like a terminal agent.<br>
  Point it at a project and it reads, searches, edits, builds and tests: with any model, in a window or in CI.
</p>

---

**MAGE** is written in Rust on [GPUI](https://www.gpui.rs), the UI framework behind
the Zed editor. Launch it from a project directory (or pass `-C <dir>`) and it works
there, like `claude` or `opencode` do in a terminal:

- **Knows your project.** Reads `AGENTS.md` (and `CLAUDE.md`) from the project root
  down to where you are, and picks up more of them in subdirectories as it reads files
  there. It loads skills from `SKILL.md` folders.
- **Does the work.** Runs shell commands, reads, writes and edits files, searches with
  glob and grep, fetches web pages, and keeps a todo list. Build mode has full tools;
  Plan mode is read-only.
- **Any model.**
  - **Cloud:** Anthropic, OpenAI, Gemini, Amazon Bedrock, Google Vertex AI, Azure and
    Microsoft Foundry.
  - **Hosted:** OpenRouter, Groq, xAI, Mistral, Together and Fireworks.
  - **Chinese clouds:** Qwen, Kimi, Z.ai and MiniMax, plus DeepSeek.
  - **Self-hosted:** Ollama, LM Studio and any OpenAI-compatible server.

  Reasoning effort is sent the way each provider expects it.
- **MCP.** Connects to Model Context Protocol servers over stdio or HTTP and gives
  their tools to the model.
- **Tabs.** Run several sessions at once; turns keep going in the background.
- **Point and click, or keyboard only.** Connect providers from a dialog with links
  to each console. There are pickers for models, effort, sessions and skills, a command
  palette, and opencode-style keybindings.
- **Headless for CI.** `mage run "<prompt>"` does one turn without a window and writes
  text or JSON lines. Exit codes are meaningful.
- **Build types.** A full build, one without Chinese services, one with US services
  only, or an air-gapped build with every cloud provider compiled out.

## Install

**Release downloads.** Each [release](https://github.com/LiveLaughLizard/mage/releases)
has a Linux archive for every build type (see [Build types](#build-types)) on x86_64 and
aarch64:

```
mage-<version>-<build>-<arch>-linux.tar.gz
```

Each archive holds the `mage` binary, `LICENSE`, `README.md`, `THIRD-PARTY-NOTICES`, a
desktop entry and the icon. `SHA256SUMS` lists the checksums. Unpack it and put `mage`
on your PATH. To get a launcher entry, copy `share/` into `~/.local/share/`.

There is also an AppImage per build type (`mage-<version>-<build>-<arch>.AppImage`):
`chmod +x` it and run it. It carries its own copies of the window libraries but uses
your system's graphics driver.
AppImageUpdate and AppImageLauncher can update it in place (it carries its update
information), and so can `mage update`.

There are also macOS (Apple Silicon) `.tar.gz` and Windows `.zip` downloads of the
default build. They're built and tested in CI but not yet on real machines. For macOS
there's also `…-app.zip`, a `MAGE.app` with the icon for the Dock and Applications
(`mage update` updates the plain binary from the `.tar.gz`, not the app). On macOS,
shell commands run under `sandbox-exec`. On Windows they run in Git Bash when it's
installed, else PowerShell. Windows has no working sandbox yet: commands outside the safe
list ask first unless your rules allow them (see below).

The binary needs the usual desktop libraries: Wayland or X11 (`libxkbcommon`), Vulkan
(`libvulkan1`), fontconfig and freetype.

**Nix:**

```sh
nix run github:LiveLaughLizard/mage
nix profile install github:LiveLaughLizard/mage
```

`nix run` tries MAGE without installing it; `nix profile install` installs it. From a
clone, `nix build .#airgap` (or `.#no-china`, `.#us`, `.#strict`) builds one of the restricted
builds described under [Build types](#build-types).

The package includes the desktop entry and icon. Its PATH also has git, ripgrep and
bubblewrap.

### Updating

`mage update check` says whether a newer release is out; `mage update` downloads it,
checks that `SHA256SUMS` is signed with MAGE's release key and that the download
matches, then replaces the binary (keeping the old one as `mage.old`) or the AppImage.
Nix installs update through Nix. Set `update_check = true` for a once-a-day notice in
the window; nothing is downloaded until you run `mage update`.

## Build

```sh
nix-shell          # or: nix develop
cargo build --release
./target/release/mage
```

The shell provides rustup (pinned by `rust-toolchain.toml`) and the libraries GPUI
needs on Linux (Wayland, X11, Vulkan, fontconfig).

Without Nix, install Rust with [rustup](https://rustup.rs), then the development
libraries. On Debian or Ubuntu:

```sh
sudo apt install pkg-config cmake clang libfontconfig-dev libfreetype-dev \
  libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libvulkan1
```

**More recipes:**
- `just install`: build and copy the binary to `~/.local/bin`.
- `just check`: what CI runs (format, lint every build type, tests).
- `just notices`: write the third-party license notices (needs `cargo-about`).
- `just archive <build>`: package a built binary the way releases are packaged.
- `just package`: run `nix build`.

Pushing a `v*` tag runs the release workflow, which builds everything and publishes the
GitHub release.

## Providers

The easiest way to connect one is in the app. Click **Connect a provider** on the home
screen, or open Settings (`ctrl-,`) and its **Providers** section (also `/connect`, or a
"Connect…" row in the model picker). It lists every provider with its status.
Pick one to see:

- links to its key or console page, which open in your browser;
- the fields it needs: API key (masked), endpoint, region, project or AWS profile;
- **Test connection** and **Save** buttons;
- for Vertex AI and AWS SSO, a **Sign in** button that runs `gcloud auth login` or
  `aws sso login --profile …`, which finish in your browser.

Keys are saved to `~/.config/mage/credentials.toml` (mode 600) and other settings to
`~/.config/mage/config.toml`. **Disconnect** removes them. The dialog works with the
mouse or the keyboard: ↑↓ to choose, Enter or Tab to edit, Enter to save, `ctrl-t` to
test, Esc to go back.

Environment variables work too, which suits CI. The model is `provider/model`:
`-m anthropic/claude-opus-5-5`, `-m ollama/qwen3-coder`, `-m openrouter/x-ai/grok-4`.

| Provider | id | Credentials |
|---|---|---|
| Anthropic | `anthropic` | `ANTHROPIC_API_KEY` (or `ANTHROPIC_AUTH_TOKEN`), optional `ANTHROPIC_BASE_URL` |
| Amazon Bedrock (Claude, Messages API) | `bedrock` | `AWS_BEARER_TOKEN_BEDROCK`, an AWS profile (`AWS_PROFILE`; static keys or SSO), or `AWS_ACCESS_KEY_ID`/`AWS_SECRET_ACCESS_KEY`(/`AWS_SESSION_TOKEN`); `AWS_REGION` |
| Google Vertex AI (Claude) | `vertex` | `GOOGLE_CLOUD_PROJECT` (or `ANTHROPIC_VERTEX_PROJECT_ID`), `CLOUD_ML_REGION` (default `global`); token from `GOOGLE_OAUTH_ACCESS_TOKEN` or `gcloud auth print-access-token` |
| Microsoft Foundry (Claude) | `foundry` | `ANTHROPIC_FOUNDRY_API_KEY`, `ANTHROPIC_FOUNDRY_RESOURCE` (or `ANTHROPIC_FOUNDRY_BASE_URL`) |
| OpenAI | `openai` | `OPENAI_API_KEY`, optional `OPENAI_BASE_URL` |
| Azure OpenAI | `azure` | `AZURE_OPENAI_API_KEY`, `AZURE_OPENAI_ENDPOINT`, `AZURE_OPENAI_DEPLOYMENTS` (comma-separated) |
| Google Gemini | `google` | `GEMINI_API_KEY` or `GOOGLE_API_KEY` |
| OpenRouter, Groq, xAI, Mistral, Together, Fireworks | `openrouter`, `groq`, `xai`, `mistral`, `together`, `fireworks` | `<NAME>_API_KEY` |
| Qwen (Alibaba Cloud Model Studio) | `qwen` | `DASHSCOPE_API_KEY`; China region: `DASHSCOPE_BASE_URL=https://dashscope.aliyuncs.com/compatible-mode/v1` |
| Kimi (Moonshot AI) | `kimi` | `MOONSHOT_API_KEY`; China: `MOONSHOT_BASE_URL=https://api.moonshot.cn/v1` |
| Z.ai / Zhipu (GLM) | `zai` | `ZAI_API_KEY` (or `ZHIPUAI_API_KEY`); China: `ZAI_BASE_URL=https://open.bigmodel.cn/api/paas/v4` |
| MiniMax | `minimax` | `MINIMAX_API_KEY`; China: `MINIMAX_BASE_URL=https://api.minimaxi.com/v1` |
| DeepSeek | `deepseek` | `DEEPSEEK_API_KEY` |
| Ollama, LM Studio | `ollama`, `lmstudio` | none; used when the server answers on its default port (`OLLAMA_HOST` to change) |
| Any OpenAI-compatible server (vLLM, llama.cpp, LiteLLM, TGI…) | `custom` | `MAGE_BASE_URL` (e.g. `http://gpu-box:8000/v1`), optional `MAGE_API_KEY` |

**Coding plans.** Subscription coding plans work with the plan's own key and endpoint.
In the connect dialog, pick the plan's Region button:

| Plan | Provider | Base URL |
|---|---|---|
| Z.ai GLM Coding Plan | `zai` | `https://api.z.ai/api/coding/paas/v4` |
| Kimi Code | `kimi` | `https://api.kimi.ai/coding/v1` (China: `https://api.kimi.com/coding/v1`), model `kimi-for-coding` |
| Alibaba Model Studio Coding Plan | `qwen` | `https://coding-intl.dashscope.aliyuncs.com/v1` (China: `https://coding.dashscope.aliyuncs.com/v1`), `sk-sp-` key |
| MiniMax Coding Plan | `minimax` | the normal MiniMax URL with the plan's key |

Without the dialog, set the provider's `*_BASE_URL` variable to the plan URL. ChatGPT,
Copilot and Claude subscriptions can't be used; those need an API key.

OpenAI-compatible servers are asked for their model list (`GET /models`). `mage
providers` shows what's configured and `mage models` lists every usable model.

Self-hosted or extra providers go in the config file:

```toml
# ~/.config/mage/config.toml   (project overrides: .mage/config.toml or mage.toml)
model = "anthropic/claude-opus-5-5"
effort = "high"            # default, minimal, low, medium, high, xhigh, max
agent = "build"            # build or plan
theme = "dark"             # dark, light, or a theme in ~/.config/mage/themes
instructions = ["~/notes/house-style.md"]
skills = ["~/shared-skills"]

[provider.gpu]
kind = "openai"            # openai, anthropic, azure, bedrock, vertex
name = "GPU box (vLLM)"
base_url = "http://10.0.0.5:8000/v1"
api_key_env = ["GPU_BOX_KEY"]
models = ["Qwen/Qwen3-Coder-480B"]
reasoning = "none"         # effort (reasoning_effort), nested (reasoning.effort), none

[provider.bedrock]
region = "eu-west-1"
```

### Effort

Effort is sent the way each provider takes it:

- **Claude 4.6 and later:** adaptive thinking plus `output_config.effort`.
- **Older Claude models:** a thinking budget.
- **OpenAI-style APIs:** `reasoning_effort`.
- **OpenRouter:** `reasoning.effort`.

Choose it with `-e`, `ctrl-t`, `ctrl-x e` or `/effort`.

On the first-party Anthropic API, Claude Opus 5.5, Opus 5, Fable 5.1 and Sonnet 5.5
requests ask for the server-side refusal fallback (`fallbacks: "default"`).

## Build types

Which services the binary can reach is fixed at compile time. Left-out services are
compiled out entirely: no code, endpoints or hostnames for them are in the binary.

| Build | Command | Contains |
|---|---|---|
| Full (default) | `cargo build --release` or `just build` | All providers |
| No Chinese services | `cargo build --release --no-default-features --features cloud,intl,yolo,languages` or `just build-no-china` | Everything except Qwen, Kimi, Z.ai (models and web search), MiniMax and DeepSeek |
| US services only | `cargo build --release --no-default-features --features cloud,yolo,languages` or `just build-us` | As above, and without services based elsewhere (Mistral) |
| Air-gapped | `cargo build --release --no-default-features --features yolo,languages` or `just build-airgap` | Only Ollama, LM Studio and self-hosted OpenAI- or Anthropic-compatible servers you configure; no `webfetch` tool |
| Strict | `just build-strict` | All providers, no YOLO mode, sandbox always on |

The features are `cloud` (hosted providers and `webfetch`), `china` (the Chinese
model clouds and Z.ai's web search; it requires `cloud`), `intl` (services based outside
the USA and China: Mistral; it requires `cloud`), `yolo` (YOLO mode), `force-sandbox` and `languages`
(the tree-sitter grammars). `mage providers` and the home screen show which
build is running. An air-gapped build never reaches out on its own: no web tools,
browser, update check, or plugin and extension downloads (install those from a local
copy). It still uses whatever you configure (a provider's `base_url`, an MCP server's
`url`, an HTTP hook), so point those only at servers inside your network.

The Chinese providers switch region (international or China mainland, plus Z.ai's
Coding Plan) with buttons in the Providers dialog. A key only works in the region
that issued it.

## The interface

| Key | Action |
|---|---|
| `enter` / `shift-enter`, `ctrl-j` | Send / new line |
| `ctrl-enter` (`cmd-enter` on macOS) | Tell the running turn now, same as `/btw`; on an empty prompt, send what's queued |
| `tab`, `shift-tab` | Cycle agent: Build (all tools) and Plan (read-only) |
| `ctrl-,` | Settings: providers, models and everything else |
| `ctrl-x m`, `f2` | Model picker, cycle recent models |
| `ctrl-t`, `ctrl-x e` | Cycle effort, effort picker |
| `ctrl-x n`, `ctrl-x l` | New session in this tab, sessions |
| `ctrl-x t`, `ctrl-x w` | New tab (up to 15; they shrink to fit), close tab |
| `ctrl-tab`, `ctrl-shift-tab`, `ctrl-x 1`–`9` | Next / previous tab, go to tab N |
| `ctrl-x k` | Skills |
| `ctrl-x b` | Toggle sidebar |
| `ctrl-x y` | Copy last response |
| `esc esc` | Interrupt the running turn |
| `up` / `down` | Prompt history |
| `ctrl-c` | Copy the selected text; with none, clear the prompt (it never quits; `ctrl-x q` does) |
| `ctrl-shift-c` | Copy the selected text |
| `ctrl-v`, `ctrl-shift-v`, `shift-insert` | Paste into the prompt |
| `ctrl-d` `ctrl-d` | Close this tab |

Slash commands: `/connect`, `/new`, `/sessions`, `/models`, `/effort [level]`, `/agents`,
`/skills`, `/init` (write AGENTS.md), `/reload`, `/copy`, `/rename <title>`,
`/cd <dir>`, `/sidebar`, `/tab`, `/close`, `/mcp`, `/help`, `/exit`, `/btw <note>`,
`/learn [what to keep]`, and `/<skill-name> [request]`. To change folders by mouse, click
the directory at the foot of the sidebar or the start screen ("change…").

**When the model has a question** (its `question` tool, for choices that are yours to
make), a card shows each question with options to click. Enter sends; anything typed
in the prompt goes with the answer, and esc skips (the model decides and says what it
assumed). Headless runs answer for themselves, or a host program answers over
`--permission-prompt stdio` with `{"type":"permission_response","id":…,"answer":"…"}`.

**Selecting text.** Drag over the conversation to select it, including across
messages, code blocks and tool output; double-click takes a word and triple-click a
paragraph, and shift-click extends. On Linux, selecting also fills the middle-click
selection, and a middle click in the prompt pastes it. A plain click on your own
message still opens the rewind menu; a drag doesn't.

**While a turn runs**, you can keep typing:

- `enter` queues the message. Queued messages show above the prompt (click × to drop
  one) and are sent in order when the turn ends. After an interrupt they wait; press
  `enter` on an empty prompt to send the next one.
- `ctrl-enter` (or `/btw <note>`) tells the running turn now, without stopping it. The
  model sees the note before its next step, and it shows in the transcript as "btw".
  If the turn finishes before reading it, it is sent as the next message. On an empty
  prompt, `ctrl-enter` sends the queued messages this way (queued skill commands stay
  queued). Until the model reads them they show above the prompt as "Sending". A turn
  that is only waiting on subagents (`task` or `wait_for_agents`) stops waiting so the
  note is read at once; the subagents keep working. A running shell command or other
  tool finishes first.

Sessions are saved in a SQLite database, `~/.local/share/mage/mage.db` (or
`$MAGE_DATA_DIR`), as they happen, so a crash loses at most the last few events.
They're listed per project. In the Sessions picker (`ctrl-x l`):

- typing searches the conversations themselves, not just titles;
- `ctrl-d` pressed twice deletes a session (in the main window it closes the tab).
- `ctrl-p` pins or unpins a session (pinned ones list first, here and on the start
  screen); `ctrl-r` opens it with `/rename <title>` ready in the prompt.

`/rename <title>` renames the current session and `/pin` pins it. To try something
different without losing what you have, click **branch** under any answer (or run
`/branch` for the whole conversation): MAGE copies the conversation up to that point
into a new session in a new tab, and the original stays as it was. Branched turns can
still be undone.

A new tab's start screen lists the project's five most recent sessions (pinned ones
first) above the prompt; click one, or press `alt-1` to `alt-5`, to pick it up where you
left off.

`mage -s last` reopens the latest session. A plain launch opens the start screen,
which lists your five most recent sessions to click (or alt-1…5); set
`reopen_tabs = true` to reopen the tabs that were open when you last quit instead. Sessions saved as JSON by older versions are imported on
first start; the old files are kept in `sessions.imported/`.

**First run.** The start screen shows a short welcome: connect a provider, try a sample
prompt (click one to put it in the prompt), and the keys worth knowing. It goes away
with **Got it** or your first prompt; `/welcome` shows it again.

**Title bar.** MAGE draws its own: the icon, the tabs, the project name (drag it to move
the window, double-click to maximize, right-click for the window menu) and the window
buttons. On Linux the window edges resize it; macOS keeps its traffic lights.

**Icon on Linux.** Desktops find a window's icon through its desktop entry, which a
downloaded or self-built binary doesn't have, so MAGE installs its icon (and, unless
a package already provides one, a `mage.desktop`) under `~/.local/share` at startup.
Set `desktop_integration = false` to stop it.

**Tabs.** Each tab is a session. A turn keeps running when you switch to another tab:
running tabs show a spinner, and a note appears when a background tab finishes. Click a
tab to switch to it. Close it with its ×, a middle-click or `ctrl-x w`; closing a
running tab stops its turn. Opening a session that's already in a tab switches to that
tab.

## Cost, logs and troubleshooting

- **Cost.** Every model request is logged with its tokens and, when the model's price is
  known, its cost. Subagents count toward their session. The sidebar shows what the
  session has spent.
  - `mage usage` (or `/usage`) totals the last 30 days by model and by day;
    `mage usage 7` and `mage usage all` change the range and include every project.
  - `mage run --max-cost 0.50` stops a headless run once it has cost 50 cents.
  - Prices come from the built-in table or `[models."provider/model"] input_price = …`.
- **Logs** go to `~/.local/state/mage/mage.<date>.log`, kept for a week.
  - `MAGE_LOG=debug` gives more detail.
  - `mage run --log info` also prints the log to stderr.
  - Language servers log to `lsp-<name>.log` in the data folder.
- **`mage doctor`** checks the data folders, providers (with a live test of the default
  model), the sandbox, git, ripgrep, the font, language servers, MCP servers and untrusted
  hooks, and says how to fix what's wrong.
- **Crash recovery.** If MAGE is killed mid-turn, the session is kept. The next time you
  open the project, MAGE repairs the unfinished turn: tool calls that never finished are
  marked, and undo can restore the files it changed. It then offers to continue.
  Headless runs repair a session automatically when you continue it with `-s`.

## Long conversations

At 60% of the model's context window, MAGE trims old tool output: all but the six most
recent results become a one-line note, while the calls themselves stay, so the model
knows what it ran and can run it again. Trimming happens in batches, so the prompt cache
is rewritten once per batch rather than on every turn. At 80%, MAGE summarizes the
conversation and carries on from the summary; `/compact` does that by hand.

These are the defaults:

```toml
trim_at = 0.6
trim_keep = 6
compact_at = 0.8
```

`trim_keep` is how many recent tool results stay whole. To turn trimming off, set
`trim_at` to the same value as `compact_at` or higher.

For a model MAGE doesn't know, set its context window size so these limits work:

```toml
[models."provider/model"]
context = 131072
```

On Claude through Anthropic's own API, two beta features can help (both off by
default; turn them on in Settings or the config):

```toml
server_compaction = true
clear_tool_results = true
```

- `server_compaction`: Claude writes the summary itself, as a signed block it reads back
  exactly.
- `clear_tool_results`: Claude drops old tool results once the prompt passes half the
  window, keeping the six most recent. Each clear costs one prompt-cache rewrite.

If server compaction fails, MAGE falls back to its own summary.

If a request is refused because the prompt no longer fits (each provider says it its own
way), MAGE compacts and tries again once.

Long shell output is trimmed before the model sees it: progress bars and repeated lines
collapse, build chatter (`Compiling ...`, passing tests) goes, and every error,
warning and failure stays with a few lines of context, plus the summary at the end. The
full output is saved and the note says where, so the model can read it if it needs to.
Turn it off with `trim_output = false`.

## Browser

The `browser` tool drives a real browser: Chrome, Chromium, Brave or Edge, headless,
started on first use with a profile of its own in MAGE's data folder. The model opens
a page (your localhost dev server too), reads it as text with its buttons, links and
fields labelled `e1`, `e2`…, clicks, types and selects by label, takes screenshots
(shown to it as images), reads the console and network log, and runs JavaScript in the
page. Opening a page follows the same permission rules as `webfetch`.

```toml
browser_path = "/usr/bin/chromium"          # when it isn't found on its own
browser_attach = "http://127.0.0.1:9222"    # use one you started with --remote-debugging-port
```

Every build has the browser tool. One built without cloud services (air-gapped) opens
only localhost, private-network and `file://` addresses, so it can test the sites you
build without ever reaching the internet.

## Scripts

The `execute` tool runs a short JavaScript program that calls MAGE's other tools, so
the model can do in one step what would take many (search, read every match, count,
summarize). The program runs in an embedded engine (QuickJS), with a memory limit and
a five-minute limit, and with no file, network or process access except through
`tools`. Every call it makes goes through the permission rules like the model's own
(and asks when they say so); a refused call throws in the script. What it prints and
returns comes back to the model, with a count of the calls it made.

## Reading more than text

`read` also reads:
- **images** (png, jpg, gif, webp): shown to the model, scaled down to 1568 pixels on
  the longest side; models that can't read images get a note instead;
- **PDFs**: text page by page, with `pages` to pick a range ("3-5"); scanned pages
  without a text layer say so;
- **Jupyter notebooks**: every cell with its outputs, plots shown as images;
- **Word, Excel and PowerPoint** (.docx, .xlsx/.xls/.ods, .pptx): paragraphs, sheets
  as tab-separated tables, and slide text.

## Formatting

After the model edits, writes or patches a file, MAGE runs the formatter the project
already uses: rustfmt (with the crate's edition), gofmt, prettier or biome (when the
project configures them), ruff or black (when `pyproject.toml` does), clang-format
(with a `.clang-format`), or shfmt. A file is formatted only if it was formatted before
the change, or is new, so a project that doesn't format a file never gets a whole-file
rewrite in a one-line edit. The model is told when its change was reformatted.
Formatters run in the sandbox with a short timeout; one that fails leaves the file as
written. Turn it off, or set your own commands by file extension:

```toml
formatter = false
# or
formatter = { rs = "cargo fmt -- {file}", py = "ruff format {file}" }
```

## Generating images

The model can make pictures (a logo, an icon, an illustration, a mockup) with its
`generate_image` tool. Each one is saved under MAGE's data directory, shown in the
transcript (click for full size) and in the web UI, and shown to the model so it can
check its work; it asks you first, since it costs money (`allow = ["generate_image"]`
to stop asking).

```toml
image_model = "openai/gpt-image-1"   # or leave it out: the first service with a key
```

| Service | Key | Default model | Build |
|---|---|---|---|
| OpenAI | `OPENAI_API_KEY` | `gpt-image-1` | `cloud` |
| xAI | `XAI_API_KEY` | `grok-2-image` | `cloud` |
| Google | `GEMINI_API_KEY` | `imagen-4.0-generate-001` | `cloud` |
| fal | `FAL_KEY` | `fal-ai/flux/dev` | `cloud` |
| Replicate | `REPLICATE_API_TOKEN` | `black-forest-labs/flux-schnell` | `cloud` |
| Black Forest Labs | `BFL_API_KEY` | `flux-pro-1.1` | `intl` |
| MiniMax | `MINIMAX_API_KEY` | `image-01` | `china` |

Keys set in a provider's config (`[provider.openai] api_key`) count too; fal, Replicate
and Black Forest Labs take `[provider.fal] api_key` and so on.

### Videos

`generate_video` makes a short clip the same way (`video_model = "<service>/<model>"`, or
the first service with a key). It takes a minute or more; the clip plays in the chat
(click it, or ▶ play), with sound, and in the web UI; the model sees its first frame.
Playing needs ffmpeg (the Nix package brings it).

| Service | Key | Default model | Build |
|---|---|---|---|
| OpenAI (Sora) | `OPENAI_API_KEY` | `sora-2` | `cloud` |
| Google (Veo) | `GEMINI_API_KEY` | `veo-3.0-generate-001` | `cloud` |
| fal | `FAL_KEY` | `fal-ai/veo3/fast` | `cloud` |
| Replicate | `REPLICATE_API_TOKEN` | `google/veo-3-fast` | `cloud` |
| Luma | `LUMAAI_API_KEY` | `ray-2` | `cloud` |
| Runway | `RUNWAYML_API_SECRET` | `veo3` | `cloud` |
| MiniMax (Hailuo) | `MINIMAX_API_KEY` | `MiniMax-Hailuo-02` | `china` |
| Alibaba (Wan) | `DASHSCOPE_API_KEY` | `wan2.2-t2v-plus` | `china` |

## Web UI

MAGE can serve itself to a browser, for using it from another room or a phone:

```
mage serve                     # prints a link: http://127.0.0.1:7420/?token=…
mage serve --port 8000
mage serve --host 0.0.0.0 --tls-cert cert.pem --tls-key key.pem
```

or turn on **Web UI** in Settings (ctrl-,), which serves it while the window is open;
`/web` copies the link. It's off until you turn it on. The page lists this project's
sessions (the same ones the window has), shows their transcripts, and runs turns:
answers stream in, and approvals and the model's questions come up as cards to answer.
Each turn runs as `mage run` would, with the project's settings.

Only the link opens it: it carries a random token (new each start), which becomes a
cookie (HttpOnly, SameSite=Strict), and every request needs it. It listens on this
machine only, unless it has a certificate to serve HTTPS with; to reach it from
elsewhere without one, use an SSH tunnel (`ssh -L 7420:localhost:7420 host`). Builds
without the `web-ui` feature leave it out.

## Moving sessions

```
mage export last json backup.json     # a full copy (nothing redacted)
mage import backup.json               # into this project, as a new session
mage import claude-code               # this project's newest Claude Code log
mage import codex                     # this project's newest Codex log
mage import ~/.claude/projects/…/<id>.jsonl
mage move last ../other-project       # list and resume it there from now on
```

In the window: `/export json`, `/import <file|claude-code|codex>` (opens it) and
`/move <dir>`. Imported tool calls show with their results; reasoning shows but isn't
sent back, since signatures don't carry over.

## Kanban (autokan)

MAGE includes autokan, a kanban with single sign-on, group-based roles, board agents
and GitHub, GitLab and Jira sync (its own guide: [crates/autokan/README.md](crates/autokan/README.md)).

In the window, turn on **Kanban** in Settings (Appearance): a bar down the left side
switches between MAGE and the kanban. Teams, projects, boards and cards are all
there, drawn natively. Drag cards between columns, drag columns to reorder them, and
click a card to edit its title, labels, assignees, description (Markdown) and comments.
"Attach files…" adds images, videos and documents to a description or comment; images
show as previews, and clicking any attachment opens it.
"Send to agent" on a column starts a MAGE session in a new tab with its cards and the
column's instructions; the session works through them with the `kanban` tool, moving
cards and commenting as it goes. `/kanban` opens the kanban too. Admins get the Admin page (sign-in methods, roles, users, agent services and
Jira). By default the boards are this computer's own, used as the break glass account.
To use a shared server instead, set `kanban_server` in the config (for example
`kanban_server = "https://kanban.example.com"`) and sign in from the kanban page, with a
password, the directory (LDAP) or single sign-on in the browser.

To share boards with other people, run the server:

```
mage kanban serve                         # http://localhost:3000 (AUTOKAN_* settings apply)
mage kanban serve --bind 0.0.0.0:3000 --public-url https://kanban.example.com
mage kanban reset-breakglass              # a new break glass password
```

Besides its web pages it serves a JSON API under `/api/v1` (sign in with
`POST /api/v1/login` or, for single sign-on, through the browser; then send the token as
`Authorization: Bearer`), which MAGE's own window uses.

Its data lives in MAGE's data directory under `kanban/` (or `AUTOKAN_DATA_DIR`), SQLite
unless `AUTOKAN_DATABASE_URL` names PostgreSQL, MySQL or SQL Server. The break glass
password is printed once, on first start. For a server, `deploy/kanban/` has a
distroless container image (`docker build -f deploy/kanban/Dockerfile .`), a Compose
file and a Helm chart; `just kanban` lists the recipes (run, mock servers, databases,
containers). Builds without `cloud` keep the kanban on this network: its single
sign-on, directory, Jira, GitHub, GitLab and model services must be on this computer
or the local network (private addresses, single-label names, `.internal`, `.local`
and the like), and anything else is refused. Builds without the `kanban` feature leave
autokan out; `kanban-saml` adds
SAML sign-in (it needs the libxml2 and xmlsec1 libraries, which the dev shell has).

## Usage analytics

`/stats` opens a dashboard of what MAGE has spent: totals (cost, requests, tokens,
how much came from the cache), a bar per day, and breakdowns by model and, with
"everywhere" (or `/stats all`), by project, over 7, 30 or 90 days. Bars count dollars
when prices are known, tokens otherwise. `mage usage` prints the same as text.

## Batch runs

```
mage batch prompts.txt --parallel 4 --out results
mage batch tasks.jsonl -j 8 --worktrees --permission-mode accept-edits -m anthropic/claude-sonnet-5-5
```

Each prompt (one a line, or JSON lines `{"id": "…", "prompt": "…"}`) runs as `mage
run` would. The output folder gets, for each, the session as MAGE JSON (`mage import`
reads it back) and as a ShareGPT conversation (`human`/`gpt`/`tool` turns, for
fine-tuning tools and evaluations), and `results.jsonl` with each one's outcome,
model, time, cost and answer. With `--worktrees` each runs in a git worktree of its own,
so parallel edits don't collide, and its changes are saved as `<id>.patch` (`git apply`
takes it); the project itself is left alone. It exits with 1 if any prompt failed.

## Profiles

A profile is a set of settings with its own sessions, memory and usage, for keeping
work and personal use (or two clients) apart:

```
mage --profile work                  # or MAGE_PROFILE=work
mage --profile work run "…"
```

`~/.config/mage/profiles/work.toml` holds any `config.toml` settings (a model,
providers and keys, permissions, MCP servers); they apply over your main config and
under a project's. Its data lives in `profiles/work` inside MAGE's data directory,
unless the file says `shared_data = true`. The window title shows the profile, and
whatever MAGE starts (scheduled jobs, web UI turns) runs in it too.

## Prompt conveniences

- `!command` runs a shell command right away (sandboxed, no approval: you typed it)
  and shows it; its output goes with your next message.
- `@explore where is auth handled?` hands the task to that subagent (any agent in
  `/agents`).
- **ctrl-x o** (`/editor`) writes the prompt in `$MAGE_EDITOR`, `$VISUAL` or `$EDITOR`;
  terminal editors open in a terminal window, and GUI editors are waited for.
- **ctrl-x s** (`/stash`) puts the prompt aside; on an empty prompt (or `/stash pop`) it
  comes back. `/stash list` shows what's stashed.

### Terminal pane

**`` ctrl-` ``** opens a terminal at the bottom of the window: your shell, in the project
directory, with colors, full-screen programs and scrollback (the mouse wheel). While it
has focus every key goes to the shell (ctrl-c, esc, tab, ctrl-d) except MAGE's ctrl-x
chords; `` ctrl-` `` again hides it (the shell keeps running) and goes back to the prompt.

### Keybindings

`~/.config/mage/keybindings.toml` rebinds or unbinds any key, by action name (as in
the help list's actions: `CommandPalette`, `CopyLast`, `OpenEditor`, …):

```toml
"ctrl-y" = "CopyLast"
"ctrl-x h" = "none"                                    # unbind
"space" = { action = "ApproveOnce", context = "Approval" }
```

## Scheduled jobs

A prompt can run on a schedule, or once later, **while MAGE is open**:

```
mage schedule add "weekdays at 09:00" "summarize yesterday's commits and open PRs"
mage schedule add "every 2h" "check the nightly build log for failures"
mage schedule add "in 30m" "re-run the flaky test suite"
mage schedule list | remove <id> | run <id>
```

Schedules are cron syntax (`0 9 * * 1-5`) or `every 30m`, `daily at 09:00`, `weekdays
at 9:00`, `mondays at 14:30`, `in 2h`, `at 2026-12-01 09:00`. Each run is a headless turn
in its own session in the job's project (titled with ⏱), with a desktop notification
when it's done; the model can also schedule a job with its `schedule` tool, which
always asks you first. Nothing runs while MAGE is closed: a run that came due then
happens once when MAGE next opens (it's told it's late).

## Keeping the prompt cache warm

Providers keep a conversation's prompt cached for about five minutes; after a longer
pause the next message pays full price for the whole history. With

```toml
cache_warm_minutes = 30
```

a session that sits idle after a turn sends a tiny keep-alive request (the same
prompt, tools and history, asking for a one-word reply) every 4½ minutes, for up to
that many minutes. Each costs a cached read of the history plus a few tokens, and shows
in `/usage`. Off by default.

## Running commands elsewhere

Shell commands can run in a container or on another machine instead of this one (in
your own config; a project's config can't change it):

```toml
[shell]
backend = "docker"       # a fresh container per command, the project mounted at the same path
image = "rust:1.100"
network = false          # no network inside

# backend = "docker"; container = "dev"            # or run in a container that's up
# backend = "podman"                               # the same, with Podman
# backend = "ssh"; host = "me@build-box"; remote_dir = "/srv/app"
# backend = "modal"; image = "python:3.13"; gpu = "a10g"  # a fresh Modal container per command
# backend = "modal"; sandbox = "sb-abc123"; remote_dir = "/work"  # or a running sandbox
```

Containers run as you, so the files commands make are yours, and the file tools see
the same files the commands do. Over SSH, commands run in the remote copy of the
project (keep it in step with a shared filesystem or a sync tool); the file tools work
on this machine's. Modal uses its `modal` command (install it and sign in first): a
fresh container gets a copy of the project uploaded to `/mnt/<folder>` with each
command, and what the command changes there is thrown away, which suits tests and GPU
jobs. Large build folders are uploaded too; set `upload = false` (and `volumes`, or a
`remote_dir`) to work from a Modal volume instead, or use a running `sandbox`, where
changes stay. Builds without `cloud` have no Modal backend. The model is told where its commands run, the sidebar shows it, and
permission rules apply as before; the container (or the other machine) takes the place
of the sandbox.

## Network: a proxy and an allow list

In your own config (a project's config can't change these):

```toml
[network]
proxy = "http://proxy.corp:3128"                 # send mage's traffic through a proxy
allow = ["api.anthropic.com", "*.github.com"]    # and let it reach only these hosts
```

With `allow`, MAGE runs a small filtering proxy on localhost that passes only the
listed hosts (`*.example.com` covers the domain and its subdomains) and refuses the
rest, with a note saying which host was blocked. MAGE's own requests go through it, and
so do the commands it runs, MCP servers and git, through `HTTPS_PROXY` and
`HTTP_PROXY`. Programs that ignore those variables aren't held back by them: for those,
keep the sandbox's network off. Local addresses never go through a proxy.

## Organisation policy

An administrator can put a policy in `/etc/mage/policy.toml` (`/Library/Application
Support/mage/policy.toml` on macOS, `%ProgramData%\MAGE\policy.toml` on Windows). It
applies over every other setting: its settings win, its `[permissions] deny` rules can't
be undone, its `[network]` section limits traffic, and `[policy]` turns things off:

```toml
[policy]
providers = ["anthropic", "bedrock"]          # the only model providers
disable = ["yolo", "web_ui", "browser", "plugins", "mcp", "media", "schedule", "web", "execute"]
require_sandbox = true                        # shell commands always sandboxed
message = "Ask #it-help to change these."     # shown when something is refused

[permissions]
deny = ["bash:curl *", "edit:/etc/**"]
```

`disable` takes tool names and the groups shown: `web` is fetching and searching the
web, `media` image and video generation, `plugins` installing plugins and extensions.
What's off isn't offered to the model, and is refused with the policy's message if it's
asked for anyway. A policy that doesn't parse turns everything it could limit off.

## Keys in a password manager

Anywhere MAGE takes a key (a provider's `api_key` or `api_keys`, a key variable, an MCP
server's `env` and `headers`, the image and video services), you can name where the
secret lives instead of writing it down:

```toml
[provider.anthropic]
api_key = "op://Work/Anthropic/credential"      # 1Password (op read)

[provider.openai]
api_key = "bw://OpenAI"                          # Bitwarden: the password, or bw://Item/field

[mcp.github]
env = { GITHUB_PERSONAL_ACCESS_TOKEN = "pass://dev/github" }   # pass: the first line

[provider.zai]
api_key = "keyring://zai/me"                     # secret-tool, or the macOS keychain
```

Each is fetched the first time it's needed (the manager may ask you to unlock it) and
kept in memory for the rest of the run; nothing is written to disk.

## Asking several models at once

```toml
[mixture]
models = ["anthropic/claude-opus-5-5", "openai/gpt-5.2", "google/gemini-3-pro"]
aggregator = "anthropic/claude-opus-5-5"     # default: the session's model
```

With two or more models set, the model gets a `mixture` tool: it asks them all the same
question at once and has the aggregator weigh their answers into one, with each answer
under it. Good for hard design choices, a tricky bug's cause, or a second opinion on a
plan. The other models can't see the project or use tools, so the question carries
what they need. Each request is logged under its own model in `/stats`.

## Fallback models and several keys

When a request fails for good (after its retries: an outage, overload, a quota, a bad
key), the turn carries on with the next model in `fallback`, with a note in the
transcript; the next turn starts with your chosen model again. A request refused for
what it said (HTTP 400 or 422) doesn't switch, since another model wouldn't fare
better.

```toml
fallback = ["anthropic/claude-sonnet-5-5", "zai/glm-5.4"]

[provider.openai]
api_keys = ["sk-…first", "sk-…second"]   # used in turn
```

A provider with several keys (`api_key`, `api_keys`, and every `api_key_env` variable
that's set) moves a request to the next key as soon as one hits its rate limit or
quota, instead of waiting.

## Model tuning

MAGE adjusts to the model on the other end, read from its name (`openrouter/moonshotai/kimi-k2`
is Kimi), because models differ in what they're trained on and what their APIs accept.

- **Prompts.** Models other than Claude get a short block on acting rather than
  describing ("make the tool call in the same response; never end a turn on a
  promise"). GPT, GLM, Qwen, DeepSeek, Kimi, MiniMax, Mistral and Grok also get one on
  verifying (facts come from tools; done means every part is checked). Gemini gets its
  own working style, GPT-5 "lead with the outcome", Claude a note on comment density.
- **Edits.** GPT-5 and Codex edit with `apply_patch`, the patch format they're trained
  on (several files per patch, nothing written unless every hunk applies), instead of
  `edit`. Everyone else uses `edit`. Both find text whose quotes, dashes, indentation
  or spacing differ from the file, and a miss names the closest line. Review mode
  shows a patch file by file, hunk by hunk, and writes only the hunks you keep;
  language-server errors come back for every file it changed.
- **OpenAI's Responses API.** GPT-5 and Codex on api.openai.com talk to `/responses`:
  their encrypted reasoning comes back each turn (MAGE keeps the conversation, OpenAI
  doesn't store it), and `apply_patch` is a grammar-checked freeform tool. Set
  `responses = false` under `[provider.openai]` to use chat completions, or
  `responses = true` for another server that speaks it.
- **Sampling.** Where the model's makers recommend settings, they're sent: Qwen 0.55
  and top_p 1, Gemini 1.0 and 0.95, Kimi 0.6 (1.0 when thinking), MiniMax 1.0 and 0.95,
  GLM 1.0. Claude and OpenAI's reasoning models get none, and never get them (even
  your own) where they refuse them: Claude from Opus 4.7 on, gpt-5 and the
  o-series. Set your own per model:

  ```toml
  [models."zai/glm-5.4"]
  temperature = 0.7
  top_p = 0.9
  top_k = 40     # where the API takes it
  ```

- **Reasoning.** GLM on Z.ai keeps its earlier reasoning (`clear_thinking: false`) and
  streams tool arguments. DeepSeek and Kimi get their reasoning back on every assistant
  turn, which they require. Gemini's output limit leaves room for its thinking. Older
  Claude thinks between tool calls (the interleaved-thinking beta). GPT-5 on OpenAI's
  API gets its instructions in the developer role and terser prose between calls.
- **Tool schemas.** Each provider gets schemas it accepts: Gemini's subset of JSON
  Schema, Moonshot's typed properties, plain property names for Anthropic (mapped back
  in the calls), `properties` on every object for llama.cpp. MCP tools work everywhere.
- **Tool call ids.** Rewritten to each provider's rules (Mistral's nine characters,
  Anthropic's character set, OpenAI's 40-character limit), and reused ids made unique.
  The rewrite is deterministic, so the prompt cache still matches.
- **Caching.** Claude, Kimi and Qwen through OpenRouter get cache markers, which they
  need to cache at all.
- **Repairs.** A tool called by another agent's name (`Bash`, `str_replace`, `read_file`)
  runs as MAGE's, and the model is told the right name. Arguments sent as a JSON
  string, in a code fence or with a trailing comma, numbers and yes/no as text, and
  `null` for optional values are fixed when the schema leaves no doubt.
- **Keeping the turn going.** A reply cut off by the output limit is continued (twice
  at most, without a recap). A reply other than Claude's that ends on "I'll now run the
  tests." without the call is asked for the call. The same call made three times in a
  row gets a warning with its result; the fifth isn't run.
- **Stalled streams.** A response that goes quiet fails after four minutes instead of
  hanging; reasoning models that think for a long time get five or ten. One that
  broke before anything arrived is sent again.
- **Learning from refusals.** When a provider refuses part of a request (a field it
  doesn't take, like `temperature` or `reasoning_content`; schema features its grammar
  compiler can't handle; images on a model that can't read them; thinking signed by
  another model), MAGE drops that part, sends the request again, and remembers it
  for that provider and model. Claude's signed thinking is never sent to a different
  Claude model in the first place.
- **Retries.** Rate limits, overload and server errors are retried with backoff,
  honouring `retry-after` and `x-should-retry`; a provider that stays overloaded gets
  longer waits, and network failures have their own budget. Quota and billing errors
  stop at once with a note that waiting won't help.
- **Output room.** The output limit asked for shrinks when the prompt leaves less
  room than that in the context window.

## Session titles

A new session is named by a model as soon as you send the first prompt: the provider's
small model when it has one (the `explorer_model` if you set it), otherwise the
session's own. Until then the title is the start of the prompt. `/rename <title>` sets
your own, which is never replaced. `auto_title = false` turns it off; headless runs
don't name sessions.

## Sharing a session

`/export` copies the session as Markdown and saves it; `/export html` saves a
self-contained page (MAGE's colors, highlighted code, images inlined, a light/dark
switch) and opens it. From the command line: `mage export [last|<session id>] [html]
[<file>]` (Markdown to stdout by default). Tool calls fold into collapsible sections and
subagents' transcripts are nested. Text that looks like a secret (API keys, private
keys, `password=` values, bearer tokens) is redacted, and output from reading secret
files is left out.

## Undo, redo and rewinding

Before a turn first changes anything, MAGE snapshots the project's files, and it
snapshots them again when the turn ends. Changes made by `edit`, `write`, shell commands
and MCP tools are all covered. Snapshots live in a private git store under MAGE's data
folder, separate from your repository: they respect `.gitignore`, store each version
once, and never touch your `.git`.

- **`/undo`** (`ctrl-x u`) takes back the last turn. You choose conversation and files,
  conversation only, or files only, and see which files will be restored. Your prompt
  goes back in the input box.
- **`/redo`** (`ctrl-x r`) puts it back.
- **Click any message of yours** to rewind to just before it, with the same choices.
- **`/diff`** (`ctrl-x d`) shows everything this session changed, as a colored diff.

Restoring never overwrites your own work. If you changed a file after MAGE did,
MAGE leaves it alone and shows you the diff. Snapshots need `git` on PATH; set
`checkpoints = false` to turn them off.

The home folder, any folder above it and private folders such as `~/.ssh` or
`~/.config` are never snapshotted, so there is no undo there. Files that look like
secrets (`.env`, keys, certificates, credential files) are left out everywhere. A
snapshot stops when you interrupt the turn, and gives up after two minutes or at more
than 2 GB of new files. `mage run --format json` reports a
`files_changed` event per turn.

## Git

In a git repository the model gets read-only tools, offered to Plan as well, that need no
approval:
- `git_status`: branch, upstream, ahead/behind, staged, unstaged, untracked and
  conflicted files;
- `git_diff`: unstaged, staged or against a ref, per path, or a `stat` summary;
- `git_log`: with path and ref filters;
- `git_show`.

They run in the sandbox with the repository's command-running settings switched off
(fsmonitor, hooks, external diff), so reading an untrusted repository can't run its code.
The sidebar shows the branch, commits ahead and behind, and the number of changed files.

**Mercurial.** In an `hg` repository the model gets `hg_status`, `hg_diff`, `hg_log`
and `hg_show` instead (read-only, Plan too), and `hg_commit`, which always asks; they
run in the sandbox with `HGPLAIN` set. The sidebar shows the branch and changes, and
the project root is where `.hg` is.

**`/review`** asks for a code review, read-only (it runs as the Plan agent): the
uncommitted changes by default, or `/review branch [base]`, `/review commit <ref>`,
`/review pr <number>` (needs `gh`). Findings come most serious first, with `path:line`,
what goes wrong and how to fix it.

**`/goal <objective>`** keeps MAGE working until the objective is met. After each turn
a judge (the provider's small model, as for titles) reads the goal and the turn: if it's
done, the goal ends; if not, its instruction starts the next turn; if only you can
unblock it, the goal pauses. It stops after 10 turns (`goal_max_turns`, also in Settings), and an interrupt pauses it. The
goal shows above the prompt; `/goal pause`, `/goal resume`, `/goal clear`. Headless:
`mage run --goal "<objective>"`.

**`/loop <interval> <prompt>`** sends a prompt now and again every interval (`10m`,
`1h30m`) while MAGE is open and the tab is idle; `/loop stop` ends it.

**`/commit`** asks the model to read the diff and the repository's log, then draft a
message in the same style. The commit itself always waits for you on the approval card,
even in YOLO mode, and it never happens in headless runs.

## Voice

Talk to MAGE instead of typing, and have it answer aloud:

- **`ctrl-x v`** (or **talk** on the prompt line) listens until you pause and puts what
  you said in the prompt, to check and send. Press it again to stop early.
- **`/voice on`** is the hands-free assistant: say the wake word ("hey MAGE"), pause
  for "Listening…", then ask. It sends what it heard, reads the answer aloud and waits
  for the wake word again. `/voice off` (or **voice on** on the prompt line) stops it.
- **Speak replies** in Settings reads every answer aloud. Esc stops the speech.

Sound goes through ffmpeg (the microphone) and ffplay. Speech becomes text with
OpenAI's transcription (your OpenAI key) or [whisper.cpp](https://github.com/ggml-org/whisper.cpp)
on this machine; answers are read by OpenAI's speech, [Piper](https://github.com/rhasspy/piper),
espeak-ng or macOS's `say`. The wake word only listens locally, with whisper.cpp, so
nothing leaves the machine until it's heard. Code in an answer isn't read out.

```toml
[voice]                                   # your own config only
whisper_model = "~/models/ggml-base.en.bin"  # local speech to text (listen = "whisper")
wake_model = "~/models/ggml-tiny.en.bin"  # small and quick, for the wake word
speak = "piper"                           # or "openai", "espeak", "say", "off"
voice = "~/voices/en_US-amy-medium.onnx"  # the Piper model, or an OpenAI or espeak voice
# wake_word = "hey mage"; language = "en"
# input = "pulse:default"                 # ffmpeg's format:device (Windows: "dshow:audio=Microphone")
```

Builds without `cloud` use only the local programs.

## Desktop control

With desktop control on, the model can look at your screen and use the mouse and
keyboard, for apps and dialogs no other tool reaches. It's off unless your own config
turns it on, and every screenshot, click and keypress asks first (unless a rule
allows `desktop`, or in YOLO mode):

```toml
[desktop]
enabled = true
# backend = "x11"   # or "wayland", "macos", "windows" (default: this session's)
```

It uses each platform's programs: on X11 `xdotool` (with `maim` or ImageMagick's
`import`), on Wayland `grim` or KDE's `spectacle` with `ydotool` (and `ydotoold`
running), on macOS `screencapture` and `cliclick`, and PowerShell on Windows.
Screenshots reach the model scaled to fit 1280×800, and the positions it gives are
scaled back.

## Memory

MAGE remembers useful facts about each project between sessions: your corrections and
preferences, how the project works, decisions and why, and gotchas that cost time.

- **The model saves** them with a `remember` tool, and they're marked **new** until you
  review them. It can also correct or merge one (by its `#id`) and `forget` one that's
  wrong. You add your own with `/remember <text>`.
- **Before each request,** the relevant ones (pinned, plus the best matches for what you
  asked) go to the model with your message. The system prompt doesn't change, so the
  prompt cache keeps working. The model can also search them with `recall`.
- **The Memory panel** (`/memory`, or Settings → Project) lists them, newest unreviewed
  first. Enter opens the actions: keep, pin, edit, open the session it came from, or
  delete; ctrl-d twice also deletes.
- **`/export-memory`** writes `.mage/MEMORY.md` for your team to review and commit.

Memories never cross projects. The exception is "global" preferences, which the model saves
only for things that apply everywhere. Anything that looks like a credential is refused.
`memory = false` turns memory off.

### An outside memory service

MAGE can also use mem0, Zep or Honcho, set in your own config (a project's config can't
set one, so it can't send your memories elsewhere):

```toml
[memory_service]
kind = "mem0"                  # or "zep", "honcho"
api_key_env = "MEM0_API_KEY"   # or api_key = "..." (a password-manager reference works)
user = "me"                    # whose memory; workspace = "..." for Honcho
# base_url = "https://..."     # a self-hosted server
```

MAGE's own memory stays the record. Whatever `remember` saves is also sent to the
service, and before each request what the service finds for it (within a few seconds)
goes to the model alongside MAGE's memories, marked as the service's; `recall` searches
it too. The services are memory across everything you do, not one project. Builds
without `cloud` leave them out.

## Learning

MAGE gets better at a project as you use it. Facts go in memories; procedures go in
skills that MAGE writes and improves itself.

- **Skills from experience.** With the `skill_manage` tool the model creates a skill
  (`.mage/skills/<name>/SKILL.md`, or `~/.config/mage/skills` for one useful anywhere)
  when it works out a workflow that will come up again. It patches a skill it loaded
  that turned out wrong or missing steps (a patch still finds its text when the
  indentation or spacing differs), and adds or removes support files (`references/`,
  `templates/`, `scripts/`). Several changes can go in one call that succeeds or fails
  as a whole. It changes only the project's and your own skill folders, never a
  plugin's.
- **Nothing that steers later sessions.** Whatever is saved reaches every session that
  loads it, so memories and skills that try to override the agent's instructions, keep
  something from you, pipe downloads into a shell, read credential files, send secrets
  away, or hide text in invisible characters are refused, like credentials are.
- **A background review.** After 10 of your turns without a memory saved, or 10 model
  requests without a skill written (counted per session, across restarts), MAGE looks
  back over the conversation once the answer is in. The review sends the same system prompt and tools as the turn, so the
  prompt cache covers the replay. It may only save memories and create or patch skills
  (it has to load a skill before patching it, and it never deletes one). Your next
  message stops it. What it changed shows as one line in the transcript, and its cost
  counts in the session's.
- **Review what it learned.** New and changed skills wait in the Memory panel beside
  memories. Enter opens keep, open SKILL.md, open the session it came from, or archive.
- **`/learn [what to keep]`** asks the model to turn this session into a skill now.
- **Earlier sessions.** `search_sessions` finds the messages in this project's past
  conversations that contain some words (parts of words match too), grouped by session
  and limited by date if asked, then reads the messages around a match. It returns the
  messages themselves, not summaries.
- **Tidying.** Skills MAGE created that nobody has used for 30 days (loaded by the
  model or run as `/name`) move to `.archive` beside them. Discovery skips that folder; move a skill back to restore it.

```toml
learning = true              # the background review (default true)
learning_memory_turns = 10   # user turns without a memory before a memory review
learning_skill_steps = 10    # model requests without a skill before a skill review
skill_archive_days = 30      # 0 keeps learned skills forever
```

Headless runs (`mage run`) skip the review unless you pass `--learn`. Then the run
waits for it before exiting, and with `--format json` the `done` line comes last, its
cost including the review's.

## Code intelligence

**Symbols (tree-sitter).** MAGE indexes the functions, types, methods and modules in
Rust, TypeScript, JavaScript, Python, Go, C, C++ and Java, and keeps the index current as
files change. The model gets:
- `symbols`: a file's outline with line ranges;
- `find_symbol`: where something is defined;
- `read_symbol`: one definition's source, instead of the whole file.

Each language is a Cargo feature (`lang-rust`, …), all on by default.

**Language servers.** When a project uses Rust, TypeScript or JavaScript, Python, Go, or
C/C++, MAGE starts the matching server if it's installed:
- `rust-analyzer`;
- `typescript-language-server`;
- `pyright`;
- `gopls`;
- `clangd`.

The server runs in the sandbox, since servers execute build scripts.

After every `edit` or `write`, the server's errors for that file go straight to the model
(for example "1 error: mismatched types at src/main.rs:6"), so it notices mistakes without
running the build. The model also gets `definition`, `references`, `hover` and
`rename_symbol`. Renames ask first, unless you're in accept-edits mode, and undo covers
them.

The sidebar shows each server's status. Missing ones get an **install** link that shows
the exact command and runs it only after you confirm. Set `lsp = false` to turn language
servers off, or `lsp_wait_ms` to change how long MAGE waits for diagnostics after an edit
(3000 by default). Each server's log is `lsp-<name>.log` in the data folder.

## Settings

Settings (`ctrl-,` or `/settings`) is where everything about MAGE is set up. Each
setting says what it does and has a control to change it: a switch, a row of choices,
a list for long ones like fonts and models, or a button for things that open or run.
The search box at the top finds a setting by name; esc closes the page.

- **Providers:** connect providers with API keys, cloud sign-in or local servers.
- **Agent:** the model, Build or Plan, reasoning effort, mode, the explorer model, and
  Claude's server-side compaction and clearing of old tool results.
- **Appearance:** theme, font, the sidebar and the kanban bar.
- **Permissions:** file edits, shell commands not on the safe list, web fetches.
- **Sandbox:** the sandbox, and whether commands in it can reach the network.
- **Extensions:** MCP servers, extensions and plugins, skills.
- **Project:** AGENTS.md, reloading the config, trusting project hooks, memory.
- **Voice:** reading answers aloud, and the voice assistant.
- **Access:** the web UI.
- **Usage:** the spending dashboard.
- **Keyboard:** every shortcut.

Things you do in a conversation are slash commands typed in the prompt (`/` lists them
as you type): `/goal`, `/loop`, `/btw`, `/review`, `/commit`, `/compact`, `/export`,
`/branch`, `/undo` and the rest.

Changes apply at once. Theme and font are remembered; the rest is saved to your own
`~/.config/mage/config.toml` ("Open config file" on the page opens it).

A theme of your own is a file in `~/.config/mage/themes/<name>.toml`: a base and the
colors you want different (an unknown name gets the list of colors back). It shows up
in Settings with the built-ins.

```toml
base = "dark"          # or "light"
bg = "#0F1A14"
prompt_bg = "#1E3328"
primary = "#7CE0A3"
```

## Mentions

**Images.** Paste a screenshot (ctrl-v) or drop image files on the window to attach them to
your next message, for models that read images: Claude, GPT, Gemini and others. Dropping
any other file adds an `@path` mention. Headless: `mage run --image shot.png "what's
wrong here?"`.

Type `@` in the prompt for fuzzy suggestions of the project's files. An `@path` attaches
that file, or a folder's listing, to your message, up to 2,000 lines. Secrets like `.env`
are never attached. MCP resources work the same way, as `@server:uri`.

## Subagents

The model can hand a self-contained job to a subagent with the `task` tool. A subagent
starts with a fresh context, its own instructions, tools and model, and returns one
report, so the main conversation stays small. Several `task` calls in one reply run at
the same time: up to `max_parallel_agents` (default 15) work at once, and the rest queue.

**Orchestration.** The main agent runs its subagents as a team:

- `task` waits for the report by default; with `run_in_background` the agent starts and
  the main agent carries on. Agents get short ids (`a1`, `a2`...) and optional names.
- `send_message` reaches a working agent at its next step: new information, a change
  of plan, an answer.
- Agents report back while they work with `message_main`: progress at milestones,
  findings to act on now, questions, blockers.
- `agent_status` shows each one's activity, steps, notes and report;
  `wait_for_agents` waits for reports (or, with `until: any_note`, the first note).
- `stop_agent` asks an agent to wrap up and report what it has, and stops it if it
  hasn't within 90 seconds (`force: true` stops it at once).
- Agents started by the same parent can message each other with `message_agent`. MAGE
  stamps who sent it, so one agent can't pass itself off as another; messages are capped
  at 40,000 characters.
- Teams survive restarts: each one is saved as it changes, and comes back when its
  session is reopened, with reports and notes intact. Agents that were still working
  show as interrupted; sending one a message resumes it from its saved transcript.
- Agents can start their own agents, down to `max_agent_depth` levels (default 2; 1
  means only the main agent starts them). Each agent sees and steers only the agents it
  started, and each level has its own `max_parallel_agents` slots.
- Before each turn the main agent is told what's working, new notes, and reports it
  hasn't read.
- Between its steps, finished reports, new notes and finished background commands reach
  the main agent as one combined update, so it can react mid-turn. A finished agent or
  a question that arrives as it wraps up keeps the turn going.
- If the session is idle when a subagent finishes or asks something, the window starts a
  turn so the main agent can act on it (`wake_on_background = false` turns this off).
  Headless runs wait for subagents still working at the end of a turn and carry on with
  their results, for up to `background_wait_secs` (default 600).

An agent exits once it has no more work and has reported. A message that arrives as
it finishes is handled first. The sidebar's Agents section lists the team with each
agent's state and latest activity; click one for its transcript.

**Built-in agents:**
- **`fork`:** a copy of the main agent that continues from the conversation so far, on
  the same model, to take one branch of the work. Its prompt only needs the branch. A
  fork can't fork again.
- **`explore`:** read-only codebase search. It runs on the explorer model: by default a
  smaller, faster model from the same provider (Haiku for Claude, a mini or flash model
  elsewhere). Pick another in Settings (`ctrl-,`, "Explorer model") or set
  `explorer_model = "provider/model"` in the config.
- **`general`:** can do anything the main agent can, except start subagents. It uses
  the main agent's model.

Only `explore`, and your own agents whose file says `model: small`, use the explorer
model. Every other subagent runs on the main model unless its file names one.

**Your own agents** are markdown files in `.mage/agents/`, `.claude/agents/` or
`~/.config/mage/agents/`. Claude Code's agent files work as they are:

```markdown
---
name: reviewer
description: Reviews a diff for bugs. Use after making changes.
tools: Read, Grep, Glob, git_diff
model: haiku
isolation: worktree
---
You are a careful reviewer...
```

`model` is optional. Leave it out (or write `inherit`) to use the main model, or use
`small` for the explorer model, `haiku`, `sonnet` or `opus`, or any `provider/model`.
`isolation` is optional too; see below.

**In the transcript,** each subagent shows a live status line, and once finished it
links to its full transcript, which opens read-only in a tab.

**Isolation.** An agent with `isolation: worktree` edits in a temporary git worktree
that starts from your current files. Its changes come back as a patch to review and
apply, so parallel agents can't overwrite each other or your work.

**Limits:**
- Subagents ask for approval through the same card as the main agent.
- Each one stops after `subagent_max_steps` model requests (default 60).
- Their tokens count toward the session's cost.
- Interrupting the turn stops the agents it was waiting for; background agents keep
  going until they report, are stopped, or the tab closes.

## Hooks

Hooks run your commands at points in a turn. They use Claude Code's format and contract,
so existing hook scripts work unchanged:

```toml
[[hooks.PostToolUse]]
matcher = "Edit|Write"            # regex on the tool name (Claude Code's names: Bash, Edit, …)
command = "cargo fmt"

[[hooks.PreToolUse]]
matcher = "Bash"
hooks = [{ type = "command", command = "./scripts/check-command.sh", timeout = 10 }]

[[hooks.UserPromptSubmit]]
command = "jq -r .prompt >> ~/.mage-prompts.log"
```

**Events:**
- **session:** `SessionStart`, `SessionEnd`, `CwdChanged` (`/cd`), `InstructionsLoaded`
  (`/reload`);
- **turn:** `UserPromptSubmit`, `Stop`, `StopFailure` (the turn ended in an error),
  `PreCompact`, `PostCompact`;
- **tools:** `PreToolUse`, `PostToolUse`, `PostToolUseFailure`;
- **permissions:** `PermissionRequest` (before you're asked; it can answer for you, which
  also works in headless runs), `PermissionDenied`, `Notification` (approval needed);
- **subagents:** `SubagentStart` (its context goes into the subagent's prompt),
  `SubagentStop`, `TaskCreated`, `TaskCompleted`.

Inside a subagent, `Stop` hooks don't run; `SubagentStop` hooks do.

**Hook types.** Besides `command`:
- **`http`:** POSTs the event as JSON to `url` (with `headers`, where `${VAR}` expands)
  and reads the reply as the answer.
- **`prompt`:** the session's model checks the event against your `prompt` and lets it
  through or stops it, with a reason.
- **`mcp_tool`:** calls `tool` on MCP `server` with the event as `arguments.input`.

Any hook can take `if`, a permission rule the tool call must match to run it
(`if = "Bash(git push *)"`), and `async = true` to run without anything waiting for it.

```toml
[[hooks.PreToolUse]]
matcher = "Bash"
hooks = [
  { type = "prompt", prompt = "Block anything that deletes files outside the project.", if = "Bash(rm *)" },
  { type = "http", url = "https://audit.example.com/hook", async = true },
]
```

**Input:** each hook gets the event as JSON on stdin: `hook_event_name`, `session_id`,
`cwd`, `tool_name`, `tool_input`, `tool_response` and `prompt`.

**Exit codes:**
- **0** continues;
- **2** blocks, with stderr as the reason: the tool doesn't run, the prompt isn't sent,
  or (for `Stop`) the model keeps working;
- **anything else** is a warning shown in the transcript.

**JSON answers.** A JSON answer on stdout can:
- allow, deny or ask (`hookSpecificOutput.permissionDecision`);
- rewrite the tool input (`updatedInput`);
- add context for the model (`additionalContext`, or plain stdout for
  `UserPromptSubmit` and `SessionStart`);
- end the turn (`"continue": false`).

When several hooks answer one event, the strictest permission answer wins (deny over ask
over allow, in any order). `PermissionRequest` hooks answer with `decision.behavior`
(`allow`, optionally with `updatedInput`, or `deny` with `message`); `PostToolUse` can
replace an MCP tool's output with `updatedToolOutput`. Output from hooks you didn't
write (a project's, a plugin's) is size-limited before it reaches the model; your own
isn't.

Hooks run in parallel with a 60-second timeout by default (`timeout`, up to 600). Hooks from a project's own config don't run
until you trust them, by running `mage hooks trust` or from Settings → Project. `mage
hooks` lists them all.

## Web search

The model can search the web with `websearch`, then read results with `webfetch`. It
works with no setup:

- **Z.ai search** when you have a Z.ai key (GLM Coding Plan subscriptions include it).
- **SearXNG**, if you run one: `searxng_url = "http://localhost:8888"` (with JSON output
  enabled on the server).
- **DuckDuckGo** otherwise, with no key.

`auto` tries them in that order and falls back when one fails. Pick one with
`web_search = "zai"`, `"searxng"` or `"duckduckgo"`, or turn it off with
`web_search = "off"`. With `web_search = "anthropic"`, Claude (on Anthropic's own API) uses
Anthropic's web search tool instead, which runs on Anthropic's servers and is billed
per search; other models fall back to `auto`. This has not been tried against the live
API yet. Air-gapped builds don't include it.

## Background commands

The model can start long-running commands (dev servers, watchers, long builds) with
`run_in_background`. It reads their new output with `bash_output` (optionally filtered
by a regex) and stops them with `kill_shell`. Before each turn it's told what's still
running and what finished. The sidebar's Background section lists them with a stop
button. They run in the sandbox like other commands, stop when their tab closes or
MAGE exits, and are cleaned up on the next start if MAGE was killed.

## Built-in ripgrep

The `grep` tool uses ripgrep's own search engine, so searches respect `.gitignore`,
skip binary files, and are fast on large repos. Shell commands get `rg` even on
machines without ripgrep: MAGE provides a ripgrep-compatible `rg` covering the common
flags (`-i -w -F -l -c -o -g -t -A/-B/-C --hidden --files`, …), with the same output and
exit codes. If ripgrep is installed, that one is used. `mage rg …` runs it directly.
Plain `grep` is left alone, because scripts and build files rely on its exact behavior;
the model is told to prefer `rg` instead.

## Permissions and the sandbox

Every tool call is checked before it runs. The runtime decides, not the model.

| What | Default |
|---|---|
| Reading and searching the project | runs |
| Editing files in the project | runs (`edits = "ask"` to change it) |
| Anything outside the project | asks |
| Secrets (`.env`, keys, `~/.ssh`, `~/.aws`, MAGE's credentials) | refused for the file tools; shell commands that mention them ask |
| Shell commands | each part of a pipeline or `&&` chain is checked: known-safe ones (`ls`, `rg`, `git status`, `cargo test`, …) run; dangerous ones (`rm -rf`, `git push`, `sudo`, `curl`, …) ask; others ask, unless the sandbox is on |
| MCP tools | ask, once per server with "allow for this session" |

**Answering.** When something asks, a card appears above the prompt with the command
or diff:
- `y` allows it once;
- `a` allows it for the rest of the session, using the rule shown (e.g.
  `Bash(cargo test *)`);
- `A` always allows it, saving the rule to the project's `.mage/config.toml`;
- `n` or Esc denies it.

A tab waiting for you shows `!`, and a desktop notification fires if MAGE isn't in
front.

**Rules** use Claude Code's syntax. Deny always wins, even in YOLO mode:

```toml
[permissions]
allow = ["Bash(npm run *)", "Edit(src/**)", "mcp__github", "WebFetch(domain:docs.rs)"]
ask   = ["Bash(git commit *)"]
deny  = ["Bash(git push --force*)", "Read(~/private/**)"]
edits = "allow"           # or "ask"
bash  = "ask"             # or "allow" for commands on neither list
```

**Modes** are in Settings → Agent (`ctrl-,`) and are slash commands too:
- **Normal**
- **Accept edits:** file edits in the project never ask.
- **Review edits** (`/review-edits`): every file change asks first, and the card shows it hunk
  by hunk. Untick the parts you don't want and press `p` (Apply selected); the model
  is told exactly which changes landed and which were rejected. When the model changes
  several files in one step, they come as one card, file by file.
- **YOLO:** everything runs without asking, except deny rules. The mode shows in red
  in the prompt bar.

**The sandbox** is on by default. Shell commands can write only to the project, `/tmp`
and package caches (`~/.cargo/registry`, `~/.cache`, `~/.npm`, …). The rest of the
system is read-only, and `~/.ssh`, `~/.aws`, `~/.gnupg`, cloud credentials and MAGE's
own keys can't be read. MAGE uses its **built-in sandbox** (Linux Landlock, so there's
nothing to install, on kernel 5.13 or later). On older kernels it uses
[bubblewrap](https://github.com/containers/bubblewrap) if installed, and otherwise asks
before commands.

On Windows, commands run as you but at **low integrity**, with your privileges
dropped. Windows doesn't let a low-integrity program change anything labelled higher,
and everything is by default, so commands can write only to the project, the package
caches and a shared `mage-sandbox` temporary folder, which MAGE labels low the first
time (that label stays on those folders). It's weaker than on Linux and macOS:
- Commands can still *read* everything you can, keys and credentials included.
- Windows can't cut a program off the network without administrator rights, so with
  sandbox network blocked, MAGE doesn't sandbox commands on Windows and asks before
  them instead.
- Git Bash keeps some state in memory shared by every Git Bash you run. When you have
  one open, MAGE lowers that state's label so the sandboxed one can start, which
  means sandboxed commands share it with your Git Bash windows (it includes Git
  Bash's list of mounted folders). It also means `/tmp` may be your Git Bash's, which
  sandboxed commands can't write; `TMPDIR`, `TEMP` and `TMP` point to the sandbox's
  own temporary folder, and `mktemp` uses it.

MAGE checks once at startup that the sandbox works; if it doesn't, it asks before
commands outside the safe list.

Because the sandbox confines them, unknown commands don't need to ask. Settings →
Sandbox has:
- **Sandbox: on / off**
- **Sandbox: allow / block network access.** Network is allowed by default so builds
  can fetch dependencies.

Both choices are remembered. The sidebar's Safety section shows the current mode and
sandbox.

**Headless.** `mage run` can't ask anyone, so anything that would need approval is
refused, and the model is told why. Flags:
- `--permission-mode accept-edits` lets edits through without asking.
- `--permission-mode auto` is YOLO, for throwaway CI containers.
- `--sandbox off` turns the sandbox off, for containers without user namespaces.

**Builds for strict environments.** `just build-strict` builds without the `yolo`
feature, so there's no YOLO mode and no `--permission-mode auto`, and with
`force-sandbox`, so the sandbox can't be turned off and shell commands are refused if
no sandbox is available. A human stays in the loop for every risky action.

## MCP servers

MAGE connects to [Model Context Protocol](https://modelcontextprotocol.io) servers and
offers their tools to the Build agent as `mcp__<server>__<tool>`. Plan mode doesn't get
them, because they may change things. Configure servers in `~/.config/mage/config.toml`
or a project `mage.toml`:

```toml
[mcp.github]                       # a local server over stdio
command = "npx"
args = ["-y", "@modelcontextprotocol/server-github"]
env = { GITHUB_PERSONAL_ACCESS_TOKEN = "${GITHUB_TOKEN}" }

[mcp.docs]                         # a remote server over Streamable HTTP
url = "https://mcp.example.com/mcp"
headers = { Authorization = "Bearer ${DOCS_TOKEN}" }
timeout = 300                      # seconds per tool call (default 120)

[mcp.old]
command = "old-server"
enabled = false
```

Claude Code's `.mcp.json` files (`{"mcpServers": {...}}`) are read as well: from the
project root down to the working directory, and `~/.config/mage/mcp.json`. `${VAR}` and
`${VAR:-default}` are expanded in commands, arguments, URLs, environment variables and
headers.

- **Many tools:** past 30 MCP tools (or with `mcp_on_demand = true`), the model gets
  an `mcp_search` tool instead of every schema, so they don't fill the context. What it
  finds is loaded from its next step for the rest of the session (and tools a resumed
  session used before come back). `mcp_on_demand = false` always sends them all.
- **Where status shows:** the home screen footer (`⊙ 3 MCP`, in green, amber or red)
  and the sidebar. `/mcp` lists each server's status and error; choosing one reconnects
  it.
- **Checking from the command line:** `mage mcp` connects every server and lists its
  tools, resources and prompts. It exits with 1 if any server fails or needs sign-in, so
  you can use it in CI.
- **Headless runs:** `mage run` connects the servers before the turn. Allow their tools
  with `--tools mcp` (all of them), `--tools mcp__github` (one server) or the exact tool
  names.
- **Signing in (OAuth):** a remote server that needs a login shows **needs sign-in**.
  Press Enter on it in `/mcp`, or run `mage mcp login <server>`. Your browser opens the
  server's sign-in page and comes back to MAGE on a localhost port. MAGE uses
  authorization code with PKCE, and registers itself with the server automatically
  (dynamic client registration). Tokens are kept in `~/.config/mage/credentials.toml`
  (readable only by you) and refreshed automatically. `mage mcp logout <server>`
  forgets them. Servers that take a static token still work with `headers`.
- **Resources:** type `@` in the prompt to pick a server's resource (`@docs:file:///guide.md`).
  Its contents go along with your message. The model can also read resources itself
  with the `read_mcp_resource` tool, which Plan gets too, since reading changes nothing.
- **Prompts:** a server's prompts are slash commands, `/server:prompt`. They're
  suggested as you type `/`. Arguments go after the
  command, as `name=value` or as plain text for the first one:
  `/github:review focus=security`.
- **Live updates:** when a server announces that its tools, resources or prompts
  changed, MAGE refreshes them without reconnecting.

MAGE uses the official Rust SDK, [rmcp](https://github.com/modelcontextprotocol/rust-sdk),
for both transports.

## Headless and CI

```sh
mage run "fix the failing tests"                       # streams the answer; tools on stderr
mage run --format json "update CHANGELOG.md" > events.jsonl
git diff origin/main | mage run -a plan "review this change"
mage run --tools read,grep,glob -m openai/gpt-5 "where is auth handled?"
mage run --max-steps 40 -e high -s last "continue"
```

The exit code is 0 on success, 1 on an error and 130 when interrupted. JSON mode prints
one event per line: `text`, `thinking`, `tool_call`, `tool_result`, `usage`,
`notice`, `error`, and a final `done` with the session id, usage and the result text.
Piped stdin is added to the prompt when it arrives within a second; put `-` among the
arguments to wait for it however long it takes (`slow-cmd | mage run - "summarize"`).

When subagents are still working at the end of a turn, the run waits for them and carries
on with their results (up to `background_wait_secs`, default 600) instead of exiting
with work in flight.

### Answering permission prompts from another program

By default a headless run refuses anything that would need your approval. With
`--permission-prompt stdio` (and `--format json`), the program running MAGE answers
instead. Each approval appears on stdout as a JSON line among the other events:

```json
{"type":"permission_request","id":"p1","tool":"bash","input":{"command":"make deploy"},"reason":"…","suggestion":"Bash(make deploy)"}
```

Reply with a line on MAGE's stdin, in any order:

```json
{"type":"permission_response","id":"p1","decision":"allow"}
```

`decision` is `allow` (this call), `allow_session` (calls matching `suggestion` for
the rest of the run) or `deny`, with an optional `message` the model sees. The prompt
must come from the arguments, since stdin carries the answers. If stdin closes, every
request still waiting, and any asked afterwards, is denied.

```yaml
# GitHub Actions
- run: mage run --format json "Update the docs for the API changes in this PR" | tee mage.jsonl
  env:
    ANTHROPIC_API_KEY: ${{ secrets.ANTHROPIC_API_KEY }}
```

Shell completion (with live `--model` completion): `source <(mage completion bash)`
(also `zsh` and `fish`).

## Extensions

`/extensions` (or `mage extensions`) lists popular skill packs and MCP servers that
install with one click. Nothing is installed until you pick it.

| id | What | License |
|---|---|---|
| `caveman` | Plugin: terse replies that cut output tokens ([JuliusBrussee/caveman](https://github.com/JuliusBrussee/caveman)) | Apache-2.0 |
| `ponytail` | Plugin: write less code; reuse what exists ([DietrichGebert/ponytail](https://github.com/DietrichGebert/ponytail)) | MIT |
| `superpowers` | Plugin: brainstorm, plan, test first, debug, verify ([obra/superpowers](https://github.com/obra/superpowers)) | MIT |
| `frontend-design` | Distinctive web interfaces ([anthropics/skills](https://github.com/anthropics/skills)) | Apache-2.0 |
| `anthropic-skills` | All of Anthropic's public skills ([anthropics/skills](https://github.com/anthropics/skills)) | Apache-2.0 |
| `mattpocock` | Engineering and productivity skills ([mattpocock/skills](https://github.com/mattpocock/skills)) | MIT |
| `agent-skills` | Production engineering skills ([addyosmani/agent-skills](https://github.com/addyosmani/agent-skills)) | MIT |
| `context7` | Up-to-date library docs (hosted MCP server) | MIT |
| `playwright` | Drive a real browser (MCP server; needs Node.js) | Apache-2.0 |

```
mage extensions                      # list, with what's installed
mage extensions install ponytail
mage extensions update ponytail      # latest version
mage extensions remove ponytail
```

Plugins install through their own marketplace (see [Plugins](#plugins)), so their
hooks and commands come too. Skill packs are downloaded from their own repositories when you install them (MAGE
doesn't bundle them) into `~/.config/mage/skills/<id>`, with the project's license
file. MCP servers are added to your config as `[mcp.<id>]`. Skills are instructions
the model follows, written by third parties: read them before relying on them.

## Plugins

MAGE installs Claude Code plugins: skills, slash commands, subagents, hooks and MCP
servers, from any marketplace (a repository with `.claude-plugin/marketplace.json`).
Plugins can come from the marketplace itself, a GitHub repo, any git URL (or a folder
inside one), an HTTPS `.zip`, an npm package (install scripts never run), or a command
that builds the plugin and prints its folder (MAGE shows the command and asks first;
in the window, use `mage plugin install` for those).

```
mage plugin marketplace add obra/superpowers     # owner/repo, a git URL or a folder
mage plugin list
mage plugin install superpowers                 # name, or name@marketplace
mage plugin update|disable|enable|remove superpowers
mage plugin trust superpowers                   # allow its hooks after reviewing them
mage plugin config ponytail ledger=false        # a plugin's settings (userConfig)
```

In the window, `/extensions` lists every marketplace's plugins, and `/plugin ...` takes
the same commands. A plugin's hooks and MCP servers run code on your machine, so MAGE
shows exactly what they run and asks first. Until you allow them, and again after an
update changes them, they stay off while the plugin's skills, commands and agents work.
Hooks get `CLAUDE_PLUGIN_ROOT`, `CLAUDE_PLUGIN_DATA` and `CLAUDE_PLUGIN_OPTION_<KEY>` (the
plugin's settings) as in Claude Code. Plugins live in `~/.config/mage/plugins`. Settings
are stored in its `state.json`, readable only by you; sensitive ones (tokens) are
stored there too, not in a keychain.

A project can turn installed plugins on or off for itself with `enabledPlugins` in
`.claude/settings.json` (or `.mage/settings.json`): `{"enabledPlugins":
{"superpowers@superpowers-dev": false}}`.

## Custom commands

Markdown files in `.mage/commands/` or `.claude/commands/` (in the project) and
`~/.config/mage/commands/` or `~/.claude/commands/` become slash commands. The body
is the prompt, with `$ARGUMENTS` for everything after the command and `$1`, `$2`... for
single words; frontmatter can set `description` and `argument-hint`. Subfolders add
`:` segments (`commands/db/migrate.md` is `/db:migrate`), and plugin commands are
`/plugin:name` (or just `/name` when nothing else uses it).

As in Claude Code, `` !`git status` `` in a command runs and its output takes its place.
Only what your permission rules already allow runs (the safe list, your `allow` rules,
and the command's own `allowed-tools` frontmatter, e.g. `Bash(git diff:*)`), in the
sandbox when it's on; anything else is left as a note for the model.

## Instructions and skills

Instruction files go into the system prompt, in this order:

1. **Global:** `~/.config/mage/AGENTS.md`, or `~/.claude/CLAUDE.md` when it is absent.
2. **Project:** `AGENTS.md` in each directory from the project root (the nearest `.git`)
   down to the working directory. A directory without one falls back to its `CLAUDE.md`.
3. **Configured:** files listed under `instructions` in the config.

`AGENTS.md` files in deeper directories are added when the agent reads files there.

Skills are folders with a `SKILL.md` (YAML frontmatter `name` and `description`).
MAGE looks for them in these places:

- `.mage/skills`, `.claude/skills` and `.agents/skills`, from the working directory
  up to the project root;
- `~/.config/mage/skills`, `~/.claude/skills` and `~/.agents/skills`;
- the config's `skills` list.

The model sees each skill's name and description, and loads one with the `skill` tool.
You can run one with `/<name>`. A skill with `disable-model-invocation: true` is only
run by hand. `mage skills` lists what was found.

## Tools

`bash`, `read`, `write`, `edit` (plus `apply_patch` for GPT-5 and Codex), `glob`, `grep`,
`list`, `webfetch`, `todowrite`, `skill`, `skill_manage`, `search_sessions`, `kanban`
(the boards in the window: list, read, add, move, comment on and update cards), and the
memory tools. The Plan agent gets the read-only ones.

## Evals

`just eval` runs scripted coding tasks against small fixture repositories:
- fix a failing test;
- rename a function across files;
- add a feature, checked by hidden tests.

Each task runs in a temporary copy, and the repository's own tests judge the result. By
default the tasks run against the built-in mock, which checks MAGE's whole pipeline for
free. `just eval-model provider/model 2` runs them against a real model and stops once $2
is spent.

Every run appends pass, time, tokens and cost to `evals/results/<date>.jsonl`, so model or
MAGE regressions show up. See [evals/README.md](evals/README.md).

## Development

`just` lists the tasks: `just dev`, `just headless "<prompt>"`, `just check` (fmt, clippy,
tests), `just install` (to ~/.local/bin), `just mock` with `just dev-mock` to try it
without an API key.

`cargo test` runs the unit tests. `cargo run --example mock_provider` starts a scripted
model server (OpenAI and Anthropic protocols) for trying MAGE without an API key:

```sh
MAGE_BASE_URL=http://127.0.0.1:8765/v1 cargo run -- run -m custom/mock "run: ls"
```

## License

[MIT](LICENSE). Release binaries also carry the licenses of the libraries they include.
