# Threat Model

**Audience:** security reviewers and operators deploying TuiAi.
**Last updated:** 2026-12-19.
This model describes the current code, not a roadmap. Controls that are not in
the tree are listed as residual risk.

## 1. Scope and assumptions

TuiAi is a **single-user, local-first** terminal application. It assumes:

- The OS account, terminal, shell, and `~/.config/tuiai` are trusted.
- The user supervises Build-mode actions; TuiAi is not an unattended automation
  runner.
- The LLM endpoint is chosen by the user. A malicious endpoint is equivalent to
  a malicious model and is outside the sandbox's control.

Out of scope: OS/kernel exploits, a compromised GitHub release channel, a
compromised local user account, and multi-tenant isolation (there is none).

## 2. Assets and trust boundaries

Assets: provider API keys, conversation history/source code, the user's shell and
filesystem, the update channel, and the MCP/HTTP surfaces.

```mermaid
flowchart LR
    User[User] -->|prompt / approvals| App[TuiAi process]
    App -->|API key + chat| LLM[Configured LLM endpoint]
    App -->|/api/*| Ollama[Local Ollama]
    App -->|/inference/v1| Magnitude[Local Magnitude :10100]
    App -->|tools| FS[Workspace files]
    App -->|run_command| Shell[OS shell]
    App -->|fetch_url| Net[Internet]
    MCPClient[MCP client] -->|stdio JSON-RPC| App
    HTTPClient[HTTP client] -->|Bearer token| App
    App -->|append| Audit[mcp-audit.jsonl]
```

Trusted: user, local OS, config dir. Untrusted: model output, tool output, fetched
web content, MCP/HTTP clients (authenticated but not trusted to be benign).

## 3. Controls

### 3.1 Plan mode (default) — read-only

`run_command` is not a shell in Plan mode. `crates/core/src/tools/plan.rs`:

