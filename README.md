# TuiAi

A single-binary AI pair-programmer for your terminal — Rust, ratatui TUI, zero runtime dependencies. Talks to **Ollama** (natively), **Magnitude** (local GPU/RAM/SSD streaming), **Gemini** (native `v1beta`), any **OpenAI-compatible** endpoint, or **Anthropic**. Works on Linux, macOS, and **Termux (Android)**.

<p align="center">
  <img src="docs/assets/tui-preview.png" alt="TuiAi TUI preview: plan mode with streaming chat, a completed graphify tool step, and a Mermaid-style architecture graph" width="900">
</p>

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/masardon/tuiai/main/manage.sh | bash -s -- install
```

Or from source:

```bash
cargo install --git https://github.com/masardon/tuiai
```

On Termux: `pkg install rust` first (or use the `aarch64-linux-android` release binary).

Then install the bundled skills:

```bash
tuiai skills seed
```

## Quick start — step by step

### 1. Verify the binary

```bash
tuiai --version
```

### 2. Start a backend

The default backend is a local Ollama server (install it from [ollama.com](https://ollama.com); if it is already running, skip the start):

```bash
tuiai ollama start          # launches `ollama serve` in the background
tuiai ollama status         # shows running state, model count, endpoint
tuiai ollama pull qwen2.5:3b

