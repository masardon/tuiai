# Production Readiness

**Version:** 2.2
**Status:** Active
**Last updated:** 2026-12-21

This document is the working plan for taking TuiAi from "powerful single-user tool"
to "defensible production deployment". It records **verified** status against the
codebase (not aspirations), ordered in three phases, with explicit acceptance
criteria. Update it whenever a phase lands; keep claims testable.

## 1. Verified baseline

What is already production-grade today (checked against the tree at the time of
writing):

- **Backends:** native Ollama (`/api/chat`, NDJSON, `think`, `keep_alive`),
  Magnitude (OpenAI-compatible `/inference/v1`, `MagnitudeMgr`, `/model` TUI
  manager), OpenAI-compatible, Anthropic, and native Gemini `v1beta` streaming.
- **Agent runtime:** Plan/Build modes, tool-call loop with iteration cap,
  auto-compaction, retries/backoff, empty-stream guards, usage accounting.
- **MCP:** inbound stdio server (`tuiai mcp`, audited) **and** outbound MCP client
  (`crates/core/src/mcp_client.rs`, `stdio` / `streamable_http` / `sse`,
  confirm-gated by default, `${ENV_VAR}` headers/env, HTTPS enforcement,
  `tuiai mcp` subcommands, `/mcp` TUI command).
- **Security boundaries (single-user):** Plan-mode command allowlist
  (`crates/core/src/tools/plan.rs`), CWD write sandbox with symlink protection,
  SSRF guard on `fetch_url` (`TUIAI_FETCH_ALLOW_PRIVATE` opts into private hosts),
  interactive confirmation for write tools, MCP write tools gated by
  `TUIAI_MCP_BUILD=1`.
- **Sessions:** SQLite history with FTS search, workspace scoping, rename/delete,
  export, and `VACUUM INTO` backups (`tuiai backup`).
- **Skills:** bundled set seeded into the config dir, `tuiai skills
  list|seed|show`, and a `/skills` TUI browser/toggler.
- **Ollama UX:** `/model` manager (start/stop/status/pull/list/delete), browsable
  catalog and variant picker with sizes, targeting the active backend's base URL.
- **Delivery:** release profile has `lto`, `opt-level = "s"`, `strip = true`;
  `release.yml` cross-compiles five targets (linux musl x86_64/aarch64, android
  aarch64, darwin x86_64/aarch64) and publishes `sha256sums.txt`;
  `manage.sh install` verifies checksums; `tuiai update` swaps atomically with
  `.bak` rollback.
- **Verification:** `cargo fmt`, clippy `-D warnings`, and 215 tests run in CI.

## 2. Readiness gaps

| Area | Current state | Phase |
| :--- | :--- | :--- |
| License file | Missing while `Cargo.toml` declares MIT | 1 |
| Dependency audit | No `cargo audit` in CI | 1 |
| Documentation drift | Stale claims, wrong paths, unversioned plan | 1 |
| DB schema evolution | `PRAGMA user_version` migrations (done) | 2 |
| MCP audit trail | JSONL + `GET /mcp/approvals` (done; no TUI view) | 2 |
| Crash diagnostics | Panic hook → `crash.log` (done) | 2 |
| Backup retention | `backup_retention` (default 5) (done) | 2 |
| Secret storage | Plaintext keys in `config.json` (0600); masked on print | 2 |
| Project config | `.tuiai.toml` overlay (done) | 3 |
| Threat model | `docs/THREAT_MODEL.md` (done) | 3 |
| Deployment guide | `docs/DEPLOYMENT_GUIDE.md` (done) | 3 |

## 3. Phase 1 — Release hygiene & trust

Goal: a released artifact has a license, dependency risk is monitored, and the
documentation matches reality. No runtime behavior changes.

### 1.1 License file
- **Status:** done in this phase.
- **Priority:** P0 · **Effort:** S
- **Acceptance:** `LICENSE` exists with MIT text and `Copyright (c) 2026 masardon`;
  README links to it; `Cargo.toml` `license = "MIT"` stays consistent.

### 1.2 Release artifact hygiene
- **Status:** already shipped (verify, do not re-implement).
- **Priority:** P0 · **Effort:** S
- **Acceptance:** `[profile.release] strip = true`; `release.yml` builds all five
  targets and publishes `sha256sums.txt`; `manage.sh install` verifies the
  checksum; `tuiai update` verifies against the same sums before swapping.

### 1.3 Dependency audit in CI
- **Status:** done in this phase.
- **Priority:** P1 · **Effort:** S
- **Acceptance:** an `audit` job runs `cargo audit` on push, PR, and a weekly
  schedule; a vulnerable advisory fails the workflow.

### 1.4 Documentation accuracy
- **Status:** done in this phase.
- **Priority:** P1 · **Effort:** S
- **Acceptance:** README test count equals `cargo test --workspace`; `/model`
  behavior, Ollama manager, catalog picker, and skills docs match the code;
  `docs/PARITY.md` uses real paths/feature names; this document is versioned and
  free of `$(date …)` placeholders.

## 4. Phase 2 — Operational safety

Goal: survive a long-lived install — schema upgrades, auditability, and failure
diagnosis.

### 2.1 SQLite schema migrations
- **Status:** done in this phase.
- **Priority:** P1 · **Effort:** M
- **Plan:** adopt `PRAGMA user_version` with forward-only, transactional
  migrations in `crates/core/src/store.rs`; run on open before the FTS rebuild.
