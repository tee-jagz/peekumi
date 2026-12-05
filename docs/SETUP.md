# Set up Peekumi

Install Peekumi once to get both the **standalone verification harness** (CLI, hooks, MCP) and the **private mobile PWA** for local Git repositories.

> [!NOTE]
> One private server can inspect multiple local checkouts. Connected browsers have either **owner** or **read-only** access across all registered repos (per-repo device permissions are not available yet), so register only repos meant for those devices.

---

## Onboarding flow

```mermaid
flowchart LR
  Inst["install.sh or upgrade"] --> Bin["~/.local/bin/peekumi"]
  Inst --> Skills["Global skills (~/.agents + ~/.claude)"]
  Inst --> MCP["Antigravity MCP (~/.gemini/config/mcp_config.json)"]

  Bin --> ModeA["Standalone harness (no PWA)"]
  ModeA --> Init["peekumi init [--hook] [--cursor]"]
  Init --> Hook["peekumi hook . / MCP verify_all"]

  Bin --> ModeB["Mobile PWA + Phone Review"]
  ModeB --> Start["peekumi (or repo add + start)"]
  Start --> Share["peekumi share (private Tailscale)"]
  Share --> Pair["peekumi pair -> Add to Home Screen"]
```

---

## Agent and editor integrations

Running `install.sh`, `peekumi upgrade`, or `peekumi setup-agent` wires your local agent tools automatically (set `PEEKUMI_SKIP_AGENT_SETUP=1` to opt out in CI or packaging).

| Host | What gets wired | Per-repo step |
| --- | --- | --- |
| **Antigravity** | Global skill (`~/.agents/skills/peekumi/`) + `"peekumi"` entry in `~/.gemini/config/mcp_config.json` (when `~/.gemini/config` exists) | Ask your agent to set up Peekumi, or run `peekumi init` |
| **Claude Code** | Global skill (`~/.claude/skills/peekumi/`) | `peekumi init --hook` (adds Stop hook in `.claude/settings.json`) |
| **Cursor** | Global skill (`~/.agents/skills/peekumi/`) | `peekumi init --cursor` (adds `.cursor/rules/peekumi.mdc`) |
| **Codex / other agents** | Global skill (`~/.agents/skills/peekumi/`) | `peekumi init` (and `peekumi mcp` if MCP is supported) |
| **Full PWA setup by agent** | Give your agent `skills/peekumi-setup/SKILL.md` | “Set up Peekumi for these local repos and make it accessible from my phone.” |

