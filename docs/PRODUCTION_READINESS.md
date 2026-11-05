# Production-Readiness Plan for TuiAi

**Version:** 1.0
**Status:** Draft
**Last Updated:** $(date +%Y-%m-%d)

## 1. Executive Summary

TuiAi is positioned as a "single-binary AI pair-programmer for your terminal." While it already possesses significant capabilities — including a rich TUI, backend agnosticism, agentic tooling, and session persistence — this document outlines the specific steps required to make it **production-ready** for power users, development teams, and enterprise adoption.

The goal is to transition TuiAi from a feature-rich open-source tool to a robust, enterprise-grade platform that boosts productivity and supports business expansion with confidence.

## 2. Why Production-Readiness Matters

Currently, TuiAi is an impressive technical demo and a powerful tool for individual power users. However, for company-wide adoption, several gaps must be addressed:

*   **Trust & Compliance:** Enterprises require audit trails, data privacy guarantees, and compliance with internal policies. The current sandbox is strong but not formally documented or auditable.
*   **Supportability:** Teams need clear upgrade paths, configuration management, and onboarding documentation. Without these, the "zero runtime dependencies" advantage becomes a deployment burden.
*   **Scalability:** The current design is single-user, workspace-scoped. Teams need multi-user support, shared skill libraries, and centralized backend management.
*   **Reliability:** A production tool must have predictable behavior, clear error handling, and resilience against network glitches or malformed LLM responses.

**Standing Out vs. Competitors:**
| Competitor | TuiAi Current | TuiAi Target (This Plan) |
| :--- | :--- | :--- |
| **aichat** | CLI only, ephemeral | TUI + Persistent Sessions + Skills |
| **mods (Charm)** | Pipeline automation | AI Terminal OS with UI & State |
| **Open WebUI** | Web browser based | Terminal-native, private, offline-first |
| **Generic CLI wrappers** | Basic chat + tool use | Full agentic loop, confirmation gating, marketplace |

TuiAi's unique combination of **Rust performance**, **TUI elegance**, **backend agnosticism**, and **sandboxed agentic tools** is largely unmatched. This plan formalizes the features needed to make that advantage undeniable in a business context.

## 3. Detailed Implementation Plan

### Item 1: Skill Marketplace Framework
**Why Important:** Skills are the primary mechanism for reusable automations. A marketplace lowers the barrier to entry for teams to share internal automations and for the community to contribute.
**Technical Implementation:**
*   **Skill Format:** Refine the markdown skill format (BRD, PRD, SAD, TSD, EPICS, MANUAL) to include a YAML front-matter header for metadata (name, description, tags, estimated runtime).
*   **Registry:** Implement a local skills registry (`~/.config/tuaiaskills/` or a project-relative `skills/` directory).
*   **Import/Export:** Add CLI commands `tuiai skills install <name|url>`, `tuiai skills uninstall <name>`, `tuiai skills search <query>`.
*   **Discovery:** Add a TUI sidebar panel or slash command `/skills` to browse available skills.
**Standout Factor:** Most AI CLIs have no concept of reusable, versioned automations. TuiAi's skill system, combined with a marketplace, becomes a "Homebrew" or "npm" for terminal AI automations.

### Item 2: MCP Write-Tool Safety & Auditing
**Why Important:** The `TUIAI_MCP_BUILD=1` flag exposes powerful write tools. Without auditing, this is a liability for businesses. Companies need to know *what* was approved and *when*.
**Technical Implementation:**
*   **Audit Log:** Introduce a persistent audit log (SQLite table `mcp_approvals`: `id`, `session_id`, `tool_name`, `arguments`, `approved_by`, `timestamp`, `status`).
*   **Dry-Run Mode:** Add a config flag or env var `TUIAI_MCP_DRY_RUN=1` that logs what *would* happen without executing tool writes.
*   **Approval History UI:** Modify the TUI sidebar (`F2`) or a new `/mcp-logs` command to display recent approvals.
*   **HTTP API Endpoint:** Extend the server (`tuiai serve`) to expose `GET /mcp/approvals` returning JSON of the audit log.
**Standout Factor:** Most CLIs either don't have an MCP server or have it as an afterthought. TuiAi's explicit, auditable approval flow sets a new standard for safe autonomous agent deployment.

