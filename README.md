<p align="center"><img src="docs/brand/peek.svg" width="120" alt="Peek, the Peekumi mascot"></p>

# Peekumi

**Independent verification and mobile review for AI-written code.**

<p align="center"><img src="docs/diagrams/overview.svg" width="900" alt="Peekumi overview: Coding Agent and Phone PWA feed into Offline OS Sandbox to produce a Verification Receipt"></p>

<p align="center"><img src="docs/media/peekumi-launch.webp" width="360" alt="Peekumi mobile review loop"></p>

| Repository map | Time travel | Tasks | Sessions |
| --- | --- | --- | --- |
| [<img src="docs/screenshots/mobile-map.png" width="200" alt="Mobile repository map">](docs/screenshots/mobile-map.png) | [<img src="docs/screenshots/mobile-history.png" width="200" alt="Commit history mode">](docs/screenshots/mobile-history.png) | [<img src="docs/screenshots/mobile-tasks.png" width="200" alt="Tasks view">](docs/screenshots/mobile-tasks.png) | [<img src="docs/screenshots/mobile-session.png" width="200" alt="Agent session view">](docs/screenshots/mobile-session.png) |

## Verification layers

| Layer | What runs |
| --- | --- |
| **Checks** (`checks.items`, `newTests`) | Offline OS sandbox (no internet, no `.git`): tests, linters, fail→pass on new tests, offline browser/localhost E2E (`loopback: true`), custom scripts (`PEEKUMI_SIGNAL:`) |
| **Rules** (`rules`) | Static AST (Rust, Python, JS/TS/Svelte) from committed `.peekumi.json` |
| **Secrets & bypasses** | Unified diff scan for leaked keys (never echoed) and dynamic `import`/`eval` |
| **CRAP** (`coverage`) | Sandboxed LCOV + AST cyclomatic complexity (`> 30` flagged) across Python, JS/TS/Svelte, Rust |
| **Agent reviews** (`reviews`) | Path-scoped independent verifier with read-only `graph_lookup` and offline sandbox repro probes (`probe: true \| "required" \| false`; probabilistic) |
| **Blind spots** | Parser gaps (`! DEGRADED`), diff-scoped unresolved links, uncovered files, edited tests/CI/config |

## Quick start

```sh
curl -fsSL https://raw.githubusercontent.com/tee-jagz/peekumi/main/install.sh | sh
```

| Mode | Commands |
| --- | --- |
| **Agent harness** *(no server)* | `cd /path/to/repo && peekumi init --hook` → commit `.peekumi.json` → `peekumi hook` |
| **Phone PWA** | `peekumi repo add /path/to/repo && peekumi start && peekumi share && peekumi pair` |

Requires `git`. Bundles include Node and TypeScript; SHA-256 verified on install. See [manual install](docs/SETUP.md#manual-checksum-install) or [skills/peekumi/SKILL.md](skills/peekumi/SKILL.md).

## Docs

| Guide | Covers |
| --- | --- |
| [Verification](docs/VERIFICATION.md) | `.peekumi.json`, sandbox, receipts, CRAP, CLI, MCP, custom layers, `reviews` |
| [Setup](docs/SETUP.md) | Install, agent integrations, Tailscale/Cloudflare, devices, PRs |
| [Relationships & rules](docs/RELATIONSHIPS.md) | AST adapters, 3 rule forms, blind spots, 8 architecture principles |
| [User guide](docs/USER-GUIDE.md) | Interface screenshots, controls, icon reference |
| [Tasks & sessions](docs/WORKFLOW.md) | Isolated worktrees, Ask, approvals, salvage |
| [Architecture](docs/ARCHITECTURE.md) · [Development](docs/DEVELOPMENT.md) | Modules, trust boundaries, HTTP API, tests, benchmarks |
| [Extending](docs/EXTENDING.md) · [Contributing](CONTRIBUTING.md) | Language adapters, agent providers, tunnel providers |
| [Security](SECURITY.md) · [Changelog](CHANGELOG.md) | Threat boundaries, release history |

## License

Apache License 2.0 ([LICENSE](LICENSE)) · Copyright 2026 Tolulope Jegede ([NOTICE](NOTICE)).