# point the default profile at the model you just pulled
tuiai config set backends.ollama.model qwen2.5:3b
```

Using **Magnitude** instead? TuiAi includes a built-in `magnitude` profile (`tuiai magnitude start`, `tuiai magnitude pull <MODEL_ID>`, `tuiai backend use magnitude`). Using a cloud provider? See [Backends](#backends).

### 3. Launch the TUI in your project

```bash
cd ~/my-project
tuiai
```

The first screen is ready for a prompt. Type your request and press **Enter**.

### 4. Ask, review, approve

- Start in **PLAN** mode (read-only). Ask: *“graphify this repo and outline the API.”*
- TuiAi streams the answer and shows each tool step (`⚙ graphify … ✓`).
- To let it write files, press **Ctrl+T** (or type `/build`).
- Before any write/command batch it shows a styled **confirmation modal** (tool name, `path`/`command` first, long file contents previewed as `N chars, multi-line` instead of raw JSON):
  - `y` — approve this batch
  - `a` — approve everything for the rest of this turn
  - `n` / `Enter` / `Esc` — reject (default)

### 5. Same prompt without the TUI

```bash
tuiai run "graphify this repo and outline the API"
```

Add `--tools true` to allow edits, `-y` to auto-approve, `-j` for JSON-lines, `-S name` to resume a session, `-s skill` to activate a skill.

---

## Rendering

Assistant replies are rendered as rich markdown: headings, lists (incl. nested/task), tables, blockquotes, inline `code`, **bold**/_italic_/`***both***`, ~~strike~~, links, and images. Code blocks get syntax coloring (keywords, strings, numbers, comments) on a dark surface. **Mermaid diagrams render as ASCII art** — `flowchart`/`graph` (boxes, ▼ rails, `├─/└─` branches, edge labels, back-edge markers) and `sequenceDiagram` (participants, solid/dashed/crossed arrows); unsupported types fall back to a labeled source block.

## Operating the TUI

### Queueing

Pressing **Enter** while a turn is running queues the prompt instead of rejecting it; queued prompts run in order as each turn ends. Visibility: the sidebar has a **queue** section (next 5 prompts, current first), the status bar shows `⧗N queued · next: <preview>`, and `/queue` opens a manager — `↑↓` move, `d` delete (press twice), `c` clear all, Esc close.

### Keys

| Key | Action |
|---|---|
| `Enter` | Send the prompt |
| `Ctrl+J` | Insert a newline (multi-line prompt) |
| `↑` / `↓` | Cycle prompt history (move the caret when the input is multi-line) |
| `←` / `→` | Move the input caret |
| `Ctrl+←` / `Ctrl+→` | Jump a word in the input |
| `Home` / `End` | Jump to line start / end |
| `Delete` / `Backspace` | Delete forward / backward |
| `Ctrl+W` / `Ctrl+U` | Delete word before caret / clear the input |
| `PgUp` / `PgDn` | Scroll the transcript |
| `F2` | Toggle the todo/info sidebar (80/20 split) |
| `Ctrl+T` | Toggle **BUILD** / **PLAN** mode |
| `Ctrl+V` | Paste from system clipboard into input (or focused `BackendForm` field) |
| `Ctrl+Y` | Copy selected output text (if highlighted), otherwise copy the last assistant reply |
| `Ctrl+C` | Cancel the running turn (and clear queued prompts); press twice (within 2 s) to quit |
| `Ctrl+D` | Quit |
| `Esc` | Close a popup |

In popups: `↑`/`↓` move, `Enter` select, `Esc` close. In the confirmation modal: `y` / `a` / `n` as described above. Multi-line **paste** lands in the input as editable text (bracketed paste) — one deliberate `Enter` sends it. While the TUI runs, the terminal tab is titled **TuiAi** (the previous tab name is restored on exit), so it stands out in multi-tab terminals.

### Sidebar

`F2` (or `/sidebar`) splits the transcript 80/20 and shows a live panel (hidden below 90 columns, setting `sidebar` in `config.json`):

- **context** — tokens of the last request, `%` of the model window with a color bar (green → yellow at the auto-compact threshold → red near full), session totals
- **todos** — a checklist the model maintains itself through the `todo_write` tool (one `◐ in_progress` item at a time, `☑` struck through when done)
- **activity** — the last tool calls of the running turn: `⠋` while executing, then `✓`/`✗`
- **info** — `backend:model`, mode, message count, and turn elapsed time

### Slash commands

| Command | Action |
|---|---|
| `/help` | Show the in-app key/command reference |
| `/new [title]` | Start a new session |
| `/build`, `/tools` | Switch to BUILD mode (writes allowed) |
| `/plan` | Switch to PLAN mode (read-only) |
| `/sessions` | Browse and resume workspace sessions |
| `/sessions <query>` | Full-text search sessions |
| `/copy [last\|sel\|all\|input]` | Copy last reply, active mouse selection, full transcript, or input buffer (`termux-clipboard` / `wl-copy` / `xclip` / `xsel` / `pbcopy` / OSC52) |
| `/paste` | Paste clipboard contents into input (same as `Ctrl+V`; works during a running turn to queue context) |
| `/mouse` | Toggle terminal mouse capture off/on so you can drag-select & copy without holding `Shift` |
| `/mcp [on\|off\|list\|reload\|enable\|disable]` | Toggle MCP attachment per session or manage configured servers |
| `/rename <title>` | Rename the current session |
| `/export [file]` | Export the current session as Markdown |
| `/model` | Pick a model from the provider catalog (Ollama: start/stop/pull/delete manager) |
| `/model <name>` | Set the model directly |
| `/skills` | Toggle skills for this session (`*` marks active; `p` preview, `s` seed) |
| `/backend` | Manage backends (`a` add, `e` edit, `d` delete, Enter switch) |
| `/backend <name>` | Switch and save directly |
| `/graphify [path] [mode]` | Run the code graph (`deps`, `calls`, `api`, `models`, `all`) |
| `/mermaid` | Export Mermaid diagrams from the last reply to `tuiai-diagrams.html` |
| `/tokens` | Show session token usage and the model window |
| `/sidebar` | Toggle the todo/info panel (same as `F2`) |
| `/clear` | Clear the transcript |
| `/exit`, `/quit` | Quit |

### A typical BUILD session

```
> add a --verbose flag to src/cli.py and update the tests
[Ctrl+T → BUILD mode]
⚙ read_file(src/cli.py) ✓
⚙ edit_file(src/cli.py)          ← confirmation modal shows the exact diff
[y]                              ← approve
⚙ run_command(pytest -q) ✓        ← approved again
done — 2 files changed
```

## The four ways to run TuiAi

| Surface | Command | Use it for |
|---|---|---|
| TUI | `tuiai` | Interactive pair-programming |
| One-shot CLI | `tuiai run "…"` | Scripts, CI, quick questions, JSON piping |
| HTTP daemon | `tuiai serve` | Local apps/web UI that need streaming + confirmations |
| MCP server & client | `tuiai mcp` | Expose TuiAi's tools *and* connect to external MCP servers (`stdio`, `streamable_http`, `sse`) |

### 1. Interactive TUI

```bash
cd ~/my-project
tuiai
```

Sessions are anchored to the current workspace (the git root when present); reopening TuiAi in the same folder resumes the last conversation.

### 2. One-shot CLI

```bash
# plain answer, streamed to the terminal
tuiai run "summarize the architecture in this repo"

