# Soak testing

TuiAi is used for long, interruptible coding sessions. Run this checklist before cutting a release or after changing the agent loop, providers, or TUI event handling.

## Setup

```bash
cargo build --release
export TUIAI_CONFIG_DIR=/tmp/tuiai-soak   # isolate from your real history
./target/release/tuiai
```

Use a local Ollama or Magnitude model for the long runs so a stalled network cannot mask a leak:

```bash
tuiai ollama pull qwen2.5:3b
tuiai config set backends.ollama.model qwen2.5:3b

# or Magnitude
tuiai magnitude start
tuiai magnitude pull <MODEL_ID>
tuiai backend use magnitude
tuiai config set backends.magnitude.model <MODEL_ID>
```

## 1. Multi-hour TUI session

- [ ] Run a real task in BUILD mode for at least 2 hours (many turns, file edits, commands).
- [ ] Watch RSS: `while sleep 300; do ps -o rss=,etime= -p "$(pgrep -n tuiai)"; done`
      Growth should plateau; a steady climb across idle periods is a leak.
- [ ] Exercise compaction at least twice (`/tokens` shows the window; lower `compact_at` to force it).
- [ ] Resize the terminal repeatedly while a turn streams; no panic, no garbled layout.
- [ ] Scroll far back, then press `End`/new output; scrolling stays responsive.

## 2. Provider resilience

For each configured backend (OpenAI-compatible, Anthropic, Gemini, Ollama, Magnitude):

- [ ] Start a long stream, then drop the network / stop Ollama mid-stream.
      Expect a transient error, not a hang; `stream_idle_timeout` (default 240 s) must fire.
- [ ] Retry after the outage succeeds without restarting the TUI.
- [ ] Cancel with `Ctrl+C` while tools are pending; no orphaned confirmation modal.
- [ ] Switch backends mid-session (`/backend`) and continue; context is preserved.

## 3. Tools and confirmations

- [ ] Approve, decline, and "always" a batch; each decision is reflected immediately.
- [ ] Ask for a task that repeats a failing command; the loop guard stops after 3 failures.
- [ ] Trigger a plan-mode write attempt; it is refused, not silently ignored.
- [ ] Fetch a large page and confirm ANSI/OSC escapes do not reach the terminal.
- [ ] Run `graphify` on a large repo; memory returns to baseline after the turn.

## 4. Sessions and storage

- [ ] `/new`, `/rename`, `/export`, `/sessions <query>` (FTS), delete a session (press `d` twice).
- [ ] Quit and relaunch in the same workspace; the last session resumes.
- [ ] `tuiai sessions list`, `tuiai sessions export`, `tuiai backup`, `tuiai usage` all succeed.
- [ ] Check permissions: `stat -c '%a %n' "$TUIAI_CONFIG_DIR" "$TUIAI_CONFIG_DIR/tuiai.db"` → `700`, `600`.

## 5. Server and MCP

- [ ] `tuiai serve` for 30+ minutes with repeated `/chat` streams; memory plateaus.
- [ ] Reconnect SSE clients after a disconnect; the process stays healthy.
- [ ] MCP stdio survives large `tools/list` and repeated calls; no stderr noise.
- [ ] External MCP client (`stdio`, `streamable_http`, `sse`): `tuiai mcp test` succeeds, offline servers warn gracefully without aborting turns, expired Streamable HTTP sessions (`404`) reconnect once cleanly, and `/mcp reload` drops stale child processes.

## Reporting

Record: commit hash, OS/terminal, provider/model, duration, RSS at start/end, and any errors from the TUI or `tuiai serve`. File reproducible issues with the prompt and mode used.
