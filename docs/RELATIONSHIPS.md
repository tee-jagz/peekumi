# Relationships and dependency rules

Static AST extraction of `imports`, `calls`, `implements`, and `inherits` without executing repository code. Each edge resolves to `resolved`, `ambiguous`, or `unresolved`.

## Language adapters

| Language | Extracts | Resolves | Stays unresolved |
| --- | --- | --- | --- |
| **Rust** (`syn`) | Functions, `impl` methods, traits, supertraits, `use` | Direct local, qualified, and imported unique matches | Receiver/trait-object dispatch, closures, macros, inline `mod` imports, `cfg` |
| **Python** (`ast`) | Top-level functions, methods, base classes, imports | Local functions, imported names and aliases | Dynamic receiver calls, nested functions/lambdas, structural `Protocol`s |
| **JS / TS / Svelte** (`typescript`) | Functions, arrow/fn variables, methods, `extends`/`implements`, static `import`/`require` | Relative & `$lib` imports, named/namespace imports, `this.method()` | Dynamic receivers, overloads, re-export chains, default-export aliases, nested functions, Svelte templates |

## Rule forms (`.peekumi.json`)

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

| Property | Spec |
| --- | --- |
| **Config ref** | Loaded from committed `.peekumi.json` at `start`. Uncommitted edits do not alter evaluation. |
| **Globs** | Relative paths: `*` (segment), `**` (cross-folder), `?` (1 byte). No regex, negation, `..`, or leading `/`. |
| **Limits** | Max 64 KiB file, 100 groups, 100 rules, 100 patterns/group, 256 bytes/pattern. Unknown keys or duplicate IDs fail closed. |
| **Self-edges** | A file importing itself never breaks a rule. Putting one group in `from` and `to` separates sibling files. |
| **Added breaks** | Comparisons and verification report `after` minus `before`. |

## Blind spots and warnings

| Signal | Condition | Receipt output |
| --- | --- | --- |
| **Internal unresolved** | Ambiguous repo match, relative/`crate::`/`$lib/` import, or shadowed local | `~ N internal unresolved` |
| **External / stdlib** | `std::`, `serde`, `node:fs`, `.unwrap()`, DOM methods, third-party packages | `~ N external/stdlib calls` |
| **Parser gap** (`limits.gaps`) | Language helper unavailable or parse error in rule scope | Downgrades badge to `! DEGRADED` + `! N files: <reason>` |
| **Dead glob / unresolved-only** | Group matches 0 files, or `checked == 0` with unresolved edges | `~ rule warn: <id>` |
| **Standalone zero-import file** | Matched isolation rule, parsed cleanly, 0 imports (e.g. `sw.js`) | 0 warnings |
| **Data / media files** | `.json`, `.webmanifest`, `.md`, `.yaml`, `.toml`, `.css`, images, lockfiles | Excluded from `unanalysed` counts |

## 8 architecture principles

Used by PWA **Propose rules** and MCP `audit-architecture` to derive candidate rules from intended boundaries:

| Principle | Rule pattern |
| --- | --- |
| **Layering** | `layers`: lower layers never depend on higher layers (`store` ↛ `services` ↛ `routes`) |
| **Acyclic dependencies** | Ordered `layers` or directional `from` + `to` |
| **Dependency inversion** | High-level policy calls interfaces/contracts, not concrete implementations |
| **Open-closed** | Adapters use `only` their contract |
| **Separation of concerns** | Peer feature modules use `from: features, to: [features]` |
| **Encapsulation** | Callers enter a subsystem through its public entry point |
| **Stable dependencies** | Core/shared modules use `only` stable modules |
| **Test isolation** | Production code (`backend/**`, `frontend/**`) never imports `test/**` |

## Audits and proposed fixes

1. **Scan** — Read-only graph overview, cycles, and directory READMEs.
2. **Trial** — `propose_rule` tests each candidate for live breaks, unresolved edges, and duplicates.
3. **Commit** — Owner selects rules and commits `.peekumi.json` (proposals never edit it; colliding group names receive a suffix such as `ui-2`).
4. **Fix** — Added breaks trigger PWA **Propose fixes** or agent `verify_all` fixes.
