# Relationships and dependency rules

Peekumi extracts static declaration relationships (`imports`, `calls`, `implements`, `inherits`) without running repository code. Every candidate edge resolves to **`resolved`**, **`ambiguous`**, or **`unresolved`** — never guessed.

## Language adapter capabilities

| Language | Extracts | Resolves | Explicit limits (stays unresolved) |
| --- | --- | --- | --- |
| **Rust** (`syn`) | Named functions, `impl` methods, traits, supertraits, `use` imports | Direct local, qualified, and imported unique matches | Receiver/trait-object dispatch, closures, macros, inline `mod` imports, `cfg` |
| **Python** (`ast`) | Top-level functions, class methods, base classes, imports | Local functions, imported names & aliases | Dynamic receiver calls, nested functions/lambdas, structural `Protocol`s |
| **JS / TS / Svelte** (`typescript`) | Named functions, arrow/fn variables, class methods, `extends`/`implements`, static `import`/`require` | Relative & `$lib` imports, named/namespace imports, `this.method()` | Dynamic receivers, overloads, re-export chains, default-export aliases, nested functions, Svelte templates |

## The 3 rule forms (`.peekumi.json`)

![Three dependency rule forms](diagrams/rules-engine.svg)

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
| **Trust boundary** | Always evaluated from committed `.peekumi.json` at `start`. Uncommitted edits to `.peekumi.json` never weaken checks. |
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

1. **Scan** — Read-only graph overview, cycles, and directory READMEs.
2. **Audit & live trial** — 8-principle audit (PWA **Propose rules** or MCP `audit-architecture`) tests each rule with `propose_rule` for live breaks, unresolved edges, and deduplication.
3. **Commit** — Owner picks rules and commits `.peekumi.json` (proposals never edit it directly; group name collisions get a fresh name like `ui-2`).
4. **Root-cause fix loop** — Added breaks trigger PWA **Propose fixes** or agent `verify_all` fixes targeting architectural root causes rather than wrapper workarounds or weakened rules.
