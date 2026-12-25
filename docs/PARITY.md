# Parity audit — TuiAi vs the lean plan

Scope reference: the lean plan agreed for the termux-ai → TuiAi revamp (commonly-used core + RE/doc pipeline + 3 backend surfaces), NOT full termux-ai parity.

## Delivered

### Providers
- [x] OpenAI-compatible (SSE streaming, tool-call accumulation by index, stream_options self-heal, reasoning_effort passthrough + strip-retry)
- [x] Native Ollama `/api/chat` (NDJSON, per-model thinking detection via `/api/show`, `think:false`, `keep_alive`, usage from eval counters)
- [x] Anthropic Messages API (SSE, extended thinking, tool_use blocks, tool_result blocks) — `/v1/models` catalog fixed
- [x] Native Gemini `v1beta` streaming (function calls, thought parts, usage metadata, prompt-block surfacing, model list)
- [x] Curated backend presets and version-aware base-URL normalization across all providers
- [x] One-layer retry with Retry-After (429 + 503), exponential backoff, transient classification
- [x] Stream idle timeout; mid-stream error events surfaced (never silently swallowed — locked by tests)
- [x] Empty-response guard (message_start-only / usage-only streams are transient errors — locked by tests)
- [x] Usage accounting per model + per session; context-window registry + pricing table
- [x] Model catalogs (Ollama /api/tags, OpenAI /v1/models, Anthropic /v1/models)
- [x] Ollama server manager: start/stop/status/pull/list/delete (PID file + /proc cmdline verification before kill — fixes the Python PID-reuse bug); TUI `/model` popup exposes all of it (inline pull progress, active-model delete guard), targets the active backend's base URL (not a hardcoded localhost), verifies liveness via `/api/version`, and surfaces the server's own pull error immediately; plus a browsable pull picker backed by the ollama.com library catalog with local filtering and per-model variant sizes

### Tools & sandbox (13)
- [x] read_file (paged, sensitive-path deny with .env-component semantics — no .environment-setup.md false positives)
- [x] write_file (append, blank-out guard, cwd sandbox incl. dangling-symlink escape resolution — locked by tests)
- [x] edit_file (exact-once / replace_all)
- [x] list_files, search_files (regex + glob + context)
- [x] run_command — Plan: no-shell allowlist executor (bare PATH-resolved names, canonicalized short flags incl. `--flag=value` forms, global output-flag deny, exec-flag deny on readers (`rg --pre`, `fd --exec`), git read-only subcommands with fsmonitor disabled, subcommand-gated toolchain metadata (`cargo tree --offline`, `npm ls/why`, `pip list/show`, `go version`), version-only interpreters, sensitive paths blocked for readers) — locked by tests
- [x] Parallel safe tool calls (`parallel_tools`, order-preserving JoinSet) and `spawn_agent` subagents (plan-only children, depth + concurrency guards, shared cancel, `subagent-*` tagged sessions) — locked by tests
- [x] Context-based skill hints (`suggest_skill` keyword matcher over name/description, once per skill per session, `skill_hints` config toggle) — termux-ai tip parity, locked by tests
- [x] Ollama: HTTP DELETE for /api/delete (405 fix), status probe with 3s timeout, live panel refresh every 5s, thinking-only replies surfaced as the answer — locked by tests
- [x] Markdown rendering: nested/`***` emphasis, double-backtick code, setext headings, `~~~` fences, HR variants, trailing hashes, images; code syntax coloring; ASCII mermaid rendering (flowchart + sequence) with fallback — locked by tests
- [x] fetch_url — SSRF guard validating EVERY redirect hop, private/CGNAT/IPv4-in-IPv6/6to4/NAT64 ranges, github token only on api.github.com, ~500KB cap
- [x] web_search (DDG HTML + Wikipedia API fallback)
- [x] git tool (read actions any mode; stage/commit Build+confirm)
- [x] clone_repo (https-only, shallow, temp dir, timeout + group kill)
- [x] graphify (Mermaid dep graph + defs + routes + models for py/js/ts/tsx/jsx/go/rs/java/kt/sql)
- [x] project_info
- [x] todo_write (session checklist, plan-safe; state shared with the agent, `Todos` event for TUI/JSON)

### Agent loop
- [x] BUILD/PLAN modes, batch confirmation (full args, default No, 'a' = per-TURN auto-approve — not process lifetime)
- [x] Safe tools auto-run; mutations sequential after confirmation
- [x] LoopGuard-lite: hard iteration cap, identical-batch repeat stop, 3-consecutive-failure stop, reflect-on-failure note
- [x] Truncation coaching (finish_reason=length → split-the-write note)
- [x] Deterministic auto-compaction at 80% of the model window (tool results → snippets, oldest messages dropped)
- [x] Changed-files footer; usage logging per turn
- [x] Untrusted-data framing rule in TOOL_RULES (prompt-injection mitigation)

### Sessions
- [x] SQLite + FTS5 (phrase-quoted MATCH, LIKE fallback), workspace-scoped (git-root anchor), auto-resume, named/tagged sessions, load/list/rename/delete, undo pair, VACUUM INTO backup (keeps `backup_retention`, default 5), forward-only `PRAGMA user_version` migrations
- [x] CLI: `tuiai sessions list|search|rename|delete|export`, `tuiai backup`, `tuiai usage`

