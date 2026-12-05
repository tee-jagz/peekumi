# Relationships and dependency rules

Peekumi extracts static declaration relationships (`imports`, `calls`, `implements`, `inherits`) without running repository code. Every candidate edge resolves to **`resolved`**, **`ambiguous`**, or **`unresolved`** — never guessed.

## Language adapter capabilities

| Language | Extracts | Resolves | Explicit limits (stays unresolved) |
| --- | --- | --- | --- |
| **Rust** (`syn`) | Named functions, `impl` methods, traits, supertraits, `use` imports | Direct local, qualified, and imported unique matches | Receiver/trait-object dispatch, closures, macros, inline `mod` imports, `cfg` |
| **Python** (`ast`) | Top-level functions, class methods, base classes, imports | Local functions, imported names & aliases | Dynamic receiver calls, nested functions/lambdas, structural `Protocol`s |
| **JS / TS / Svelte** (`typescript`) | Named functions, arrow/fn variables, class methods, `extends`/`implements`, static `import`/`require` | Relative & `$lib` imports, named/namespace imports, `this.method()` | Dynamic receivers, overloads, re-export chains, default-export aliases, nested functions, Svelte templates |

## The 3 rule forms (`.peekumi.json`)

```mermaid
flowchart LR
  subgraph Deny["1. from + to (Deny)"]
    D1["domain/**"] -. "✗ forbidden" .-> D2["adapters/**"]
  end
  subgraph Only["2. from + only (Allowlist · fail-closed)"]
    O1["services/**"] -->|"✓ allowed"| O2["store/** · shared/**"]
    O1 -. "✗ any new folder" .-> O3["other/**"]
  end
  subgraph Layers["3. layers (Top -> Bottom)"]
    L1["routes"] -->|"✓ down"| L2["services"]
    L2 -->|"✓ down"| L3["store"]
    L3 -. "✗ upward" .-> L1
  end
```

```json
{
  "version": 1,
  "groups": {
    "routes": ["routes/**"],
    "services": ["services/**"],
    "store": ["store/**"],
    "shared": ["shared/**"],
    "adapters": ["adapters/**"]
  },
  "rules": [
    {
      "id": "services-only",
      "from": "services",
      "only": ["store", "shared"],
      "kinds": ["imports", "calls"],
      "message": "Services may depend only on store and shared."
    },
    {
      "id": "layered",
      "layers": ["routes", "services", "store"],
      "kinds": ["imports", "calls", "implements", "inherits"]
    }
  ]
}
```

### Rules at a glance

| Property | Contract |
| --- | --- |
| **Trust boundary** | Always evaluated from committed `.peekumi.json` (or `.strata.json`) at `start`. Uncommitted edits to `.peekumi.json` never weaken checks. |
| **Glob syntax** | Relative paths only: `*` (one segment), `**` (cross-folder), `?` (one byte). No regex, negation, `..`, or leading `/`. |
| **Limits** | Max 64 KiB file, 100 groups, 100 rules, 100 patterns/group, 256 bytes/pattern. Unknown keys or duplicate IDs fail closed. |
| **Self-edges** | A file using itself never breaks a rule. Putting the same group in `from` and `to` keeps sibling files apart. |
| **Added breaks** | Comparisons and verification highlight only **newly added breaks** (`after` minus `before`), so pre-existing debt doesn't drown out your diff. |

## Honest blind spots & warnings

| Signal | Meaning | Receipt behavior |
| --- | --- | --- |
| **Internal unresolved** | Ambiguous repo match, relative/`crate::`/`$lib/` import, or shadowed local conflict | Highlighted in `BLIND SPOTS` (`~ 110 internal unresolved`) |
| **External / stdlib calls** | `std::`, `serde`, `node:fs`, `.unwrap()`, DOM methods, third-party packages | Separated cleanly (`~ 12.0k external/stdlib calls`) so real gaps stand out |
| **Parser gap (`limits.gaps`)** | Language helper unavailable or parse error in a rule's scope | Downgrades receipt to **`! DEGRADED`** + `! N files: <reason>` — never false `✓ PASS` |
| **Dead glob / unresolved-only** | Group matches 0 files, or rule has `checked == 0` with unresolved edges | Named warning in `BLIND SPOTS` (`~ rule warn: <id>`) |
| **Zero-import standalone file** | Matched isolation rule whose files parsed cleanly with 0 imports (e.g. `sw.js`) | **0 warnings** — the file is obeying the rule |
| **Data / media files** | `.json`, `.webmanifest`, `.md`, `.yaml`, `.toml`, `.css`, images, lockfiles | Excluded from `unanalysed` source counts |

## The 8 architecture principles

Peekumi’s rule audits — both in the PWA (**Propose rules**) and via MCP (`audit-architecture` prompt + `propose_rule`) — derive rules from **intended design**, never by blindly copying messy existing imports:

| Principle | Rule pattern |
| --- | --- |
| **Layering** | `layers`: lower layers never use higher layers (`store` ↛ `services` ↛ `routes`) |
| **Acyclic dependencies** | Ordered `layers` or directional `from` + `to` to break/prevent circular dependencies |
| **Dependency inversion** | High-level policy calls interfaces/contracts, never concrete implementations |
| **Open-closed** | Extensions/adapters use `only` their contract so new adapters touch nothing else |
| **Separation of concerns** | Independent feature modules use `from: features, to: [features]` to stay decoupled |
| **Encapsulation** | Callers enter a subsystem through its public entry point, not internal files |
| **Stable dependencies** | Core/shared modules use `only` stable modules (never feature code) |
| **Test isolation** | Production code (`backend/**`, `frontend/**`) never imports `test/**` |

## Agent rule audits & proposed fixes

```mermaid
flowchart LR
  Scan["Read-only graph\noverview · cycles · READMEs"] --> Audit["8-principle Audit\n(PWA or MCP audit-architecture)"]
  Audit --> Trial["Live trial (propose_rule)\nbreaks · unresolved · dedupe"]
  Trial --> Owner["Owner picks rules\ncommits .peekumi.json"]
  Owner --> Breaks["Added breaks on PR / edit"]
  Breaks --> Fix["Root-cause fix loop\n(Propose fixes / verify_all)"]
```

- **No silent overwrites:** Proposals never edit `.peekumi.json`. If a proposed group name collides with an existing group having different globs, Peekumi assigns a fresh name (`ui-2`).
- **Root-cause fixes:** Both PWA **Propose fixes** and standalone agent loops target architectural root causes rather than wrapper workarounds or weakened rules.
