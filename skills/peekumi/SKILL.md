---
name: peekumi
description: Verify code changes in an OS sandbox, audit architecture rules, set up linters/tests/CRAP coverage/offline browser E2E, plug in custom tool or semantic review layers, and bootstrap or upgrade .peekumi.json for any Git repository without running the PWA. Use whenever the user asks to set up or upgrade Peekumi, verify changes, audit architecture rules, add custom checks or review layers, or check CRAP risk.
---

# Peekumi Verification Harness

Peekumi verifies uncommitted or committed Git changes in an OS sandbox (macOS Seatbelt / Linux bubblewrap), enforces static dependency rules, scans diffs for leaked secrets, computes Python/JS/TS/Rust CRAP risk scores, runs offline localhost/browser E2E tests (`loopback: true`), and runs scoped independent agent verification with sandbox repro probes — all without requiring the Peekumi PWA server.

## 1. Batteries-included onboarding & upgrades (one pass, opt-out instead of opt-in)

When setting up Peekumi in a new repo—or upgrading an existing `.peekumi.json`—enable all applicable layers in one pass so the user does not have to remember to ask for each one:

1. Check if `peekumi` is on `PATH` (`peekumi verify --help`). If not, check `~/.local/bin/peekumi`.
2. Inspect the repo read-only first:
   - Via MCP: use prompt `setup-verification` (or call `scan_repo` + `graph_lookup` `overview`/`cycles`) and read manifests (`package.json`, `pyproject.toml`, `Cargo.toml`, `.github/workflows/*`).
   - Via CLI: run `peekumi init --dry-run`.
3. **Automatically wire every applicable offline-sandbox-safe layer:**
   - `checks.prepare`: offline cache for dependencies (`node_modules`, `cargo vendor`, Python venv) keyed by lockfiles (`cacheKey`).
   - `checks.items`: formatting, linting (`prettier`, `eslint`, `biome`, `ruff`, `clippy`, `rustfmt`), typechecking (`tsc`, `mypy`, `pyright`), unit tests, and security/static tools — each tagged with `layer` (`lint`, `typecheck`, `tests`, `e2e`, `security`, `architecture`, `custom`).
   - **CRAP risk coverage:** enable LCOV `coverage` on test checks where supported (`pytest --cov=. --cov-report=lcov:coverage/lcov.info`, Node `--experimental-test-coverage --test-reporter=lcov`, Vitest/Jest lcov, Rust llvm-cov).
   - **Fail-to-pass (`checks.newTests`):** configure `{files}` (with optional `paths`, `testSupportGlobs`, and `loopback: true` when browser/localhost E2E tests exist).
   - **Offline browser / localhost E2E (`loopback: true`):** whenever Playwright or local HTTP E2E tests exist, add a scoped `layer: "e2e"` check with `loopback: true` and `artifacts` (still denies outbound internet, `.git`, checkout, and credentials).
   - **Architecture `rules[]`:** run the 8-principle audit (`audit-architecture` prompt; trial every candidate with `propose_rule`) so `.peekumi.json` starts with high-signal anti-rot rules (layering, acyclic core, dependency inversion, open-closed adapters, encapsulation, test isolation).
   - **Scoped `reviews[]`:** include `security-auth` (`blocking`) on sensitive paths (`api/**`, `auth/**`, `routes/**`, `middleware/**`, `backend/**` if present) and `test-intent` (`advisory`) on `test/**`/`tests/**`. Offline sandbox repro probes (`probe`) are enabled by default (`"probe": "required"` requires a server-logged failing probe to `fail`; `"probe": false` opts out to read-only).
4. Run `peekumi init` (add `--hook` for Claude Code `.claude/settings.json` Stop hook, `--cursor` for `.cursor/rules/peekumi.mdc`), merge the owner-approved `.peekumi.json` (highlight enabled defaults clearly so the user can opt out of any layer), and commit `.peekumi.json` + `.gitignore` after explicit owner confirmation (Peekumi only trusts committed config). If `checks.prepare` is defined, run `peekumi verify --prepare` once after committing.

## 2. Iterative verification during development (no commit needed)

- Call MCP tool `verify_all` (runs sandboxed checks, diff secret scanning, static dependency rules, CRAP risk, and automatic independent agent reviews together), or run:
  - `peekumi hook` — full gate printing Peekumi's compact receipt (exit `0` pass, `1` fail/rule break/leaked secret/blocking review fail or pending, `2` blocked; add `--claude-stop` for Claude Code native Stop hook JSON).
  - `peekumi verify` — snapshots uncommitted edits privately and runs checks, secrets, rules, CRAP, and reviews against committed `HEAD` config.
  - `peekumi rules check` — checks static dependency rules on uncommitted edits.
  - `peekumi receipt [id]` — prints the latest persisted receipt (`--full` for failed check logs).
  - `peekumi crap` — reports before/after Python, JS/TS, and Rust CRAP risk scores from sandboxed LCOV coverage.
- **Independent agent reviews (`AGENT REVIEWS (probabilistic)`):** Peekumi automatically executes matched `reviews[]` in a fresh zero-tool reviewer process with server-locked `graph_lookup` and `run_sandbox_probe` (max 4 offline probes; server-logged proof for `"probe": "required"`). Only use `record_review` if `--no-reviews` was passed or the independent reviewer CLI could not start (never grade your own work in the same context).
- **Always quote Peekumi's verbatim receipt block** (including `CHECKS`, `RULES`, `AGENT REVIEWS` if present, `BLIND SPOTS`, and `receipt: v...`) in a fenced code block in your final response. Never paraphrase a blocked, degraded, pending-review, or failed receipt as passing.

## 3. Fixing failures (root cause first)

- When any check, rule, secret scan, parser, or review fails or degrades, **diagnose and fix the underlying root cause** — never apply a symptom patch, silence warnings, or weaken tests/`.peekumi.json` just to turn the receipt green.
- Re-run `verify_all` / `peekumi hook` after each root-cause fix until the receipt passes cleanly.
- **Disclose bigger changes clearly:** If fixing the true root cause requires a broader refactor, architectural move, or touching files beyond the user's original request, **explicitly inform the user in your final output** — explain what the root cause was, why a wider change was needed instead of a quick patch, and what extra scope changed (or ask first if it alters public APIs or crosses major boundaries).

## 4. Custom check layers & proactive guardrails

- **Plugging in a custom layer** (MCP prompt `add-check-layer`):
  - **Deterministic tool or script (`checks.items`):** Plug in CLI tools (`semgrep`, `knip`, `gitleaks`, `sqlfluff`, etc.) or scaffold a zero-dependency script (`scripts/checks/<name>.mjs` or `.py`), tag it with `layer`, print `PEEKUMI_SIGNAL: <short outcome>` on stdout, validate with `propose_check`, and verify it fails on a broken case and passes on clean code.
  - **Scoped semantic agent review (`reviews`):** For judgment static tools cannot prove (auth/tenant gaps, migrations, race conditions, test intent), scope by `paths` with `mode` (`advisory` or `blocking`), optional `probe` (`true` default, `"required"`, or `false`), and validate via `propose_review`. Never duplicate deterministic tools in `reviews[]`.
- **Be proactive during normal work (non-intrusively):** When you spot a guardrail gap — a new module folder without an architecture rule, uncovered files (`~ CRAP`), missing `loopback: true` browser E2E, or a CI check missing from `.peekumi.json` — call `propose_rule`, `propose_check`, or `propose_review` and mention it briefly at the end of your reply. Never silently edit `.peekumi.json` without explicit owner confirmation.