---

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/tee-jagz/peekumi/main/install.sh | sh
```

The installer verifies the release archive's **SHA-256 checksum** before installing anything, extracts to `~/.local/lib/peekumi`, and links `~/.local/bin/peekumi`. Each bundle ships its own Node runtime, TypeScript, and parser helpers—no host Node, Rust, or compiler is needed.

- **Required:** `git`
- **Optional:** Python 3.9+ (enables Python symbol parsing; without it, Python files stay visible as labelled file entries and `peekumi doctor` explains why)

### Supported platforms

| System | Archive | Notes |
| --- | --- | --- |
| **macOS** (Apple silicon & Intel) | `darwin-arm64`, `darwin-x64` | Download via `curl` to avoid browser quarantine flags on unsigned binaries |
| **Linux** (x86_64 & ARM64, glibc 2.34+) | `linux-x64`, `linux-arm64` | Ubuntu 22.04+, Debian 12+, RHEL 9+, Fedora 35+ |
| **Alpine / musl** | Build from source | Prebuilt musl archives are not published yet |

### Installer environment variables

| Variable | Effect |
| --- | --- |
| `PEEKUMI_VERSION` | Pin a release tag (e.g. `v0.2.0`) instead of latest |
| `PEEKUMI_PREFIX` | Install directory (default `~/.local/lib/peekumi`) |
| `PEEKUMI_BIN` | Symlink directory (default `~/.local/bin`) |
| `PEEKUMI_ARCHIVE` | Install from a local tarball with an adjacent `.sha256` file (no download) |
| `GITHUB_TOKEN` | Authenticate downloads from a private repo |
| `PEEKUMI_SKIP_AGENT_SETUP` | Set to `1` to skip `$HOME` skill and Antigravity MCP wiring |

### Manual checksum install (no remote script)

```sh
v=0.2.0 p=darwin-arm64   # or darwin-x64, linux-x64, linux-arm64
curl -fLO https://github.com/tee-jagz/peekumi/releases/download/v$v/peekumi-$v-$p.tar.gz
curl -fLO https://github.com/tee-jagz/peekumi/releases/download/v$v/peekumi-$v-$p.tar.gz.sha256
shasum -a 256 -c peekumi-$v-$p.tar.gz.sha256    # Linux: sha256sum -c
tar -xzf peekumi-$v-$p.tar.gz
./peekumi-$v-$p/bin/peekumi upgrade ~/.local/lib/peekumi
mkdir -p ~/.local/bin && ln -sf ~/.local/lib/peekumi/bin/peekumi ~/.local/bin/peekumi
peekumi doctor   # must print OK
```

### Build from source

Requires Git, stable Rust, and an official nodejs.org build of Node 22.13+ (Homebrew Node relies on external shared libraries and will not be bundled).

```sh
npm ci
npm run build:rust
node scripts/manage.mjs install
```

Run `node scripts/package.mjs` to produce a release tarball and `.sha256` checksum from the installed bundle.

---

## First run and local service

Run `peekumi` inside any Git repo for the interactive two-step setup (add current repo, start service, optionally enable private Tailscale Serve, print pairing link), or run each step explicitly:

| Command | What it does |
| --- | --- |
| `peekumi doctor` | Check Git, Python, service manager, and bundle health |
| `peekumi repo add /abs/path` | Register a repo (idempotent; must have at least one commit; hot-applied without restart) |
| `peekumi repo remove /abs/path` | Unregister a repo while keeping its private state (blocked if an agent run is active; removing the first repo applies on next `restart`) |
| `peekumi start` / `stop` / `restart` | Manage the localhost background service (`launchd` on macOS, `systemd --user` on Linux) |
| `peekumi serve` | Run in the foreground (use inside containers or WSL without systemd) |
| `peekumi status` / `logs` | Check running service state and diagnose startup errors |
| `peekumi pair` | Print a pairing link for a phone or browser |

- Only the local CLI (using the owner token from private state) can add or remove repos; paired browsers cannot.
- Switching repos in the UI reloads the page to isolate cached source, tasks, and conversations—save unsent drafts first.

---

## Phone access and PWA

| Option | Command | Exposure | Best for |
| --- | --- | --- | --- |
| **Tailscale Serve** (default) | `peekumi share` | Private to your tailnet (HTTPS, never enables public Funnel) | Daily phone access and permanent PWA install |
| **Cloudflare Quick Tunnel** | `peekumi share --tunnel cloudflare` | **Public internet URL** (temporary hostname, Ctrl+C closes) | One-off testing without Tailscale |

### Tailscale Serve (recommended)

1. Install and sign in to Tailscale on both host and phone.
2. Run `peekumi share` (enables HTTPS + secure cookies, saves your Tailscale login so your own Tailscale devices open Peekumi without re-pairing).
3. Run `peekumi pair` (needed for tagged Tailscale nodes or Cloudflare) and install the PWA via **Add to Home Screen** / **Install app**.

- If Tailscale fails, `peekumi share` exits non-zero with retry guidance—it **never** falls back to Cloudflare automatically.
- The service worker caches only the static app shell (never source code, API payloads, or pairing tokens). Offline viewing requires reconnecting; app updates prompt before reloading.

### Optional public Cloudflare tunnel

> [!WARNING]
> **Setup agents:** before running `peekumi share --tunnel cloudflare`, explain all three facts below and wait for **explicit owner approval** (asking for phone access or hitting a Tailscale error is **not** approval):
>
> 1. The URL is **public**—anyone on the internet can reach it.
> 2. Traffic passes through **Cloudflare**.
> 3. The pairing link grants **owner access to all registered repositories**.

- On first opt-in, Peekumi downloads pinned `cloudflared` `2026.9.3` into `<state>/tunnel/`, verifies its **SHA-256 digest** before every run, disables auto-updates, and leaves any system `cloudflared` untouched.
- Keep the terminal open while using the tunnel; Ctrl+C closes it and the hostname is never saved (nor re-enabled on future `start`/`restart`).
- [Cloudflare Quick Tunnels](https://developers.cloudflare.com/tunnel/get-started/quick-tunnels/) have no uptime SLA, cap at 200 in-flight requests, and do not support SSE. Use Tailscale for ongoing PWA use.

---

## Device access and state security

```sh
peekumi pair --read-only       # create a view-only pairing link
peekumi devices                # list active paired devices
peekumi devices revoke <id>    # revoke one device token
```

| Role | Map, diffs, rules & read receipts | Ask, task dispatch & PR fetches | Manage registered repos |
| --- | --- | --- | --- |
| **Owner** (`peekumi pair`) | Yes | Yes | Local CLI only |
| **Read-only** (`--read-only`) | Yes | No (enforced server-side) | No |

- **Token lifecycle:** Device tokens are stored hashed and expire after **30 days**. Pairing links themselves remain valid until you rotate the access token: stop the service, replace the token file with a cryptographically random value, and restart (rotating the owner token invalidates all saved sessions).
- **Private state directory:** Default `~/.local/share/peekumi` (override with `PEEKUMI_HOME`), always outside inspected repos. Back it up while stopped; **never commit or publish it** (it holds comments, runs, worktrees, and session hashes).

---

## Pull requests (GitHub)

1. Install GitHub CLI (`gh`) and run `gh auth login` on the host.
2. Tap the comparison line in the header → **Pull request** (lists open PRs, then up to 10 merged PRs).
3. Tap a PR to inspect its full merge-base-to-head diff, checks, and reviews on the map. Tap **✕** in the header to return to your branch.

- Fetches into `refs/peekumi/pr/<number>/...` without changing your checkout or local branches.
- `gh` manages GitHub credentials (Peekumi never stores them). Local comments stay local, and opening a PR never silently retargets agent dispatch.

---

## Compatibility from Repo Strata

Peekumi was named **Repo Strata** until October 2026. Existing setups continue working without manual migration:

| Legacy Strata item | Peekumi behavior |
| --- | --- |
| `strata` CLI | Symlinked alias for `peekumi` |
| `STRATA_*` env vars | Fallback whenever the matching `PEEKUMI_*` var is unset |
| `~/.local/share/strata` | Used in place, then moved to `~/.local/share/peekumi` on next cold `peekumi start` (custom `PEEKUMI_HOME`/`STRATA_HOME` paths are never moved) |
| Legacy background service | Replaced automatically on `start` or `stop` |
| `.strata.json` | Still read automatically (`.peekumi.json` takes precedence if both exist) |

---

## Upgrades, recovery, and release verification

- **Upgrade:** Re-run `install.sh` (or `peekumi upgrade <dir>` from a local bundle). Peekumi stages files atomically, keeps one rollback copy (`peekumi.previous-<time>`), preserves state, and blocks upgrades while agent runs are active.
- **Schema safety:** Config and SQLite schemas are versioned. Unversioned/older schemas migrate forward without deleting records; older binaries refuse to open or overwrite a newer schema—back up `~/.local/share/peekumi` while stopped before upgrading.
- **Release CI:** Every PR builds, tests, packages, and runs `install.sh` + `peekumi doctor` across all four targets (Linux built on Ubuntu 22.04 for broad glibc compatibility). Tagged `v*` releases publish draft archives + checksums; host service integration (`launchd`/`systemd`) and phone trials remain manual release checks.
