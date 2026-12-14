# Set up Peekumi

![Peekumi setup paths](diagrams/setup-paths.svg)

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/tee-jagz/peekumi/main/install.sh | sh
```

Verifies the archive **SHA-256**, installs to `~/.local/lib/peekumi`, symlinks `~/.local/bin/peekumi`, and wires global agent skills + Antigravity MCP automatically (set `PEEKUMI_SKIP_AGENT_SETUP=1` to skip `$HOME` wiring). Bundles include Node, TypeScript, and parser helpers.

- **Required:** `git`
- **Optional:** Python 3.9+ (enables Python AST parsing; otherwise Python files remain file-level entries)

## Agent and editor integrations (primary)

`install.sh`, `peekumi upgrade`, and `peekumi setup-agent` wire global agent discovery automatically; run `peekumi init` once per repository to generate a batteries-included `.peekumi.json`.

| Host | Wired automatically | Per-repo step |
| --- | --- | --- |
| **Antigravity** | `~/.agents/skills/peekumi/` + `"peekumi"` in `~/.gemini/config/mcp_config.json` (if `~/.gemini/config` exists) | Ask your agent to set up Peekumi, or `peekumi init` |
| **Claude Code** | `~/.claude/skills/peekumi/` | `peekumi init --hook` (adds Stop hook in `.claude/settings.json`) |
| **Codex** | `~/.agents/skills/peekumi/` | `peekumi init` (uses `peekumi hook` / `peekumi mcp`) |
| **Cursor** | `~/.agents/skills/peekumi/` | `peekumi init --cursor` (adds `.cursor/rules/peekumi.mdc`) |
| **Optional companion PWA** | Give your agent `skills/peekumi-setup/SKILL.md` | “Set up Peekumi's companion PWA for these local repos on my phone.” |

### Platforms

| System | Archive | Notes |
| --- | --- | --- |
| **macOS** (Apple silicon, Intel) | `darwin-arm64`, `darwin-x64` | Use `curl` to avoid browser quarantine flags |
| **Linux** (x86_64, ARM64, glibc 2.34+) | `linux-x64`, `linux-arm64` | Ubuntu 22.04+, Debian 12+, RHEL 9+, Fedora 35+ |
| **Alpine / musl** | Build from source | No prebuilt archive |

### Installer environment variables

| Variable | Effect |
| --- | --- |
| `PEEKUMI_VERSION` | Release tag (e.g. `v0.2.0`) instead of latest |
| `PEEKUMI_PREFIX` | Install directory (default `~/.local/lib/peekumi`) |
| `PEEKUMI_BIN` | Symlink directory (default `~/.local/bin`) |
| `PEEKUMI_ARCHIVE` | Install local tarball with adjacent `.sha256` (no download) |
| `GITHUB_TOKEN` | Auth token for private repo downloads |
| `PEEKUMI_SKIP_AGENT_SETUP` | Set `1` to skip `$HOME` skills and Antigravity MCP wiring |

### Manual checksum install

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

Requires Git, stable Rust, and an official nodejs.org build of Node 22.13+ (Homebrew Node depends on external shared libraries and will not bundle).

```sh
npm ci && npm run build:rust && node scripts/manage.mjs install
```

Run `node scripts/package.mjs` to build a release tarball and `.sha256`.

## Optional companion PWA (local service)

> [!NOTE]
> One server can inspect multiple local repos and reads CLI/MCP receipts directly from each repo's `.peekumi/` folder. Connected browsers get **owner** or **read-only** access across all registered repos (per-repo device permissions are not supported yet).

Run `peekumi` inside a Git repo for interactive setup, or run commands directly:

| Command | Action |
| --- | --- |
| `peekumi doctor` | Check Git, Python, service manager, and bundle |
| `peekumi repo add /abs/path` | Register repo (idempotent; needs ≥ 1 commit; hot-applied) |
| `peekumi repo remove /abs/path` | Unregister repo, keeping state (blocked by active runs; removing the first repo applies on `restart`) |
| `peekumi start` / `stop` / `restart` | Localhost background service (`launchd` on macOS, `systemd --user` on Linux) |
| `peekumi serve` | Foreground server (containers, WSL without systemd) |
| `peekumi status` / `logs` | Inspect service state and startup logs |
| `peekumi pair` | Print browser/phone pairing link |

- Only the local CLI can add or remove repos; paired browsers cannot.
- Switching repos reloads the page to isolate cached state; save unsent drafts first.

## Phone access and PWA

| Option | Command | Exposure | Use case |
| --- | --- | --- | --- |
| **Tailscale Serve** (default) | `peekumi share` | Private to your tailnet (HTTPS; never enables Funnel) | Daily phone access and permanent PWA |
| **Cloudflare Quick Tunnel** | `peekumi share --tunnel cloudflare` | **Public internet URL** (temporary; Ctrl+C closes) | One-off testing without Tailscale |

### Tailscale Serve

1. Sign in to Tailscale on host and phone.
2. Run `peekumi share` (enables HTTPS, secure cookies, and Tailscale identity login for your own devices).
3. Run `peekumi pair` (for tagged Tailscale nodes or Cloudflare) and install via **Add to Home Screen** / **Install app**.

- Tailscale failures exit non-zero and never auto-fallback to Cloudflare.
- The service worker caches only the static app shell (never source, API data, or tokens).

### Optional public Cloudflare tunnel

> [!WARNING]
> **Setup agents:** before running `peekumi share --tunnel cloudflare`, explain all three facts below and wait for **explicit owner approval** (asking for phone access or hitting a Tailscale error is **not** approval):
>
> 1. The URL is **public**—anyone on the internet can reach it.
> 2. Traffic passes through **Cloudflare**.
> 3. The pairing link grants **owner access to all registered repositories**.

- Downloads pinned `cloudflared` `2026.9.3` to `<state>/tunnel/`, verifies SHA-256 on every run, disables auto-updates, and ignores system `cloudflared` config.
- Hostname is never saved or re-enabled on `start`/`restart`.
- [Cloudflare Quick Tunnels](https://developers.cloudflare.com/tunnel/get-started/quick-tunnels/) have no SLA, cap at 200 in-flight requests, and do not support SSE.

## Device access and state

```sh
peekumi pair --read-only
peekumi devices
peekumi devices revoke <id>
```

| Role | Map, diffs, rules, receipts | Ask, tasks, PR fetches | Manage repos |
| --- | --- | --- | --- |
| **Owner** (`peekumi pair`) | Yes | Yes | Local CLI only |
| **Read-only** (`--read-only`) | Yes | No (server-enforced) | No |

- Device tokens are stored hashed and expire after **30 days**. Rotate all access by stopping the service, replacing the access-token file with a random value, and restarting.
- State dir defaults to `~/.local/share/peekumi` (`PEEKUMI_HOME` overrides), outside inspected repos. Back up while stopped; never commit or publish it.

## Pull requests (GitHub)

1. Install `gh` and run `gh auth login` on the host.
2. Tap the comparison line → **Pull request** (open PRs + up to 10 merged PRs).
3. Tap a PR to view its merge-base-to-head diff, checks, and reviews; tap **✕** to return.

- Fetches into `refs/peekumi/pr/<number>/...` without changing the checkout or local branches.
- `gh` manages credentials; local comments stay local; opening a PR does not retarget agent dispatch.

## Upgrades and recovery

- **Upgrade:** Re-run `install.sh` (or `peekumi upgrade <dir>`). Atomic swap, keeps one rollback copy (`peekumi.previous-<time>`), preserves state, blocks during active runs.
- **Schemas:** Config and SQLite schemas are versioned; older binaries refuse newer schemas. Back up `~/.local/share/peekumi` while stopped before upgrading.
- **Release CI:** PRs build, test, package, and run `install.sh` + `peekumi doctor` on all four targets (Linux built on Ubuntu 22.04). Tagged `v*` releases publish draft archives and checksums.