- Bare command names resolved via PATH; metacharacters (`> < & ; $ ` \ { } ( )
  newline`) and interpreters/package managers are rejected.
- Allowlist: `ls cat head tail grep find wc sort uniq cut file stat du df diff
  echo pwd which printenv tree ps uname date git`, plus pure readers
  `rg fd bat nl tac sha256sum md5sum strings jq realpath readlink basename
  dirname xxd id whoami`.
- Output-writing flags are denied (`sort -o/--output`, `date -s/--set`,
  `find -delete/-exec/-execdir/-ok/-okdir/-fprintf/-fls`, `git -c/-o/-O/--output/
  --exec-path/--config-env/--git-dir/--work-tree/--no-index/--ext-diff/
  --open-files-in-pager`). Blocked flags are checked **before** short-flag
  expansion (and `find` skips short-flag bundling), and `--flag=value` forms
  are matched against the blocked list too. Command-executing flags on readers
  are denied (`rg --pre`, `fd -x/-X/--exec/--exec-batch`). Every spawned
  pipeline child runs in its own process group (`process_group(0)`) so timeout
  cleanup cannot signal TuiAi itself.
- Toolchain metadata readers are subcommand-gated (no code execution):
  `cargo tree/metadata` require `--offline` (no registry/lockfile writes),
  `npm/pnpm/yarn` allow `ls/list/why/outdated/view/info`,
  `pip/pip3` allow `list/show`, `go` allows `version`. Bare `--version`
  queries are allowed. Everything else on these tools (build/test/clippy,
  install/run/exec) is rejected — package managers run lifecycle scripts and
  compilation runs build scripts.
- Interpreters (`python3 python node rustc java deno bun`) are version-only:
  argv must be exactly `[prog, --version|-V|-version]`, so `-c`/`-e`/scripts
  are structurally impossible in Plan mode.
- Git is limited to a strict read-only subcommand set (`status`, `diff`, `log`,
  `show`, `blame`, `shortlog`, `describe`, `rev-list`, `rev-parse`, `ls-files`,
  `grep`) — `branch`, `tag`, and `remote` are excluded. Both `git_tool` and
  Plan-mode `run_command` inject `-c core.fsmonitor=false -c core.pager=cat`
  (and `diff.external=` in `plan.rs`).
- Sensitive paths (`.ssh/`, `.aws/`, `.gnupg/`, `.netrc`, `.git/credentials`,
  `.env*`, `id_rsa*`, `/proc/self`, the TuiAi config) are blocked for read
  commands (`cat`-family, `rg`, `fd`, `bat`, `nl`, `tac`, `strings`, `xxd`,
  `jq`), `read_file`, and `search_files` (including directory bases without a
  trailing slash).

### 3.2 Build mode — writes behind confirmation

- `write_file`/`edit_file` require Build mode; `git` stage/commit and shell
  commands require a confirmation with a full argument preview, default **No**.
  `a` approves only the current turn, not the process lifetime.
- Writes are confined to the canonicalized working directory. Parent directories
  and the final target are resolved, including dangling relative `..` symlinks
  via lexical normalization (`normalize_lexical`), before the boundary check
  (`sandbox_check`).
- Non-interactive `tuiai run` (piped stdin or `--json`) declines write/command
  tool batches unless `-y` / `--yes` is explicitly passed.
- `write_file` refuses to blank a non-empty file unless `allow_empty=true`.
- Safe (read-only) calls within a batch execute concurrently, bounded by
  `parallel_tools` (default 6). Mutating calls execute strictly sequentially
  after approval, so writes never race.
- **Residual risk:** in Build mode `run_command` runs `bash -c` with the user's
  privileges and is **not** OS-sandboxed. It can read/write anything the account
  can. The confirmation gate is the only control; review commands before
  approving.

### 3.3 Network: `fetch_url` SSRF guard

`crates/core/src/tools/web.rs`:

- Only `http`/`https`.
- Redirects are not followed automatically; every hop is validated (max 5).
- Private, loopback, link-local, unspecified, broadcast, multicast, CGNAT,
  `0.0.0.0/8`, `192.0.0.0/24`, TEST-NET/benchmark ranges (`192.0.2.0/24`,
  `198.18.0.0/15`, `198.51.100.0/24`, `203.0.113.0/24`), `240.0.0.0/4`,
  IPv6 ULA (`fc00::/7`), site-local (`fec0::/10`), Teredo (`2001:0000::/32`),
  IPv4-mapped/compatible, 6to4, and NAT64 targets are rejected after DNS
  resolution.
- `GITHUB_TOKEN`/`GH_TOKEN` is sent **only** to `api.github.com`.
- Response size is capped (~500 KB).
- `TUIAI_FETCH_ALLOW_PRIVATE=1` disables the address check; treat it as a
  deliberate weakening.
- **Residual risk:** DNS rebinding between validation and connection is not
  pinned. Redirect validation covers the practical cases.

### 3.4 Secrets

- `config.json` and the history DB are written `0600`; the config dir is `0700`.
- Untrusted `.tuiai.toml` repo overlays are filtered through an explicit
  allowlist (cannot override `base_url`, `api_key`, `kind`, `tools_enabled`,
  `token`, `system_prompt`, or `system_instruction`).
- API keys are masked by `tuiai config list|get`, `tuiai backend show`, and the
  TUI backend manager.
- Tool read paths deny the config file; `mcp-audit.jsonl` stores only SHA-256
  digests of tool arguments, never raw arguments.
- **Residual risk:** keys are plaintext at rest (no OS keyring). Anyone who can
  read the user's files can read the keys. Mitigate with disk encryption and
  per-user accounts.

### 3.5 Prompt injection

Tool results and fetched content are framed in the system prompt as
**untrusted data** and never as instructions. The impact of a successful
injection is bounded by the same mode rules: reads only in Plan mode, and a
confirmation prompt for every mutation in Build mode. Do not use per-turn
auto-approve on untrusted repositories.

### 3.6 MCP server (stdio)

- Read-only tools by default. `TUIAI_MCP_BUILD=1` exposes write tools.
- Write-capable calls are appended to `<config_dir>/mcp-audit.jsonl`
  (timestamp, mode, tool, outcome, argument digest).
- **Residual risk:** the MCP client decides when to call a tool; TuiAi does not
  have an approval UI in stdio mode. Only enable Build mode for clients you
  trust, and review the audit log after agent sessions.

### 3.6b MCP client (outbound: `stdio`, `streamable_http`, `sse`)

- `mcp_servers` is excluded from `PROJECT_ALLOWED_KEYS`, so untrusted `.tuiai.toml`
  files cannot spawn commands or connect to remote servers.
- Remote HTTP/SSE URLs are parsed with `reqwest::Url`; plain `http://` is
  restricted to loopback hosts (`localhost`, `127.0.0.1`, `::1`).
- Legacy SSE `event: endpoint` redirects are checked for same-origin match
  (scheme + host + port) before any authenticated `POST`.
- External MCP tool calls require user confirmation by default; only servers
  with `trusted: true` or matching `trust_tools` globs skip prompting.
- Executed MCP client calls are audited to `mcp-audit.jsonl` (`mcp-plan` /
  `mcp-build`, SHA-256 args digest only).
- Secrets in `headers` and `env` support `${ENV_VAR}` expansion and are masked
  in `tuiai config list|get` and `tuiai mcp show`.
- **Residual risk:** stdio MCP servers run with the user's OS permissions and
  remote MCP servers can return untrusted prompt-injection payloads (treated as
  untrusted tool output). Only register servers you trust.

### 3.7 HTTP daemon

- Binds `127.0.0.1` only; every route except `/health` and `/api/v1/health`
  requires `Authorization: Bearer <token>` (compared in constant time via
  `ct_eq`).
- Auto-generated tokens use 64 hex chars of CSPRNG entropy (`new_secret()`),
  saved `0600`, and retrieved via `tuiai config get token` (not echoed on
  stdout when persisted).
- `GET /mcp/approvals` exposes the audit log to authenticated clients.
- **Residual risk:** no TLS. Do not expose the port directly; use an SSH tunnel
  or a TLS-terminating reverse proxy with its own auth if remote access is
  required.

### 3.7b Subagents (`spawn_agent`)

- `spawn_agent` is classified safe and runs inside the parallel batch executor.
- Children are **plan-mode only**: `build_mode = false`, so writes and build-mode
  shell commands are auto-declined (children have no confirmation UI).
- No nesting: children reject `spawn_agent` (depth guard).
- Concurrency cap: at most 4 concurrent children per agent; the parent's stop
  flag is shared, so Ctrl+C cancels the whole tree.
- Child sessions are tagged `subagent-<call-id>` and visible in `/sessions`
  for audit; their internal events are drained (quiet), only the final report
  returns as the tool result.
- MCP stdio does not expose `spawn_agent` (agent-loop only; use `/chat`).

### 3.8 Update channel

`tuiai update` and `./manage.sh install` download from GitHub Releases over
HTTPS, enforce **fail-closed** exact-filename SHA-256 verification against
`sha256sums.txt` (aborting if missing, unreachable, or unmatched), refuse
unknown OS/architecture targets, and swap atomically with a `.bak` rollback. A
compromised release (valid sums) is outside the model.

The TUI also performs a non-blocking update check at startup: one HTTPS GET to
`api.github.com` at most once per 24h (cached in `update-check`;
`TUIAI_NO_UPDATE_CHECK=1` disables it). It only compares version numbers —
nothing is downloaded or executed automatically.

### 3.9 Terminal safety

Fetched/model text is rendered as terminal cells; ANSI/OSC sequences from
untrusted content are not interpreted as terminal control. Clipboard uses OSC52
or native tools and is user-initiated.

## 4. Monitoring and incident review

- `mcp-audit.jsonl` — every write-capable MCP call and HTTP confirmation decision.
- `crash.log` — panics with version/location/backtrace (`TUIAI_CRASH_LOG`
  overrides the path).
- `usage_log` (SQLite) — per-model token usage.
- On suspected misuse: stop the daemon, rotate provider keys, inspect the audit
  log and `git status` in the workspace, and review shell history.

## 5. Reviewer checklist

- [ ] Plan-mode allowlist and blocked flags match `crates/core/src/tools/plan.rs`.
- [ ] `sandbox_check` still canonicalizes parents and resolves symlinks.
- [ ] Sensitive-path list covers the config directory for the deployment.
- [ ] `fetch_url` validates every redirect hop; private-range tests pass.
- [ ] `config.json`, the DB, and `mcp-audit.jsonl` are `0600`; dir is `0700`.
- [ ] No CLI/TUI path prints an unmasked API key.
- [ ] HTTP daemon binds loopback and rejects requests without the token.
- [ ] Write tools remain behind confirmation; per-turn auto-approve is explicit.
- [ ] `cargo audit` is green; review advisories against reachable features.
- [ ] MCP Build mode is enabled only where the client provides supervision.

## 6. Accepted risks

1. Plaintext API keys at rest (`0600`).
2. Build-mode `run_command` is not OS-sandboxed.
3. No TLS on the loopback HTTP daemon.
4. DNS-rebinding window in `fetch_url`.
5. MCP stdio has no in-app approval prompt (client-owned).
6. No multi-tenant isolation.
