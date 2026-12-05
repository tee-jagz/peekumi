<p align="center"><img src="docs/brand/peek.svg" width="120" alt="Peek, the Peekumi mascot: a round, one-eyed character looking over three layered lines"></p>

# Peekumi

**Review code changes on your phone, and verify coding-agent edits in an offline OS sandbox — with honest receipts.**

```mermaid
flowchart LR
  Repo["Git repo + uncommitted edits"] --> Map["Mobile Map & PWA\n(Phone · Tailscale HTTPS)"]
  Repo --> Harness["Standalone Agent Harness\n(CLI · MCP · Stop hook)"]
  Harness --> Sandbox["Offline OS Sandbox\nSeatbelt / bwrap"]
  Sandbox --> Receipt["Mobile-first Receipt\nCHECKS · RULES · SECRETS · CRAP · REVIEWS · BLIND SPOTS"]
```

<p align="center"><img src="docs/media/peekumi-launch.webp" width="360" alt="Peekumi in 35 seconds: an agent changes code; the phone shows the repository map, compares the agent's commits, opens one function, sends an instruction to the agent, and the agent reports back for review"></p>

| Repository map | Time travel | Tasks | Sessions |
| --- | --- | --- | --- |
| [<img src="docs/screenshots/mobile-map.png" width="200" alt="Mobile repository map with coloured changes, floating map controls and the Ask and Instruction box">](docs/screenshots/mobile-map.png) | [<img src="docs/screenshots/mobile-history.png" width="200" alt="Commit cards above the repository map in Time mode">](docs/screenshots/mobile-history.png) | [<img src="docs/screenshots/mobile-tasks.png" width="200" alt="Tasks view with a draft instruction ready to send to an agent">](docs/screenshots/mobile-tasks.png) | [<img src="docs/screenshots/mobile-session.png" width="200" alt="A session in which the agent asks to run a command">](docs/screenshots/mobile-session.png) |

## What Peekumi verifies

| Layer | How it runs | What it proves |
| --- | --- | --- |
| **Sandboxed checks** (`checks.items` + `newTests`) | Offline OS sandbox (no network, no `.git`, private `HOME`) | Tests, linters, typecheckers, fail-to-pass proofs, custom tool/script layers (`PEEKUMI_SIGNAL:`) |
| **Architecture rules** (`rules`) | Static AST (Rust, Python, JS/TS/Svelte) | Layering, acyclic core, adapter contracts, test isolation (always from committed config) |
| **Secret & bypass scan** | Built-in diff scanner (zero deps) | Blocks leaked API/cloud/private keys without echoing values; flags dynamic `import`/`eval` |
| **CRAP risk** (`coverage`) | Sandboxed LCOV + AST complexity | Flags complex, under-tested functions (`> 30`) across Python, JS/TS/Svelte, and Rust |
| **Agent reviews** (`reviews`) | Scoped independent read-only reviewer | Semantic checks (auth, migrations, race conditions), explicitly marked probabilistic |
| **Blind spots** | Always printed on every receipt | Parser gaps (`! DEGRADED`), internal unresolved links, uncovered files, edited tests/CI/config |

## Quick start

```sh
# 1. Install once (macOS & Linux; links ~/.local/bin/peekumi + agent skills + Antigravity MCP)
curl -fsSL https://raw.githubusercontent.com/tee-jagz/peekumi/main/install.sh | sh
```

| Mode | Commands |
| --- | --- |
| **Standalone agent harness** *(no PWA needed)* | `cd /path/to/repo && peekumi init --hook` → commit `.peekumi.json` → `peekumi hook` |
| **Phone map & PWA** | `peekumi repo add /path/to/repo && peekumi start && peekumi share && peekumi pair` |

> Git is the only required dependency. Prebuilt archives verify SHA-256 checksums and bundle their own Node + TypeScript parser. See [install without the script](docs/SETUP.md#install-without-the-script) or give your agent [skills/peekumi/SKILL.md](skills/peekumi/SKILL.md).

## Docs

| Guide | Covers |
| --- | --- |
| [Verification & agent harness](docs/VERIFICATION.md) | `.peekumi.json`, sandbox, receipts, CRAP, MCP tools & prompts, custom layers, `reviews` |
| [Setup & phone pairing](docs/SETUP.md) | Installer, agent auto-discovery, Tailscale/Cloudflare tunnels, devices, PRs |
| [Relationships & rules](docs/RELATIONSHIPS.md) | Static AST limits, 3 rule forms, 8 architecture principles, rule audits |
| [User guide](docs/USER-GUIDE.md) | Labelled screenshots, controls, views, icon reference |
| [Tasks & sessions](docs/WORKFLOW.md) | Isolated worktrees, Ask, draft instructions, approvals, salvage |
| [Architecture](docs/ARCHITECTURE.md) & [Development](docs/DEVELOPMENT.md) | Runtime graph, trust boundaries, API, tests, benchmarks |
| [Extending](docs/EXTENDING.md) & [Contributing](CONTRIBUTING.md) | Adding language adapters, agent providers, tunnel providers |
| [Security](SECURITY.md) & [Changelog](CHANGELOG.md) | What code goes where, threat boundaries, release history |

*Previously Repo Strata (until Oct 2026); `strata` commands and settings remain compatible ([details](docs/SETUP.md#renamed-from-strata)).*

## License

Apache License 2.0 ([LICENSE](LICENSE)) · Copyright 2026 Tolulope Jegede ([NOTICE](NOTICE)).