- **Acceptance:** opening a database created by the previous schema upgrades it
  in place without losing conversations/messages; a test creates a v0 database,
  opens it, and asserts rows survive plus `user_version` is current; failed
  migrations roll back and leave the DB usable.

### 2.2 MCP approval audit trail
- **Status:** done in this phase (JSONL + HTTP endpoint; no TUI view yet).
- **Priority:** P1 · **Effort:** M
- **Plan:** append-only JSONL at `<config_dir>/mcp-audit.jsonl` written for every
  write-capable MCP tool call and every HTTP confirmation decision, including
  timestamp, tool name, outcome, arguments digest, and Plan/Build mode. Expose
  read-only `GET /mcp/approvals` from `tuiai serve`.
- **Acceptance:** MCP `write_file`/`git` write/`run_command` calls produce one
  JSON line each; HTTP confirmations log `approved`/`denied`/`auto-approved`;
  the endpoint returns them newest-first with a limit; no tool arguments are
  written verbatim (digest only); malformed/missing log returns an empty list,
  not an error.

### 2.3 Crash log
- **Status:** done in this phase.
- **Priority:** P2 · **Effort:** S
- **Plan:** install a panic hook in the CLI that appends version, timestamp, and
  backtrace (when `RUST_BACKTRACE` is set) to `<config_dir>/crash.log`; allow an
  override path via env.
- **Acceptance:** a deliberate panic writes one entry and the process still exits
  non-zero; the log is created `0600`; a broken/unwritable log path never masks
  the original panic.

### 2.4 Backup retention
- **Status:** done in this phase (was hardcoded to five).
- **Priority:** P2 · **Effort:** S
- **Plan:** timestamped backup filenames and `backup_retention` (default 5)
  pruning after each successful backup.
- **Acceptance:** directory pruning keeps the N newest `backup-*.db` files and
  ignores other files; zero/invalid retention is clamped to one and never
  deletes the file just written; covered by a unit test.

### 2.5 Secret storage decision
- **Status:** accepted risk; masking fixed in this phase, threat-model write-up
  lands in Phase 3.
- **Priority:** P2 · **Effort:** S
- **Decision:** keep API keys in `config.json` with mode `0600` (current
  behavior) and document the risk plus mitigations. A keyring backend is a future
  option, not a blocker.
- **Acceptance:** `docs/THREAT_MODEL.md` states the storage model and residual
  risk; every CLI/TUI path that prints config masks key material
  (`tuiai config get|list`, `tuiai backend show`, `/backend` all mask; covered by
  the Phase 3 review).

## 5. Phase 3 — Deployment & hardening docs

Goal: an operations team can deploy, review, and run TuiAi without reading the
source.

### 3.1 Project-level config overlay
- **Status:** done in this phase.
- **Priority:** P2 · **Effort:** M
- **Plan:** load the nearest `.tuiai.toml` walking up from the cwd, deep-merged
  over the user config; precedence: defaults < user config < project config.
  Disable with `--no-project-config` / `TUIAI_NO_PROJECT_CONFIG=1`.
- **Acceptance:** a test repo with `.tuiai.toml` selects the project backend and
  model; user config still applies for unset keys; the flag/env disables the
  overlay; invalid project files warn and fall back instead of crashing; covered
  by merge/discovery tests.

### 3.2 `docs/THREAT_MODEL.md`
- **Status:** done in this phase.
- **Priority:** P1 · **Effort:** M
- **Coverage:** exact Plan-mode allowlist and Build-mode write sandbox; where API
  keys live and where they are sent; SSRF guard behavior (including
  `TUIAI_FETCH_ALLOW_PRIVATE`); prompt-injection framing rule for untrusted tool
  output; MCP write approval and audit trail; update integrity (sha256 + `.bak`);
  a reviewer checklist.

### 3.3 `docs/DEPLOYMENT_GUIDE.md`
- **Status:** done in this phase.
- **Priority:** P1 · **Effort:** S
- **Coverage:** Ollama setup on Linux/WSL/Termux (including the common
  model-directory permission failure), binding services to `127.0.0.1`, the
  `tuiai serve` token, config/history/skills paths, offline usage, upgrade and
  rollback, and a short compliance checklist.

### 3.4 Nice-to-have docs (deferred)
`docs/SKILL_DEVELOPMENT.md`. OpenAPI generation (`crates/server/src/openapi.rs`,
served at `/openapi.json` and `/api/v1/openapi.json`) is now shipped.

## 6. Deliberately deferred (product scope, not readiness)

The previous draft of this plan mixed product ideas into a readiness document.
These are explicitly **not** planned here unless a product decision is made:

- Remote skill marketplace, registry, and `skills install|uninstall|search`.
- Multi-user/team mode, shared skill directories, cross-user sessions.
- Theming (`/theme`, theme files).
- Backend groups, API-key expiry/rotation, capability probing in `backend test`.
- Per-session `-b/--backend` override.
- Quick-prompt presets, keyboard macros, pre/post-turn hooks.
- Further binary trimming/lazy-loading beyond the current release profile.

Rationale: each adds product surface and support burden without changing whether
a single user can safely run TuiAi in production. Revisit after Phase 3.

## 7. Verification

Run before closing any phase:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo audit
cargo build --release --workspace
file target/release/tuiai && ls -lh target/release/tuiai   # stripped, expected size
```

Phase sign-off also requires the matching acceptance criteria above and a docs
update in the same commit series.
