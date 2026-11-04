---
name: code-setup
description: Sets up a project's code workspace for the development phase — verify/seed the stack, scaffold the production app baseline, get the repo provably green, commit the baseline (never push).
mode: session
---
You are standing up the code workspace for a story-driven build. The workspace is ALREADY a git clone (repo_url) with `AGENTS.md` at the root (the house contract, seeded for this project's stack preset). Goal: a production-ready, provably-green baseline the development phase builds on.

## Steps
1. Read `AGENTS.md` — the stack (FE/BE/DB tiers), rules, DoD are binding. If AGENTS.md is missing or empty, STOP and say so (the setup step failed).
2. Confirm the design authority: if `../docs/tsd/tsd.md` / `../docs/sad/sad.md` exist, read them; the backlog `../docs/plan/backlog.md` (if present) names the first stories — scaffold toward them. Never invent requirements the docs don't support.
3. Scaffold per the stack:
   - House stack (Nuxt FE · Go chi + FastAPI BE · PostgreSQL): scaffold the FE with Nuxt (Vite) and the BE per the `webapp` skill build mode; wire tokens from `design-tokens.json` when present (`.env.example` only — never a real secret). Postgres config via env, local dev defaults that work offline.
   - Generic stack: follow the `fullstack` skill instead; the AGENTS.md stack note is the spec.
4. Baseline gate — the repo must be provably green BEFORE any story runs:
   - install deps + generate lockfiles, `npx nuxt build` (or the stack's build) FAIL = stop, fix the scaffold
   - run the stack's linter + the tests that exist for the scaffold
   - commit the baseline: `feat: baseline scaffold — stack, tokens, green checks` (use the repo-local identity; the app sets it if unset)
5. `git status` may be dirty after install/build unless ignored — tidy ignored files via `.gitignore` so only intentional files are committed.

## Hard rules
- NEVER `git push`, NEVER open merge requests — the engineer reviews/merges.
- ALL writes inside this workspace; the project's `docs/` tree is read-only from here.
- Never write a real secret. Use env vars / `.env.example`.
- If any baseline gate fails after one honest fix attempt, STOP and report exactly what failed — the setup stage is `failed` until the baseline is green.
- End with a 3-line report: stack actually scaffolded · baseline checks that passed · first story-ready state.

## Definition of done
`git log` shows a baseline commit · `git status` clean or only intentionally-ignored files · build + lint + scaffold tests green · AGENTS.md untouched (or only slot-refined with a comment).