### Item 3: TUI Theme & Layout Customization
**Why Important:** Companies have branding guidelines. Forcing the TuiAi colors/style is a friction point for UI-conscious teams.
**Technical Implementation:**
*   **Theme Config:** Create a `themes/` directory in the config. Define themes as simple JSON or TOML files (e.g., `theme_dark.json`, `theme_company.json`).
*   **Theme Keys:** Map TUI elements to theme keys: `sidebar_bg`, `token_bar_color`, `accent_key`, `mode_build_fg`, `mode_plan_fg`.
*   **Loading Mechanism:** Modify the TUI startup to read `TUIAI_THEME` env var or `config.json` `theme` field.
*   **Dynamic Switching:** Allow runtime theme switching via a slash command `/theme <name>`.
**Standout Factor:** Most terminal tools are stuck in a "dark blue on black" aesthetic. TuiAi's ratatui foundation already supports 24-bit color and complex layouts; making this skinnable makes it enterprise-viable.

### Item 4: Binary Profiling & Release Optimization
**Why Important:** The current `cargo install` flow is great for developers, but companies prefer static binaries or packaged installers. Startup time and binary size matter for CI/CD and Termux users with limited storage.
**Technical Implementation:**
*   **Profiling:** Run `cargo build --release` and measure size (`ls -lh target/release/tuiai`) and startup time (`time tuiai --version`).
*   **Stripping:** Ensure the build CI automatically strips debug symbols (`--release --strip`).
*   **Cross-Compilation:** Add GitHub Actions to build for `musl` (static Linux), `aarch64` (Termux/Android), and `apple-darwin`.
*   **Lazy Loading:** Investigate if skills can be loaded on-demand rather than at startup to reduce the initial memory footprint.
*   **Package Scripts:** Refine `install.sh` and `uninstall.sh` to be more robust (better checksum verification, PATH handling).
**Standout Factor:** While `aichat` and `mods` are also Rust binaries, TuiAi's comprehensive self-update (`tuiai update`) and atomic swap mechanism (`.bak` rollback) is more polished than the typical `cargo install` or `brew` experience.

### Item 5: Enterprise Backend Management
**Why Important:** Businesses have complex LLM routing needs: local privacy for code, cost-optimized models for drafting, and specific proprietary models for compliance. Managing 15+ presets per user is chaotic.
**Technical Implementation:**
*   **Preset Validation:** Enhance `tuiai backend test` to not just list models, but verify specific capabilities (function calling, tool use, context window).
*   **Per-Session Override:** Allow `tuiai run -b <backend_name>` or config per session to override the default backend without touching global config.
*   **Backend Groups:** Introduce "groups" in config (e.g., `group: privacy` -> Ollama, `group: cost` -> Groq). The `/backend` TUI command filters by group.
*   **API Key Rotation:** Add warnings/expiry tracking for API keys stored in `config.json`.
**Standout Factor:** The current preset system is already best-in-class for free-tier access. Making it group-aware and per-session controllable elevates it from "hobbyist config" to "enterior LLM ops."