### Surfaces
- [x] TUI (ratatui): markdown+mermaid rendering, streaming transcript, tool steps, confirm modal (scrollable full args), model/sessions popups, status bar (BUILD/plan, backend:model, usage), input history, multi-line (Ctrl+J), mouse scroll, Ctrl+T, Ctrl+C cancel-then-exit
- [x] Cursor-aware input editor (←/→/Home/End/Delete, Ctrl+←/→ word jump, Ctrl+W/Ctrl+U, context-aware ↑/↓) + bracketed paste — multi-line pastes edit in the buffer instead of auto-submitting per line (fixed ← acting as backspace)
- [x] Rich markdown: fixed double-render bug (streaming now re-parses the full assistant buffer), heading bars, framed code blocks on dark bg, aligned tables, task lists ☐/☑, nested lists, `~~strike~~`, `_italic_`, styled links, airy block spacing, reply close marker └─
- [x] TUI backend manager (list/add/edit/delete, preset picker, masked keys), actionable help (Enter runs commands), session search/delete, drag-to-select output copying (auto-copies to system clipboard + status flash + `REVERSED` highlight), `/copy` (`last|sel|all|input`) + Ctrl+Y, `/paste` + Ctrl+V (with `termux-clipboard`, `wl-paste`, `xclip`, `xsel`, `pbpaste` + OSC52 copy, plus `BackendForm` paste), `/mouse` capture toggle for native drag-select, `/rename`, `/export`
- [x] Local Magnitude backend (`ProfileKind::Magnitude`, built-in `magnitude` profile over `/inference/v1`, `tuiai magnitude` CLI lifecycle/model commands, and Ollama-parity TUI `/model` manager with `load`, `recommend`, and `pull`)
- [x] TUI todo/info sidebar (80/20 split, F2 or /sidebar): context tokens + % bar vs model window, model-managed checklist via `todo_write` tool (`Todos` event), per-turn tool activity, backend/model/mode/elapsed — fixed the blank-transcript scroll bug (u16::MAX overshoot) with true bottom-anchored scrolling and corrected PgUp/PgDn/wheel direction
- [x] CLI JSON-lines (`tuiai run -j`) with proper exit codes (Fatal/TurnEnd ok=false → 1)
- [x] HTTP daemon (`tuiai serve`): SSE /chat + /confirm/{id} + /models + /sessions + /health + /mcp/approvals, bearer-token auth (auto-generated); confirmation decisions land in `mcp-audit.jsonl`
- [x] MCP stdio server (`tuiai mcp` / `tuiai mcp serve`): initialize, tools/list, tools/call, ping — plan-safe by default, TUIAI_MCP_BUILD=1 for writes; write-capable calls are audited (tool/mode/outcome/args digest)
- [x] Runtime identity preamble (`Agent::runtime_identity()`): every backend/model receives compact `TuiAi v<version>` identity, OS, active backend/model, mode (`BUILD`/`PLAN`/`no-tools`), supported features, and live built-in/MCP tool summary (also omits `TOOL_RULES` when tools are disabled)
- [x] MCP client (`mcp_client.rs`, `tuiai mcp list|show|add|remove|enable|disable|test|tools|search|call|import`, TUI `/mcp`): stdio, Streamable HTTP (`Mcp-Session-Id`, JSON + SSE), and legacy SSE (`event: endpoint`); smart on-demand tool router (`mcp-catalog.json` cache, IDF keyword pre-selection capped at `10` local / `24` cloud + `mcp_search`/`mcp_call` meta-tools, no attach-all); `${ENV_VAR}` header/env expansion, HTTPS enforcement, confirm-gated by default with `trusted`/`trust_tools`/`allow_tools`/`deny_tools` globs, audited to `mcp-audit.jsonl`

### Skills & docs pipeline
- [x] 40 bundled skills embedded at build time (core `skills` module), `tuiai skills seed|list|show`, `--skill` flag, TUI `/skills` popup (Enter toggle per session, `p` preview, `s` seed; active skills listed in the sidebar; `/new` clears them)
- [x] Mermaid: TUI rendering + `tuiai mermaid <file>` offline HTML export (mermaid.js cached locally), TUI /mermaid on last reply

### Ops
- [x] `tuiai import` — config + skills + full history DB from termux-ai (schema-resilient; verified against a real 372-conversation install)
- [x] `tuiai update` — GitHub Releases, SHA-256 verification, atomic swap with .bak
- [x] manage.sh — single bundle: install (from-release checksum verify / --local, Termux-aware bin dir, PATH marker), uninstall (`--purge`), release pipeline (bump → verify → build → tag → push → install), cargo shortcuts (build/clean/check/verify/run)
- [x] docs/SOAK.md long-run checklist
- [x] CI (fmt + clippy -D warnings + tests + `cargo audit`, weekly advisory scan) and release matrix (musl x64/arm64, android, macOS both)
- [x] Crash log (`crash.log`, `TUIAI_CRASH_LOG` override) and MIT LICENSE file
- [x] Project config overlay (`.tuiai.toml`, deep-merge, `--no-project-config`) and `docs/THREAT_MODEL.md` + `docs/DEPLOYMENT_GUIDE.md`

## Deliberately cut (per the lean decision)
Office/PDF reading · weather tool · `test` tool (run_command covers it) · EN/ID chat gating · persistent checkpoints/auto-continue · done-claim guard/auto-verify/mutation ledger · gather-then-execute nudges · smart paste · folding/pager/process modes · model prefetch daemon · auto-router · TTS/share · pinning/prune · Bing parser · /expand.

## Known gaps (candidates for later)
- TUI transcript is rebuilt per TextDelta (fine for small replies; throttle if long docs feel slow)
- MCP: no resources/prompts surfaces (tools only); client supports `stdio`, `streamable_http`, and `sse`
- HTTP daemon: single in-flight conversation per request (stateless via the store — by design)
- No cross-hop resolve pinning for DNS-rebinding (redirect validation covers the practical cases; documented)
- Clipboard uses OSC52/native tools; no built-in image/file clipboard
- Release workflows and tags have not been exercised yet (local commits only)
