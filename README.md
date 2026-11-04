# TuiAi

A single-binary AI pair-programmer for your terminal — Rust, ratatui TUI, zero runtime dependencies. Talks to **Ollama** (natively), any **OpenAI-compatible** endpoint, or **Anthropic**. Works on Linux, macOS, and **Termux (Android)**.

```
┌ TuiAi · ollama:qwen2.5 ────────── plan ┐
│ ┌ you                                  │
│ graphify this repo and outline the API │
│ ┌ assistant                            │
│ ⚙ graphify(.) …                        │
│   ✓ graphify Code graph (deps, defs…)  │
│ ## API surface                         │
│ ```mermaid                             │
│ graph TD …                             │
├ input ─────────────────────────────────┤
│ > _                                    │
└────────────────────────────────────────┘
```

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/kabarbaik-xyz/tuiai/main/install.sh | bash
tuiai skills seed      # install the 40 bundled skills
```

Or from source: `cargo install --git https://github.com/kabarbaik-xyz/tuiai` · Termux: `pkg install rust` first, or use the `aarch64-linux-android` release binary.

## Backends

Default is local Ollama (`http://localhost:11434`):

```bash
tuiai ollama start && tuiai ollama pull qwen2.5:3b
```

Add cloud providers (OpenAI-compatible or Anthropic) via config:

```bash
tuiai config set backends.groq.base_url https://api.groq.com/openai/v1
tuiai config set backends.groq.model llama-3.3-70b-versatile
tuiai config set backends.groq.api_key gsk_xxx
tuiai config set backends.groq.kind openai
tuiai config set backend groq
```

Anthropic is auto-detected from `api.anthropic.com` (or set `kind anthropic`). The native Ollama path sends `think:false` for reasoning models (qwen3 etc.) and `keep_alive: 2h` — the two settings that make local models usable on a phone.

Migrating from termux-ai: `tuiai import` (config + skills + full history DB).

## Modes & safety

- **PLAN mode** (default): read-only. `run_command` executes through a **no-shell allowlist executor** — bare command names resolved via PATH (no `~/bin/cat` tricks), canonicalized flag parsing (no `sort -ro` / `diff --output` writes), pipes supported, redirects/interpreters/package managers rejected, git limited to read-only subcommands with `core.fsmonitor` disabled.
- **BUILD mode** (`Ctrl+T` or `/build`): writes allowed, cwd-sandboxed (`write_file`/`edit_file` — including **dangling-symlink escape protection**), batch confirmation with **full argument preview, default No**. Read-only tools run automatically.
- `fetch_url` blocks private/link-local/CGNAT addresses **on every redirect hop** (SSRF guard; `TUIAI_FETCH_ALLOW_PRIVATE=1` overrides). Secrets paths (`.ssh/`, `.env`, `id_rsa`, the config itself) are unreadable by tools in any mode.
- Hard iteration cap + identical-batch repeat stop + 3-consecutive-failure stop — the loop cannot run away.
- Terminal-safe rendering: fetched web content cannot inject ANSI/OSC escapes (the TUI renders text as cells).

## Tools

`read_file` (paged) · `write_file` (append) · `edit_file` (exact-match) · `list_files` · `search_files` (regex) · `run_command` · `fetch_url` · `web_search` (DDG + Wikipedia) · `git` (status/diff/log/show/stage/commit) · `clone_repo` (https-only) · **`graphify`** (code graph: Mermaid dependency graph + definitions + API endpoints + data models) · `project_info`

## Skills — reverse-engineering & docs pipeline

40 bundled skills (`tuiai skills seed`), same markdown format as termux-ai / Agent Skills. The RE workflow:

```bash
tuiai run "analyze this repo and write docs/03-SAD.md" --skill reverse-engineer --tools on
```

The skill drives `graphify` → `read/search` → writes BRD · PRD · **SAD** (architecture + ADRs) · **TSD** (API reference, ERD) · EPICS · MANUAL — every diagram as **Mermaid**, every claim file:line-cited.

View generated diagrams offline:

```bash
tuiai mermaid docs/03-SAD.md     # → 03-SAD.html, self-contained (mermaid.js cached locally)
```

In the TUI: `/mermaid` exports the diagrams from the last reply.

## TuiAi as a backend for other apps

The agent core emits typed `AgentEvent`s; three surfaces consume the same stream:

**CLI JSON-lines** (drop-in for scripts / the KabarBaik web app):

```bash
tuiai run -j "summarize ./src" --tools on
# {"type":"turn_start"} {"type":"text_delta","text":"…"} … {"type":"turn_end","ok":true,…}
```

**Local HTTP daemon** (SSE streaming + interactive confirmation):

```bash
tuiai serve --port 8787
curl -N -X POST -H "Authorization: Bearer $TOKEN" -d '{"prompt":"run the tests","build":true}' localhost:8787/chat
curl -X POST -H "Authorization: Bearer $TOKEN" -d '{"approved":true}' localhost:8787/confirm/1
```

Routes: `GET /health` `GET /models` `GET /sessions` `POST /chat` (SSE) `POST /confirm/{id}`. Token auto-generated to `~/.config/tuiai/config.json` on first run.

**MCP server** (Model Context Protocol over stdio — other AI apps call TuiAi's tools natively):

```json
{ "mcpServers": { "tuiai": { "command": "tuiai", "args": ["mcp"] } } }
```

Plan-safe (read-only) by default; `TUIAI_MCP_BUILD=1` exposes write tools.

## Sessions

Workspace-scoped (anchored to the git root): auto-resume picks up the last session of the *current* workspace; `tuiai run -S webproject` resumes/creates a named session; SQLite + FTS5 history; `/sessions` `/model` `/backend` `/graphify` `/tokens` in the TUI. `tuiai backup` snapshots via `VACUUM INTO` (keeps last 5).

## Configuration

`~/.config/tuiai/config.json` (`tuiai config list|get|set`). Key settings: `backend`, `backends.*`, `tools_enabled`, `max_iterations` (50), `compact_at` (0.8 — auto-compaction threshold of the model's window), `ollama_no_think` (true), `ollama_keep_alive` ("2h"), `stream_idle_timeout` (240s), `retries` (3).

## Self-update

```bash
tuiai update   # GitHub Releases, SHA-256 verified against sha256sums.txt, atomic swap with .bak
```

## Development

```bash
cargo test --workspace     # 60 tests: providers (mock SSE), agent loop, security matrix, MCP, markdown
cargo clippy --workspace --all-targets -- -D warnings
```

Crates: `tuiai-core` (protocol · backends · tools/sandbox · agent · store · mermaid) · `tuiai-tui` · `tuiai-server` (axum + MCP) · `tuiai` (CLI).

MIT.