# allow tool use and auto-approve
tuiai run "fix the failing tests" --tools true --yes

# JSON-lines events (one AgentEvent per line) for scripts
tuiai run -j "list the public API" --tools false

# activate skills and name the session
tuiai run -S docs "write docs/03-SAD.md" -s reverse-engineer --tools true

# pipe context in
cat error.log | tuiai run "what caused this crash?"
```

Notes:
- When stdin is not a TTY (or `-j` is used), tool batches are auto-approved. Use `--tools false` for a read-only run.
- Exit code is `1` if the turn fails or the process is stopped.
- `Ctrl+C` cancels the running turn cleanly — even mid-stream or during a silent model load — and clears any queued prompts.

### 3. HTTP daemon (backend for other apps)

Start it:

```bash
tuiai serve --port 8787
```

On first start a bearer token is generated, printed, and saved. Read it again any time:

```bash
tuiai config get token
```

Verify and call it:

```bash
TOKEN=$(tuiai config get token | tr -d '"')

curl -s localhost:8787/health
curl -s -H "Authorization: Bearer $TOKEN" localhost:8787/api/v1/status
curl -s -H "Authorization: Bearer $TOKEN" localhost:8787/api/v1/models
curl -s -H "Authorization: Bearer $TOKEN" localhost:8787/api/v1/sessions

# stream one turn (SSE); response header x-tuiai-chat-id enables cancellation
curl -N -X POST \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"prompt":"run the tests","build":true}' \
  localhost:8787/api/v1/chat

# approve a pending tool batch (id comes from the SSE events)
curl -X POST -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"approved":true}' \
  localhost:8787/api/v1/confirm/1

# OpenAI-compatible facade
curl -s -H "Authorization: Bearer $TOKEN" localhost:8787/v1/models
curl -s -X POST -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"model":"active","messages":[{"role":"user","content":"hello"}]}' \
  localhost:8787/v1/chat/completions
```

Routes: `GET /health` · `GET /api/v1/status|capabilities|models|sessions` · `POST /api/v1/chat` (SSE or JSON) · `POST /api/v1/cancel/{id}` · `DELETE /api/v1/sessions/{id}` · `POST /api/v1/confirm/{id}` · `GET /openapi.json` · `GET /v1/models` · `POST /v1/chat/completions`. Legacy `/models`, `/sessions`, `/chat`, and `/confirm/{id}` remain. It binds `127.0.0.1` only. Pass `--token <value>` to override the stored token for a run.

### 4. MCP server (stdio) and MCP client (`stdio`, `streamable_http`, `sse`)

**Inbound (MCP server):** Register TuiAi as an MCP server in your AI client:

```json
{
  "mcpServers": {
    "tuiai": { "command": "tuiai", "args": ["mcp"] }
  }
}
```

Tools are **read-only by default** (plan-safe). To expose write tools:

```bash
TUIAI_MCP_BUILD=1 tuiai mcp        # or: TUIAI_MCP_BUILD=1 tuiai mcp serve
```

Implements `initialize`, `tools/list`, `tools/call`, and `ping` over JSON-RPC on stdio. Write-capable calls are recorded to `mcp-audit.jsonl` (timestamp, tool, mode, outcome, args digest) in the config dir; the HTTP daemon exposes the same log at `GET /mcp/approvals`.

**Outbound (MCP client):** Connect TuiAi to external MCP servers (OpenPencil, GenOffice, KBTI MCP Gateway, `pencil.kbti.cloud`, or any standard MCP server):

```bash
# stdio server (local binary/npx/python)
tuiai mcp add open-pencil -- open-pencil-mcp
tuiai mcp add genoffice --transport stdio -- genoffice-mcp