### Item 6: Session & History Backup Automation
**Why Important:** Data loss is the #1 reason teams reject new tools. Automatic backups and easy restore are non-negotiable for production use.
**Technical Implementation:**
*   **Incremental Backups:** Modify `tuiai backup` to use SQLite's `VACUUM INTO` with a timestamp, but only create a new backup if the session has changed significantly (e.g., new messages since last backup).
*   **Retention Policy:** Add config `backup_retention_count` (default 10). Older backups are automatically pruned.
*   **TUI Restore Workflow:** Add a `/sessions backup/restore` interactive flow in the `/sessions` menu.
*   **Export Import:** Ensure `/export [file]` produces a valid Markdown/JSON that can be re-imported (`tuiai import --from <file>`).
**Standout Factor:** Many tools offer manual export. TuiAi's SQLite-centric approach + automated VACUUM INTO backups + TUI integration makes the "safety net" invisible until needed, which is the hallmark of good UX.

### Item 7: Productivity UX Enhancements
**Why Important:** "Power user" features like saved prompts and macro support dramatically reduce the repetitive friction of daily AI interaction.
**Technical Implementation:**
*   **Quick-Prompt Presets:** Allow saving prompt snippets in config: `quick_prompts: { "code_review": "Review the last commit and suggest fixes", "doc_summary": "Summarize the architecture of this project" }`. Accessible via `/prompt code_review`.
*   **Keyboard Macros (Stretch):** Record a sequence of TUI actions (prompt + tool uses) and replay them. (Note: This may be a v2 feature; start with saved prompts).
*   **External Hook Integration:** Allow `tuiai run` to execute a user-defined script before or after the AI turn (e.g., `on_start: git status`, `on_end: notify-send "Task done"`).
**Standout Factor:** Most CLIs are ephemeral. TuiAi's session persistence + quick-presets creates a "muscle memory" for AI interaction, turning the tool into a force multiplier for daily tasks.

### Item 8: Documentation & Onboarding Guides
**Why Important:** The learning curve for a tool this deep can be steep. Clear docs reduce the "time-to-productivity."
**Technical Implementation:**
*   **Corporate Deployment Guide:** Write a `docs/DEPLOYMENT_GUIDE.md` covering Ollama setup on Ubuntu/CentOS/Termux, firewall rules (127.0.0.1 only), and compliance checklist.
*   **Skill Development Tutorial:** A `docs/SKILL_DEVELOPMENT.md` showing how to write a skill from scratch, using the existing 40 as examples.
*   **API Reference:** Expand the server route documentation. Ensure `tuiai serve` has OpenAPI/Swagger generation or at least comprehensive inline help (`tuiai serve --help`).
*   **Video/Tutorial Scripts:** (Stretch) Outline scripts for a "TuiAi in 5 minutes" video.
**Standout Factor:** Most CLI tools have a `README.md` and a wiki. TuiAi's "living" docs, kept in sync with the code graph and skill system, can become the definitive reference for the "AI Terminal" category.

### Item 9: Multi-User / Team Mode Foundations
**Why Important:** Moving from "my terminal" to "our team's AI OS."
**Technical Implementation:**
*   **Shared Skill Directories:** Allow config `shared_skills_dir: /path/to/team_skills`. The TUI and CLI check both the user dir and the shared dir for skills.
*   **Config Inheritance:** When `cd`ing into a project with a `tuiai_config.toml` (or detecting a `.tuaiiconfig` at the repo root), the tool inherits settings (backend, model, quick_prompts) specific to that project, while falling back to user defaults.
*   **Multi-Session UI:** Enhance the `/sessions` TUI to show sessions from multiple users/ids if the SQLite DB supports it, or simply list all project-anchored sessions.
**Standout Factor:** Most AI tools are inherently single-user. TuiAi's workspace scoping (git root) is a start; project-relative config inheritance and shared skills directories make the leap to team collaboration natural rather than forced.

### Item 10: Security Hardening Review
**Why Important:** For any tool that runs shell commands and writes files, a formal security model is required for procurement sign-off.
**Technical Implementation:**
*   **Threat Model Document:** Write `docs/THREAT_MODEL.md` covering:
    *   **Sandbox Scope:** Exactly what `run_command` can and cannot do (refer to the existing `core` allowlist).
    *   **Data Flow:** Where API keys go (config.json, never sent over network except to the LLM endpoint).
    *   **SSRF Guard:** The exact validation logic for `fetch_url`.
    *   **Untrusted Data:** The "framing rule" for tool prompts to prevent prompt injection.
