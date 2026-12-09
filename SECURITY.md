# Security policy

## Report a vulnerability

Do not open a public issue for a security problem. Use the private **Report a vulnerability** form on the **Security** tab of this GitHub repository. Tell us the Peekumi version, your operating system and the steps that cause the problem. We reply in the private advisory.

Security fixes go into the latest release only.

## Threat model

Peekumi runs on your computer and shows the code of the repositories that you register. This section tells you what Peekumi protects, what it does not protect, and where your code goes.

### Access

- On your tailnet, Tailscale is the sign-in. `peekumi share` saves the Tailscale login of this computer's owner. A request that Tailscale Serve brings from that login is the owner's, with no token and no pairing. Serve replaces a `Tailscale-User-Login` header that a client sends, so the header is Tailscale's word.
- Tailscale names the person, not the device. Each device that is signed in with your login can use Peekumi, servers too. Give a server a Tailscale tag: a tagged device has no user identity, so it gets no access.
- A request through the Cloudflare tunnel never gets in this way, because a public client can send its own header. Peekumi refuses the Tailscale header on each request that has Cloudflare's headers.
- A program on this computer can send the header too. It can also read the token files, so the header gives it nothing new.
- Other requests, except pairing, need a session or an access token. Peekumi has two tokens: the owner token and the read-only token. Each token is 32 random bytes. Only your user account can read the token files.
- Peekumi compares tokens in constant time. There is no limit on pairing attempts, but the tokens are long random values, so it is not practical to guess them.
- A pairing link changes a token into a session cookie. The cookie is `HttpOnly` and `SameSite=Strict`. It is also `Secure` when you use HTTPS through `peekumi share`. A session is valid for 30 days. Peekumi keeps only hashes of session IDs, and you can revoke a device at any time.
- A request that changes data must come from the same origin and must use JSON. Pages use a strict Content Security Policy, `X-Frame-Options: DENY` and `Referrer-Policy: no-referrer`.
- If a pairing link or a token leaks, rotate all access. The steps are in [Device access](docs/SETUP.md#device-access).

### What each device can do

- An owner device can read code, use Ask, write instructions, start tasks and sessions, answer command requests, approve results and manage devices.
- A read-only device can read the map and the source. It cannot use Ask, write instructions, see tasks or sessions, or read the Ask conversation.
- Each paired device can see all registered repositories. Peekumi does not have permissions for each repository. Register only the repositories that your devices can see.
- Only the owner token can add or remove a repository. The `peekumi` command on the host uses it. A device session cannot do this.

### Inspection

- Inspection is read-only. Peekumi reads committed Git objects. It does not change, switch or push the checkout, and it does not follow symlinks.
- To show uncommitted changes, Peekumi reads the files that `git status` names, but not ignored files. It keeps a copy of them as a private commit in its state folder, never in the repository. Peekumi runs no Git filter to read a file. `git status` itself can run the clean filters of your Git configuration (for example Git LFS), as it does in a terminal.
- Peekumi labels binary files, large files, submodules and common secret filenames, and it does not show their content or send it to Ask. The secret filenames are environment files (`.env`, `.env.*`, `*.env`, `.envrc`, except examples and templates), private keys and keystores (`*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.p8`, `*.jks`, `*.keystore`, `*.ppk`, `*.kdbx`, and `id_rsa`, `id_dsa`, `id_ecdsa` and `id_ed25519` with any suffix except `.pub`), and the credential files of common tools (`credentials`, `credentials.json`, `.npmrc`, `.netrc`, `.pgpass`, `.pypirc`, `.git-credentials`, `.dockercfg`, `.docker/config.json`, `.kube/config`, `.htpasswd`, `.yarnrc.yml`, `.terraformrc`, cloud service-account and `application_default_credentials.json` files, Terraform state and `*.tfvars`). This is not a secret scanner. Other files can contain sensitive code or data.

### Where your code goes

Peekumi itself sends no code to a model provider. The features below send code when you use them. Do not use them on code that must not leave your computer.

**Ask** sends one request to the provider that you chose for Ask. That is Anthropic, through the Claude Code client on your computer, or OpenRouter. OpenRouter sends the request to the provider of the model that you chose. The request holds:

- the name of the repository folder and the two commits that you compare;
- your question, and the earlier questions and answers of the same conversation (at most 12);
- for a declaration or a file: its diff, its code before and after the change, its relationships, and the code of at most four declarations that call it;
- for a folder or the whole repository: its files with their change status, its README, its declarations and its diffs;
- your instructions about the selection, or all your instructions when you ask about the whole repository;
- the dependency rules (`.peekumi.json`).

Each part has a size limit, and the answer says when Peekumi cut a part. While it answers, Ask can make at most 30 read-only lookups. It uses a key that is valid only for that answer. Each lookup sends more committed code to the provider, and the answer lists each lookup. All built-in tools of Claude Code are disabled for Ask.

**Proposed fixes** and **proposed rules** use the same agent, restrictions and lookups as Ask. The agent gets the rule breaks or the repository map, reads the code at that commit and changes nothing. A proposal becomes an instruction only when you save or send it. A rule goes into `.peekumi.json` only through a task that you start and review.

**Tasks and sessions with Claude Code or Codex** run that client in the worktree of the task. The client sends the task text to Anthropic or OpenAI: your instructions, the repository map and the rules. It also sends everything that the agent reads. The agent can read every file in the worktree. It can also read files outside the worktree that your user account can read, because the worktree is not a sandbox.

**Tasks and sessions with OpenRouter** run in Peekumi's own task agent. It sends the task text and each file that it reads in the worktree to OpenRouter. OpenRouter sends them to the provider of the model that you chose. It can change files only in the worktree of the task, and it cannot run commands. The server keeps the OpenRouter key in its private state folder and never sends it to the browser.

**Files that Peekumi holds back.** Ask, fixes and rules never get the content of the files that Peekumi labels (see **Inspection**). These are binary files, large files, submodules and common secret filenames. This is a filename filter, not a secret scanner. Other files can contain secrets, and an agent client in a task can still read a labelled file in its worktree.

- **Notifications** go from the server through the push service of the device's browser (Apple, Google, Mozilla or Microsoft). Peekumi encrypts each notification for the device, so the push service cannot read it. A notification contains the name of the task or session, a short line about what changed and a link that opens the run. A notification never contains code or a diff. The server keeps the subscriptions and its VAPID key in its private state folder. It accepts subscriptions only for the push services of these four companies.

### Agent tasks and sessions

- A task or a session runs the agent in a separate Git worktree on its own branch. The worktree is not a security sandbox: the agent runs with the permissions of your user account.
- Codex runs with its `--approve-for-me` preset, in tasks and in sessions. Claude Code runs with accepted edits and can use Bash in a task. Start tasks only with instructions that you trust.
- In a Claude Code session, the agent can run Git on its branch and a short list of test commands without a question. Each other command waits until you allow or deny it on an owner device. Peekumi alone checks each command against the list and your session rules; no rule goes to Claude Code. A rule never covers a command with several parts (`;`, `&`, `&&`, `|`, `$(…)`, a redirect). Peekumi offers no session rule for a program written with quotes, a backslash or a path, for shells, interpreters, `sudo` and other wrappers, package runners, containers and network tools, or for `git push` and `git config`. Options that start another program or reach outside the worktree (for example `go test -exec`, `npm test --script-shell`, `node --import`, `cargo --config`, `pytest -p`, `git --output` and `git diff --no-index`) always wait for you, also for listed commands. The details are in [WORKFLOW.md](docs/WORKFLOW.md#sessions).
- The listed test commands run the project's own test code, and the agent can change that code. So "ask first" stops other commands, but it does not make a session a sandbox: start sessions only for work that you trust, as for tasks.
- **Allow all commands** removes that question. The agent can then run any command with the permissions of your user account. It can read files outside the worktree, use the network and change other files on your computer. Use this mode only for work that you trust, and turn it off with **Commands: ask first**.
- Peekumi gives a session agent no project or user settings of Claude Code, so your own permission rules and hooks do not apply to it.
- Peekumi never pushes an agent branch. It merges a task or an ended session into your branch only when you tap **Merge** and confirm, and only as a fast-forward. Examine the result before you merge it.

### Sandboxed verification

- Verification runs repository checks from `.peekumi.json` at the `start` commit against a `git archive` copy of `head` with no `.git` folder.
- On macOS, checks run under Seatbelt (`/usr/bin/sandbox-exec`). On Linux, checks run under bubblewrap (`bwrap`). If the sandbox is unavailable or fails to apply, the run stops as `blocked`. Peekumi never executes checks outside the sandbox.
- The check phase blocks network access, clears environment tokens, assigns a private empty `HOME`, denies `~/.ssh`, `~/.aws`, `~/.config/gh`, Keychains, the inspected checkout, and Peekumi state, and keeps any prepare cache read-only.
- Checks with `"loopback": true` (loaded only from committed `start` or explicit owner acceptance; never enabled for agent probes) allow offline `localhost` sockets and read-only Playwright browser caches while keeping external internet, `.git`, checkout, credentials, and host Unix sockets denied. Linux bubblewrap isolates `localhost` in its own network namespace (`--unshare-net`); macOS Seatbelt shares host `localhost` (macOS has no network namespaces) and allows only scoped browser Mach/GPU IOKit classes.
- Automatic `AGENT REVIEWS` run in a fresh zero-tool reviewer process inside an isolated `0700` temp directory with per-run nonce-fenced diffs and server-locked MCP (`graph_lookup` pinned to `start..head` plus optional offline `run_sandbox_probe`, max 4 runs, no loopback). Under `"probe": "required"`, Peekumi strips LLM-claimed probe fields and trusts only its server-side `--probe-log`.
- The `--prepare` phase enables network access inside the sandbox only when the owner opts in. Automatic runs after an agent report never enable `--prepare`.
- Each check runs in its own process group with a strict timeout and capped output tail.

### Network exposure

- By default, Peekumi listens only on `127.0.0.1`.
- `peekumi share` uses Tailscale Serve. Only devices on your tailnet can connect. Peekumi never enables Tailscale Funnel.
- `peekumi share --tunnel cloudflare` makes a public URL that anyone on the internet can reach. Pairing still controls access, but more attackers can try to connect. Use it only for a short time, and close it with Ctrl+C.
- A pairing link contains a token. Keep pairing links private, and do not put them in chats, issues or logs.

### Known limits

- Browser memory and browser history are not a guarantee of secure erasure.
- The service worker keeps only the application files. It never keeps source, API responses or pairing tokens.