# Streamable HTTP (remote requires https://; ${ENV_VAR} expanded at runtime)
tuiai mcp add kbti-mcp --transport streamable_http \
  --url https://mcp.kbti.cloud/mcp \
  --bearer-env KBTI_MCP_TOKEN \
  --allow-tool "plane_*" --allow-tool "openproject_*"

# legacy SSE (auto-inferred when URL ends in /sse)
tuiai mcp add pencil-cloud --transport sse \
  --url https://pencil.kbti.cloud/sse \
  --bearer-env PENCIL_TOKEN

# import standard {"mcpServers": { ... }} JSON
tuiai mcp import ./mcp-servers.json

# inspect, verify, and call directly
tuiai mcp list
tuiai mcp show kbti-mcp
tuiai mcp test                  # connects, pings, prints tool counts
tuiai mcp tools kbti-mcp
tuiai mcp search "create docx"
tuiai mcp call open-pencil get_document_info '{}'
tuiai mcp disable kbti-mcp
tuiai mcp enable kbti-mcp
tuiai mcp remove kbti-mcp
```

Inside the TUI, use `/mcp` (`on`, `off`, `list`, `reload`, `enable <name>`, `disable <name>`).

Smart on-demand routing (always on — no attach-all mode):
- Discovered MCP tools are cached in `mcp-catalog.json` (refreshed via `tuiai mcp test`, `tuiai mcp tools`, or `/mcp reload`). Stdio servers only spawn when one of their tools is actually called.
- On every turn, TuiAi attaches only **2 tiny meta-tools** (`mcp_search` and `mcp_call`) plus the **top `K` relevant tools** scored against your prompt via IDF keyword matching (default `K = 10` on local backends, `24` on cloud; override with `mcp_max_tools`). Greetings attach zero external tool schemas, preventing grammar overflows on small local models like Magnitude.
- `mcp_search` is read-only and always allowed; `mcp_call` and direct routed calls both **require confirmation** by default unless `trusted: true` or matched by `--trust-tool <glob>`.
- External MCP tools are **namespaced** (`mcp__<server>__<tool>`, sanitized and capped at 64 chars with a hash suffix if needed).
- Executed MCP calls are audited to `mcp-audit.jsonl` as `mcp-plan` / `mcp-build` (SHA-256 args digest only).
- Non-loopback HTTP/SSE endpoints must use `https://` (`http://` is allowed only on `localhost`, `127.0.0.1`, `[::1]`).
- `mcp_servers`, `mcp_auto_connect`, and `mcp_max_tools` are blocked inside repo `.tuiai.toml` overlays.
- Header and env secrets are masked in `tuiai config list|get` and `tuiai mcp show`.

## Backends

Default is local Ollama (`http://localhost:11434`):

```bash
tuiai ollama start
tuiai ollama status
tuiai ollama pull qwen2.5:3b
tuiai config set backends.ollama.model qwen2.5:3b
```

In the TUI, **`/model` becomes an Ollama manager** while the active backend is Ollama: it lists installed models, shows server state, and sets the model with Enter. Keys: `s` start · `x` stop · `p` browse & pull · `d` delete twice (refuses the active model) · `r` refresh · Esc close. It talks to the active Ollama backend's base URL, and pull auto-starts the server only when nothing is listening.