*   **Audit Checklist:** A markdown checklist for security reviewers.
*   **Dependency Scan:** Ensure `cargo audit` and `cargo deny` are part of the CI pipeline and the results are published (e.g., in the GitHub Releases).
**Standout Factor:** Most open-source AI wrappers have "trust me, it's safe" vibes. TuiAi's explicit threat model, sandbox allowlists, and dependency audit pipeline provide the **provable safety** enterprises require.

## 4. Mermaid Diagrams

### 4.1 Skill Marketplace Flow
```mermaid
flowchart TD
    A[User types tuiai skills install] --> B{Check local registry}
    B -- Not found --> C[Download from URL/Registry]
    C --> D[Extract skill markdown + YAML front-matter]
    D --> E[Add to local skills dir ~/.config/tuaiaskills/]
    E --> F[Update skills index]
    F --> G[User can now: tuiai run -s <skill_name>]
    G --> H[Skill drives graphify → read → write pipeline]
```

### 4.2 Enterprise Backend Management Architecture
```mermaid
graph TD
    A[User/Team] -->|Config File| B[Global Backend Presets (15+ free tiers)]
    A -->|Per-Session Override| C[Session-Backed Backend Config]
    A -->|Project Root| D[Project-Relative Config (git root)]
    B -->|Fallback| C
    C -->|Fallback| D
    style A fill:#f9f,stroke:#333,stroke-width:2px
    style B fill:#bbf,stroke:#333,stroke-width:2px
    style C fill:#cfc,stroke:#333,stroke-width:2px
    style D fill:#ffc,stroke:#333,stroke-width:2px
```

### 4.3 Security & Sandflow Model
```mermaid
flowchart LR
    subgraph User_Land
        U[User Prompt] -->|TUI/CLI| TuiAi[ tuiai Binary ]
    end
    subgraph Sandbox
        TuiAi -->|run_command| Allowlist[PATH-Resolved Allowlist]
        TuiAi -->|write_file| CwdSandbox[CWD Sandbox + Symlink Protection]
        TuiAi -->|fetch_url| SSRF_Guard[SSRF Guard (Every Hop)]
    end
    Allowlist -->|Bare commands only| Shell[OS Shell]
    CwdSandbox -->|Inside cwd| FS[File System]
    SSRF_Guard -->|Validate Hostname| Network[Outbound Network]
    style Allowlist fill:#ffcccc,stroke:#333,stroke-width:2px
    style CwdSandbox fill:#ffcccc,stroke:#333,stroke-width:2px
    style SSRF_Guard fill:#ffcccc,stroke:#333,stroke-width:2px
```

## 5. Conclusion

This plan outlines the evolution of TuiAi from a powerful individual tool to a production-ready platform capable of boosting productivity and supporting business expansion. By addressing the ten key areas — from Skill Marketplaces and MCP auditing to security hardening and team-mode foundations — TuiAi will solidify its position as the premier "AI Terminal OS."

The unique strengths of TuiAi — **Rust performance**, **TUI elegance**, **backend agnosticism**, and **sandboxed agentic tools** — are not just technical trivia; they are the features that, when properly polished and documented, create a moat around competitors who offer only chat interfaces or basic CLI wrappers.

**Next Steps:**
1.  Prioritize Items 1 (Skill Marketplace) and 10 (Security Review) for immediate work.
2.  Use this document as the specification for the development sprint.
3.  Update the `SOAK.md` long-run checklist with items from this plan.
4.  Draft the corporate deployment guide and threat model in parallel with code changes.

---
*This document is a living artifact. As TuiAi evolves, this plan will be updated to reflect new capabilities and shifting priorities.*