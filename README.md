<p align="center"><img src="docs/brand/peek.svg" width="120" alt="Peek, the Peekumi mascot"></p>

# Peekumi

**Offline-sandboxed verification for AI coding agents.**

Verify uncommitted edits from **Antigravity**, **Claude Code**, **Codex**, and **Cursor** via CLI, Stop hooks, or MCP—plus an optional read-only phone & web companion for visual maps, diffs, and receipts.

<p align="center"><img src="docs/diagrams/overview.svg" width="900" alt="Peekumi overview: Coding Agents (CLI & MCP) and optional Phone & Web Companion feed into the Offline OS Sandbox to produce a Verification Receipt"></p>

## Quick start

```sh
curl -fsSL https://raw.githubusercontent.com/tee-jagz/peekumi/main/install.sh | sh
cd /path/to/repo && peekumi init --hook
git add .peekumi.json .gitignore && git commit -m "Add Peekumi verification"
peekumi hook
```

- `install.sh` verifies the SHA-256 checksum, installs a self-contained bundle (Rust binary + Node + TypeScript AST), and wires global agent skills (`~/.agents`, `~/.claude`) and Antigravity MCP automatically.
- `peekumi init` scans your manifests and generates a batteries-included `.peekumi.json` (linters, typecheckers, tests, LCOV CRAP coverage, offline Playwright E2E, and scoped semantic reviews).
- Works on uncommitted edits with zero server required. See [manual install](docs/SETUP.md#manual-checksum-install) or [skills/peekumi/SKILL.md](skills/peekumi/SKILL.md).

## Verification receipt

```text
PEEKUMI  ✓ PASS
[████████████] 7/7 · 0 breaks
9ef12db -> working-tree (1 file)
seatbelt · cfg 9ef12db · loopback

CHECKS
✓ Prettier         4.9s  clean
✓ UI lint          0.3s  0 new debt
✓ JS tests         3.5s  40 passed
✓ Rust fmt         0.6s  clean
✓ Rust clippy     35.3s  0 warnings
✓ Rust tests      43.2s  81 passed
✓ Browser E2E      2m6s  2 suites ok

RULES
✓ 24 rules · 0 added breaks

AGENT REVIEWS (probabilistic)
✓ Sandbox & auth  pass  0 issues
✓ Test intent     pass  0 issues

BLIND SPOTS
~ CRAP: 1 file uncovered

receipt: v3208ffa4107574
```

## Verification layers

| Layer | What runs |
| --- | --- |
| **Checks** (`checks.items`, `newTests`) | Offline OS sandbox (Seatbelt / bubblewrap; no internet, no `.git`): tests, linters, fail→pass on new tests, offline browser/localhost E2E (`loopback: true`), custom scripts (`PEEKUMI_SIGNAL:`) |
| **Rules** (`rules`) | Static AST dependency boundaries (Rust, Python, JS/TS/Svelte) evaluated from committed `.peekumi.json` |
| **Secrets & bypasses** | Unified diff scan for leaked keys (values redacted) and dynamic `import`/`eval` |
| **CRAP risk** (`coverage`) | Sandboxed LCOV + AST cyclomatic complexity (`> 30` flagged) across Python, JS/TS/Svelte, Rust |
| **Agent reviews** (`reviews`) | Path-scoped independent verifier with server-locked `graph_lookup` and offline sandbox repro probes (`probe: true \| "required" \| false`; probabilistic) |
| **Blind spots** | Parser gaps (`! DEGRADED`), diff-scoped unresolved edges, uncovered files, edited tests/CI/config |

## Optional companion PWA

Need a visual lens on your phone or browser? Start the read-only companion over private Tailscale (`peekumi start && peekumi share && peekumi pair`). CLI and MCP receipts from `.peekumi/` appear automatically alongside the interactive architecture map, E2E screenshots, and lightweight Ask.

| Architecture map | Unified CLI + PWA receipts | Commit time travel |
| --- | --- | --- |
| [<img src="docs/screenshots/mobile-companion-map.png" width="210" alt="Companion mobile repository map with receipt status pill">](docs/screenshots/mobile-companion-map.png) | [<img src="docs/screenshots/mobile-companion-receipts.png" width="210" alt="Companion mobile unified receipts view">](docs/screenshots/mobile-companion-receipts.png) | [<img src="docs/screenshots/mobile-history.png" width="210" alt="Commit history time-travel mode">](docs/screenshots/mobile-history.png) |

## Docs

| Guide | Covers |
| --- | --- |
| [Verification](docs/VERIFICATION.md) | `.peekumi.json`, sandbox, `loopback` E2E, receipts, CRAP, CLI, MCP, custom layers, `reviews` |
| [Setup](docs/SETUP.md) | Install, Antigravity / Claude Code / Codex / Cursor integrations, optional companion PWA |
| [Relationships & rules](docs/RELATIONSHIPS.md) | AST adapters, 3 rule forms, blind spots, 8 architecture principles |
| [Architecture](docs/ARCHITECTURE.md) · [Development](docs/DEVELOPMENT.md) | Modules, trust boundaries, HTTP API, tests, benchmarks |
| [User guide](docs/USER-GUIDE.md) · [Workflow](docs/WORKFLOW.md) | Companion map controls, Ask, isolated worktrees |
| [Extending](docs/EXTENDING.md) · [Contributing](CONTRIBUTING.md) | Language adapters, agent providers, tunnel providers |
| [Security](SECURITY.md) · [Changelog](CHANGELOG.md) | Threat boundaries, release history |

## License

Apache License 2.0 ([LICENSE](LICENSE)) · Copyright 2026 Tolulope Jegede ([NOTICE](NOTICE)).