`p` opens the pull picker with the full model catalog from `ollama.com/library` (~270 models, fetched on first use and cached for the session). Type to filter, Enter shows that model's **variants with their download sizes** (e.g. `nemotron-3-nano:4b` 2.8GB vs `:30b` 18–24GB), then Enter pulls the selected one. If the catalog is unavailable, typing a name and pressing Enter pulls it directly. Progress shows inline in the manager while it downloads; if the server rejects the pull (for example an unwritable model directory), its exact error is shown immediately instead of being masked by a restart attempt.

Ollama itself only exposes *installed* models via `/api/tags` and has no complete "all models" API, so the picker reads the public library page as a catalog.

### Magnitude (local GPU / RAM / SSD streaming)

TuiAi also ships with a built-in `magnitude` backend profile (`http://127.0.0.1:10100/inference/v1`) talking to Magnitude's OpenAI-compatible API:

```bash
tuiai magnitude start              # launches `magnitude serve` in the background
tuiai magnitude status             # running state, model count, endpoint
tuiai magnitude hardware           # inspect GPU / Vulkan / CUDA / Metal detection
tuiai magnitude recommend          # models suited to this machine
tuiai magnitude pull <MODEL_ID>    # download a model (or HF owner/repo[:QUANT])
tuiai magnitude list               # exact model IDs from /inference/v1/models
tuiai magnitude load <MODEL_ID>    # load into memory (unload / rm also available)

tuiai backend use magnitude
tuiai config set backends.magnitude.model <MODEL_ID>
```

In the TUI, **`/model` becomes a Magnitude manager** while the active backend is Magnitude: `Enter` set · `s` start · `x` stop · `l` load · `p` recommend/pull · `d` delete twice (refuses active model) · `r` refresh · `Esc` close.

Magnitude's built-in server speaks plain HTTP only, so the localhost default uses `http://127.0.0.1:10100/inference/v1`. For remote Magnitude servers, place an HTTPS reverse proxy (e.g., Tailscale Serve) in front of Magnitude and add it with `https://`:

```bash
tuiai backend add mag-remote --kind magnitude \
  --base-url https://mag.example.ts.net --model <MODEL_ID> --api-key <KEY>
```

Add a provider from a curated preset:

```bash
tuiai backend presets       # curated providers, FREE column, default models
tuiai backend add groq --preset groq --api-key gsk_xxx --set-default
tuiai backend list          # masked keys; * marks the active backend
tuiai backend test groq     # live model list
tuiai backend use anthropic
tuiai backend remove groq
```

Free-tier presets: `gemini`, `groq`, `openrouter`, `mistral`, `nara`, `zai`, `sambanova`, `scaleway`, `siliconflow`, `typhoon`, `cohere`, `vercel`. Paid/standard presets: `openai`, `anthropic`, `deepseek`, `xai`, `together`.

| Preset | Base URL | Default model | Free tier |
|---|---|---|---|
| `nara` | `https://router.bynara.id/v1` | `laguna-s-2.1` | 7M tokens/day, 15 rpm, no card |
| `zai` | `https://api.z.ai/api/paas/v4` | `glm-4.7-flash` | GLM Flash models are $0 |
| `groq` | `https://api.groq.com/openai/v1` | `openai/gpt-oss-120b` | open-weight models, phone verification |
| `openrouter` | `https://openrouter.ai/api/v1` | `google/gemma-4-31b-it:free` | rotating `:free` models, 50 req/day |
| `gemini` | `https://generativelanguage.googleapis.com` | `gemini-3.8-flash` | Flash / Flash-Lite |
| `mistral` | `https://api.mistral.ai/v1` | `mistral-large-latest` | free mode, evaluation/prototyping |
| `sambanova` | `https://api.sambanova.ai/v1` | `gpt-oss-120b` | rate-limited free tier, no card |
| `scaleway` | `https://api.scaleway.ai/v1` | `gpt-oss-120b` | 1M free tokens, EU provider |
| `siliconflow` | `https://api.siliconflow.cn/v1` | `Qwen/Qwen2.5-7B-Instruct` | select models permanently free |
| `typhoon` | `https://api.opentyphoon.ai/v1` | `typhoon-v2.5-30b-a3b-instruct` | free research showcase |
| `cohere` | `https://api.cohere.ai/compatibility/v1` | `command-a-03-2025` | trial key: evaluation only |
| `vercel` | `https://ai-gateway.vercel.sh/v1` | `deepseek/deepseek-r1` | monthly free credit |

