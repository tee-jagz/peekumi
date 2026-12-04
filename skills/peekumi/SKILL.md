---
name: peekumi
description: Verify code changes in an OS sandbox, check static dependency rules, compute CRAP risk scores, and bootstrap .peekumi.json for any Git repository without running the PWA. Use whenever the user asks to set up Peekumi, verify changes, check architecture rules, or propose checks or dependency rules.
---

# Peekumi Verification Harness

Peekumi verifies uncommitted or committed Git changes in an OS sandbox (macOS Seatbelt / Linux bubblewrap) and checks static dependency rules without requiring the Peekumi PWA server.

## 1. Setting up Peekumi in a new repository

1. Check if `peekumi` is on `PATH` (`peekumi verify --help`). If not, check `~/.local/bin/peekumi`.
2. Preview setup without writing files:
   - Via MCP: call `scan_repo` (read-only).
   - Via CLI: run `peekumi init --dry-run`.
3. Show the detected starter `.peekumi.json` (checks, `newTests` fail-to-pass runner, and dependency groups/rules) to the user. If the user wants Peekumi initialized, run `peekumi init` (add `--hook` for a Claude Code `Stop` hook in `.claude/settings.json`, or `--cursor` for `.cursor/rules/peekumi.mdc`).
4. Remind the user to review and **commit** `.peekumi.json` (and `.gitignore`): Peekumi only loads checks and rules from a committed base commit, never from uncommitted edits.
5. If `.peekumi.json` defines `checks.prepare`, run `peekumi verify --prepare` once after committing to seed the offline sandbox cache.

## 2. Iterative verification during development (no commit needed)

- Call MCP tool `verify_all` (runs sandboxed checks, built-in diff secret scanning, static dependency rules, and CRAP risk together), or `verify_changes` + `check_rules`, or run:
  - `peekumi hook` — runs sandboxed checks, secret scanning, static dependency rules, and CRAP risk and prints Peekumi's compact receipt (exit `0` pass, `1` fail/rule break/leaked secret, `2` blocked; add `--claude-stop` for Claude Code native Stop hook JSON).
  - `peekumi verify` — snapshots uncommitted edits privately and runs sandboxed checks, secret scanning, rules, and CRAP against committed `HEAD` config.
  - `peekumi rules check` — checks static dependency rules on uncommitted edits.
  - `peekumi receipt [id]` — prints the latest persisted receipt (or inspects a specific receipt ID, `--full` for failed check logs).
  - `peekumi crap` — reports before/after Python, JS/TS, and Rust CRAP risk scores from sandboxed LCOV coverage.
- **Always quote Peekumi's verbatim receipt block** (including `CHECKS`, `RULES`, `BLIND SPOTS`, and `receipt: v...`) in a fenced code block in your final response to the user. Never paraphrase a blocked, degraded, or failed receipt as passing.

## 3. Fixing failures (root cause first)

- When any check, rule, secret scan, or parser fails or degrades, **diagnose and fix the underlying root cause** — do not apply a superficial symptom patch, silence a warning, or weaken tests/config just to turn the receipt green.
- Re-run `verify_all` / `peekumi hook` after each root-cause fix until the receipt passes cleanly.
- **Disclose bigger changes clearly:** If fixing the true root cause requires a broader refactor, architectural move, or touching files beyond the user's original request, **explicitly inform the user in your final output** — explain what the root cause was, why a wider change was needed instead of a quick patch, and what extra scope changed (or ask first if it alters public APIs or crosses major boundaries).

## 4. Proposing new rules or checks (never weaken config)

- Never edit or weaken `.peekumi.json` just to make a check or rule pass.
- To suggest a new dependency rule, call `propose_rule` (or `peekumi rules propose --proposal '<json>'`). Peekumi trials it against the real static graph, rejects duplicates or covered rules, and saves it as a pending proposal for explicit owner confirmation.
- To suggest a new check, call `propose_check`. Peekumi validates it against the strict schema and saves it as a pending proposal without modifying `.peekumi.json`.