Free tiers change without notice; `tuiai backend test <name>` verifies a key and lists live models. (The `poolside` preset was removed after Poolside Platform inference shut down on 2026-10-31.)

Or describe any backend explicitly:

```bash
tuiai backend add local \
  --kind openai --base-url http://localhost:8080 --model my-model
```

`--kind` is `openai`, `anthropic`, `gemini`, or `ollama`. Base URLs are normalized: an OpenAI-compatible base without a version segment gets `/v1`, while trailing `/v1` (Anthropic) or `/v1beta` (Gemini) is stripped. Non-local URLs must use `https`. API keys are stored in `config.json` (mode `0600`) and only shown masked; advanced fields remain available through `tuiai config set`.

**Gemini** uses the native `v1beta` streaming API — function calling, usage metadata, and model listing included, no OpenAI-compatibility shim. **Anthropic** is auto-detected from `api.anthropic.com` (or set `kind anthropic`). The native **Ollama** path sends `think:false` for reasoning models (qwen3 etc.) and `keep_alive: 2h` — the two settings that make local models usable on a phone.

In the TUI, `/backend` opens the manager (`a` add, `e` edit, `d` delete twice, Enter switch) and `/backend <name>` switches directly. Per-run override: `tuiai run -m <model>`.

Migrating from termux-ai:

```bash
tuiai import                       # default: ~/.config/termux-ai
tuiai import --from /path/to/dir   # config + skills + full history DB
```

## Modes & safety

- **PLAN mode** (default): read-only. `run_command` executes through a **no-shell allowlist executor** — bare command names resolved via PATH (no `~/bin/cat` tricks), canonicalized flag parsing incl. `--flag=value` forms (no `sort -ro` / `rg --pre` / `fd --exec` escapes), pipes supported, redirects/interpreters/package managers rejected, git limited to read-only subcommands with `core.fsmonitor` disabled. Readers: coreutils + `rg fd bat jq strings` and friends; toolchain metadata via subcommand gates (`cargo tree --offline`, `npm ls/why`, `pip list/show`, `go version`); interpreters are version-only (`python3 --version` ok, `python3 -c` never).
- **BUILD mode** (`Ctrl+T` or `/build`): writes allowed, cwd-sandboxed (`write_file`/`edit_file` — including **dangling-symlink escape protection**), batch confirmation with **full argument preview, default No**. Read-only tools run automatically.
- **Parallel tools**: safe (read-only) calls in one batch execute concurrently, bounded by `parallel_tools` (default 6); mutating calls always run sequentially after approval.
- **Subagents**: the `spawn_agent` tool runs a read-only child agent on a prompt and returns its final report; several spawns in one batch fan out in parallel. Children cannot write, run build-mode shells, nest, or exceed 4 concurrent; they share the cancel flag and appear in `/sessions` tagged `subagent-*`.
- `fetch_url` blocks private/link-local/CGNAT/IPv6 ULA (`fc00::/7`) and special reserved ranges **on every redirect hop** (SSRF guard; `TUIAI_FETCH_ALLOW_PRIVATE=1` overrides). Secrets paths (`.ssh/`, `.env`, `id_rsa`, the config itself) are blocked by `read_file`, `search_files`, and Plan-mode readers.
- `.tuiai.toml` project configs are filtered through an explicit allowlist (cannot override `base_url`, `api_key`, `tools_enabled`, `token`, `system_prompt`, or `system_instruction`).
- Non-interactive `tuiai run` (piped stdin or `--json`) requires explicit `-y` / `--yes` to approve write/command tool batches.
- `tuiai update` and `./manage.sh install` use fail-closed exact SHA-256 verification against `sha256sums.txt`.
- Hard iteration cap + identical-batch repeat stop + 3-consecutive-failure stop — the loop cannot run away.
- Panics append to `crash.log` in the config dir (override with `TUIAI_CRASH_LOG`) instead of vanishing with the terminal.
- Terminal-safe rendering: fetched web content cannot inject ANSI/OSC escapes (the TUI renders text as cells).

## Tools

`read_file` (paged) · `write_file` (append) · `edit_file` (exact-match) · `list_files` · `search_files` (regex) · `run_command` · `fetch_url` · `web_search` (DDG + Wikipedia) · `git` (status/diff/log/show/stage/commit) · `clone_repo` (https-only) · `todo_write` (session checklist, shown in the sidebar) · **`graphify`** (code graph: Mermaid dependency graph + definitions + API endpoints + data models) · `project_info`

Run the code graph directly:

```bash
tuiai graphify .            # everything
tuiai graphify src deps     # just the dependency graph
```

Modes: `deps`, `calls`, `api`, `models`, `all`.

## Skills — reverse-engineering & docs pipeline

40 bundled skills (`tuiai skills seed`), same markdown format as termux-ai / Agent Skills:

**Skill hints**: matching your prompt against skill names/descriptions shows a tip like `tip: this sounds like the 'brainstorm' skill — /skill brainstorm to activate for this task` (once per skill per session; disable with `skill_hints: false` in config).

**In the TUI**, `/skills` opens a picker: `↑`/`↓` move, **Enter toggles** a skill for the session (`*` marks active ones — they're injected into the system prompt every turn and shown in the sidebar), `p` previews the full body, `s` seeds the bundled set, Esc closes. `/skills <name>` toggles directly. Skills are session-only — `/new` clears them.

**Authoring**: drop a markdown file in `~/.config/tuiai/skills/` (optional `name`/`description`/`mode` frontmatter + instruction body, edit with any editor) — it shows up immediately in `tuiai skills list` and `/skills`.

```bash
tuiai skills list          # show installed skills
tuiai skills show reverse-engineer
tuiai skills seed --force  # reinstall/overwrite the bundled set
```

The RE workflow:

```bash
tuiai run "analyze this repo and write docs/03-SAD.md" --skill reverse-engineer --tools true
```

The skill drives `graphify` → `read/search` → writes BRD · PRD · **SAD** (architecture + ADRs) · **TSD** (API reference, ERD) · EPICS · MANUAL — every diagram as **Mermaid**, every claim file:line-cited.

View generated diagrams offline:

```bash
tuiai mermaid docs/03-SAD.md                 # → docs/03-SAD.html
tuiai mermaid docs/03-SAD.md --out sad.html  # custom output
```

Open the HTML in any browser — it is self-contained (mermaid.js is cached locally). In the TUI, `/mermaid` exports the diagrams from the last reply.

## Sessions & history

- Workspace-scoped (anchored to the git root): auto-resume picks up the last session of the *current* workspace.
- `tuiai run -S webproject` resumes or creates a named session.
- `/sessions` in the TUI browses and loads past conversations; `/sessions <query>` searches them, and `d` twice deletes one. `/new` starts a fresh one.
- History is stored in SQLite with FTS5 search at `~/.config/tuiai/tuiai.db` (mode `0600`).

From the CLI:

```bash
tuiai sessions list
tuiai sessions search "database migration"
tuiai sessions rename <id> "new title"
tuiai sessions delete <id>          # --yes to skip the prompt
tuiai sessions export [id] --out session.md
tuiai backup                        # VACUUM INTO; keeps the last N (backup_retention, default 5)
tuiai usage                         # tokens by model
```

## Configuration

Everything lives under `~/.config/tuiai/` (`config.json`, `tuiai.db`, `skills/`). Inspect and change it with:

```bash
tuiai config list
tuiai config get backend
tuiai config set max_iterations 80
tuiai config set compact_at 0.85
```

Key settings: `backend`, `backends.*`, `mcp_servers.*`, `mcp_auto_connect` (true — smart router on/off), `mcp_max_tools` (0 = auto: 10 local / 24 cloud), `tools_enabled`, `max_iterations` (50), `compact_at` (0.8 — auto-compaction threshold of the model's window), `ollama_no_think` (true), `ollama_keep_alive` ("2h"), `stream_idle_timeout` (240s), `retries` (3), `token` (HTTP daemon auth), `verify_tls` (true), `sidebar` (true — todo/info panel), `backup_retention` (5 — `tuiai backup` keeps this many snapshots).

Every backend and model also receives a compact auto-generated runtime identity preamble (`TuiAi v<version>`, OS, active backend/model, `BUILD`/`PLAN`/`no-tools` mode, built-in features, and live built-in/MCP tool summary) ahead of `system_prompt` / `system_instruction`.

Project defaults: place a `.tuiai.toml` at the repo root (or any parent); it is
deep-merged over `config.json`, so a project can pin its backend/model and
limits without touching global config. `--no-project-config` (or
`TUIAI_NO_PROJECT_CONFIG=1`) disables it.

Environment overrides:

| Variable | Effect |
|---|---|
| `TUIAI_MCP_BUILD=1` | Expose write tools in the MCP server |
| `TUIAI_NO_PROJECT_CONFIG=1` | Ignore `.tuiai.toml` overlays |
| `TUIAI_NO_UPDATE_CHECK=1` | Disable the daily startup update check |
| `TUIAI_WORKER_THREADS` | Tokio worker threads (default: min(4, CPUs) — lower on phones to save battery) |
| `TUIAI_CRASH_LOG` | Alternate panic log path |
| `TUIAI_FETCH_ALLOW_PRIVATE=1` | Allow `fetch_url` to reach private/local addresses |
| `GITHUB_TOKEN` / `GH_TOKEN` | Token for `api.github.com` requests |
| `TUIAI_CONFIG_DIR` | Use an alternate config directory |

## Self-update

```bash
tuiai update   # GitHub Releases, SHA-256 verified against sha256sums.txt, atomic swap with .bak
```

The TUI checks for a newer release at startup (once per 24h, cached;
`TUIAI_NO_UPDATE_CHECK=1` disables) and notifies without downloading:

```bash
tuiai update   # run manually to download and swap
```

Uninstall with `./manage.sh uninstall`; add `--purge` to also delete config, history, backups, and skills.

## Development

```bash
cargo test --workspace     # 215 tests: providers (mock SSE incl. Gemini, Anthropic, Magnitude), agent loop (incl. runtime identity, todo_write, Declined, Length), MCP smart router + client (stdio, Streamable HTTP, legacy SSE) + server, security matrix, CLI, skills, markdown, input editor, TUI helpers
cargo clippy --workspace --all-targets -- -D warnings
```

`./manage.sh` bundles the workflow: `build`/`clean`/`check`/`run` cargo
shortcuts, `verify` (the CI gate: fmt --check + clippy + tests), `install
[--local|--from-release]`, `uninstall [--purge]`, `update`, and `release`
(bump → verify → release build → tag → push → install).

Crates: `tuiai-core` (protocol · backends · tools/sandbox · mcp_client · agent · store · mermaid) · `tuiai-tui` · `tuiai-server` (axum + MCP + OpenAI facade) · `tuiai-client` (Rust API client) · `tuiai` (CLI).

Long-running checks live in [`docs/SOAK.md`](docs/SOAK.md). Security review:
[`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md). Operations:
[`docs/DEPLOYMENT_GUIDE.md`](docs/DEPLOYMENT_GUIDE.md). Client integration
(MCP + HTTP API): [`docs/INTEGRATION.md`](docs/INTEGRATION.md).

## License

[MIT](LICENSE) © 2026 masardon.
