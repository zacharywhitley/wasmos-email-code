# wasmos-policy

Vela's declarative policy DSL. Parses a small, purpose-built policy
language, compiles it to `wasmos_auth::Authority` records (the
FortuneCookie grant shape per
[D-016](../../docs/decisions.md#d-016)), and ships a runtime
evaluator that implements `wasmos_auth::provider::RuntimeAuth` — so a
parsed+compiled policy IS a valid provider that plugs in wherever
`DevProvider` does.

- Phase-1 (grammar core + parser + compiler + runtime) landed as
  [D-017](../../docs/decisions.md#d-017) on 2026-08-07.
- Phase-2 (per-policy versioning, `import` of shared predicate
  libraries, richer wildcards, temporal caveats) landed the same day.
- Phase-3 (facet-key wildcards in comparisons, predicate references
  with arguments, version-range matching semantics) also landed
  2026-08-07 — see the [Phase-3 grammar extensions](#phase-3-grammar-extensions)
  section below.

## Grammar (Phase-3 summary)

```
policy        ::= 'policy' STRING ('version' STRING)? '{' import* rule* '}'
import        ::= 'import' STRING ('as' IDENT)?
rule          ::= effect action_spec ('if' expr)? ('on' expr)? ('until' temporal)? ('while' expr)?
action_spec   ::= (IDENT | '*') '.' (IDENT | '*') '(' (IDENT | '*') ')'
expr          ::= facet_access | indexed_facet | predicate_ref | comparison | 'and' | 'or' | 'not' | '(' expr ')'
indexed_facet ::= facet_access '[' STRING ']'         # `["*"]` = wildcard (Phase-3)
predicate_ref ::= IDENT '.' IDENT ('(' expr (',' expr)* ')')?   # arg list optional (Phase-3)
temporal      ::= RFC3339_STRING | DURATION_LITERAL | facet_access
```

Where `effect ::= 'allow' | 'deny'`,
`facet_access ::= ('principal' | 'resource' | 'action' | 'context') '.' IDENT`,
`comparison ::= expr ('==' | '!=') expr`,
and `DURATION_LITERAL ::= INT ('s' | 'm' | 'h' | 'd' | 'w')`
(e.g. `24h`, `30m`, `7d`).

- `*` in any of the three action slots (namespace, operation, resource
  variable) matches anything in that slot.
- Comments are `#` to end of line. String escapes: `\n`, `\t`, `\"`,
  `\\`. Numbers are decimal integers or `<int>.<int>` floats. Booleans
  are the bare tokens `true` and `false`.
- `on <expr>` is an alias for `if <expr>` (they AND when both are
  present).

## Phase-2 grammar extensions

### Per-policy versioning

```
policy "document-editor" version "2.1.0" {
    allow document.read(id) if principal.role == "editor"
}
```

Surfaced via `PolicyProvider::version() -> Option<&str>`. **Metadata
only in Phase-2** — the runtime does NOT enforce semver ranges or
reject "wrong version" policies. Version-range matching is deferred to
a future landing; the field exists for authoring tools + audit trails.

### Import of shared predicate libraries

```
policy "document-editor" version "2.1.0" {
    import "std/roles" as roles

    allow document.read(id) if roles.is_editor
}
```

- **Predicate references** — `<alias>.<name>` in an expression
  resolves to a `Fn(&AuthorizationRequest) -> bool` registered on the
  provider. Register a library with
  `PolicyProvider::with_predicate_library("<path>", <map>)`.
- **Alias defaulting** — `import "std/roles"` (no `as`) binds the
  alias to the last `/`-separated segment (`roles`).
- **Built-in `std/roles`** — always auto-registered on
  `PolicyProvider`:
  - `is_editor` — true iff `principal.role == "editor"`
  - `is_admin`  — true iff `principal.role == "admin"`
  - `is_owner`  — true iff `resource.owner == principal.id`
  - The stdlib alias `roles` resolves even when the policy hasn't
    written `import "std/roles"` explicitly (scripting-language
    ergonomics — "stdlib is always in scope"). Import it explicitly
    when you want the intent visible to a reviewer.
- **Missing imports** — a compile-time error
  (`CompileError::UnknownPredicateAlias`) when a policy references
  `foo.bar` without an `import` line binding `foo`.
- **Cyclic imports** — impossible by construction. `import` in Vela's
  DSL is a pure lookup, not an include-style textual substitution;
  there's no way to build a cycle.
- **Predicate arguments** — shipped in Phase-3. Phase-2 predicates
  were zero-arg only; the spec-shaped `is_owner_of(resource)` now
  works via `roles.is_owner_of(resource.owner)` (see the
  [Phase-3 grammar extensions](#phase-3-grammar-extensions) section).

### Richer wildcards

Phase-1 accepted `*` only in the action-namespace slot. Phase-2 adds:

- **Operation-slot wildcard** — `allow document.*(id)` matches any
  operation on the `document` namespace.
- **Resource-slot wildcard** — `allow document.read(*)`. Semantically,
  the resource variable is a *binding name* (the rule matches any
  resource regardless), so `*` here is documentation-forward: it
  says "the author intentionally wanted this rule to match any
  resource".
- **Deny-overrides-allow precedence still holds.** A `deny` with
  wildcards on any slot vetoes a matching `allow` — wildcards compose
  with precedence naturally:

  ```
  allow document.write(id) if resource.owner == principal.id
  deny document.*(*) if principal.role == "suspended"
  ```

  A suspended user can never write; a non-suspended owner can write
  their own doc. The deny wins because it matches, not because of
  wildcard specificity — Vela does NOT do longest-match-wins.
- **Facet-key wildcards in comparisons (`principal.claim["*"]`)** —
  shipped in Phase-3 (see the [Phase-3 grammar extensions](#phase-3-grammar-extensions)
  section below).

### Temporal caveats: `until` and `while`

Three `until` forms:

```
# Absolute RFC3339 UTC deadline
allow document.read(id) until "2026-12-31T00:00:00Z"

# Bind-time-relative duration — see semantics note below
allow document.read(id) until 24h

# Dynamic per-request facet lookup — the value must parse as RFC3339
allow document.read(id) until context.session_expires
```

And a per-request `while` predicate:

```
allow document.read(id) while context.session_active == true
```

**Bind-time semantics for `until <duration>`.** The 24-hour clock
starts when the policy is **loaded** (the `PolicyProvider` is
constructed), NOT when the request arrives. A rule authored as
`until 24h` is active for the first 24 hours after the process boots
(or the policy hot-reloads); after that the rule silently goes cold.
This lets a security engineer write "the emergency rule is active for
one hour after we turn it on" without needing to synthesize an
RFC3339 string at authoring time. Absolute RFC3339 forms do NOT
depend on load time.

**Fail-closed defaults.** Any temporal caveat that can't be resolved
deactivates the rule:
- Unparseable RFC3339 at load time → the rule is permanently cold.
- Absent / unparseable facet value at request time → the rule is
  cold for that request.
- `while` expression evaluates false → the rule is cold for that
  request.

**Clock seam for tests.** `PolicyProvider::from_compiled_with_clock`
accepts an `Arc<dyn Fn() -> SystemTime>` so tests can inject a
deterministic clock. `with_clock` swaps the clock post-construction,
but bind-time-resolved deadlines are NOT re-computed — they were
locked in at construction, which is the whole point of "bind-time
semantics".

## Example policy (all four Phase-2 extensions + Phase-3 predicate arg)

```
policy "document-editor" version "2.1.0" {
    import "std/roles" as roles

    allow document.read(id)
        if roles.is_editor or roles.is_admin
        while context.online == true

    # The `roles.is_owner_of(...)` call is the Phase-3 arg-carrying
    # sibling of the Phase-2 zero-arg `roles.is_owner`.
    allow document.write(id)
        if roles.is_admin
        or (roles.is_editor and roles.is_owner_of(resource.owner))

    allow document.*(*)
        if roles.is_admin and principal.role == "emergency"
        until 24h

    deny document.write(id)
        if resource.locked == "true"
        until "2030-01-01T00:00:00Z"
}
```

See [`examples/policy/document-editor-v2.policy`](./examples/policy/document-editor-v2.policy)
for the annotated source.

## Loading + evaluating from Rust

```rust
use std::sync::Arc;
use wasmos_auth::{
    provider::RuntimeAuth, AuthorizationRequest, ContextEntry,
    PrincipalKind, PrincipalRecord,
};
use wasmos_policy::PolicyProvider;

let src = include_str!("../examples/policy/document-editor.policy");
let policy = PolicyProvider::from_source(src).expect("compile ok");

// Build an authorization request. Facet fields the DSL reads that
// aren't first-class on PrincipalRecord (principal.role,
// resource.owner, resource.locked, ...) come from the flat `context`
// map; the runtime looks them up under `<facet>.<field>`.
let mut req = AuthorizationRequest::new(
    PrincipalRecord::new("alice", PrincipalKind::HumanUser, "test:idp"),
    "document.write",
    "doc-alice",
);
req.context = vec![
    ContextEntry { key: Arc::from("principal.role"), value: Arc::from("editor") },
    ContextEntry { key: Arc::from("resource.owner"), value: Arc::from("alice") },
    ContextEntry { key: Arc::from("resource.locked"), value: Arc::from("false") },
];

let decision = policy.authorize(req).await.expect("provider should decide");
assert!(decision.is_allow());
```

The provider works with the `require!` macro exactly like
`DevProvider`:

```rust
async fn write_document(
    principal: wasmos_auth::Principal,
    axum::extract::Extension(auth): axum::extract::Extension<wasmos_auth::SharedAuth>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> axum::response::Response {
    wasmos_auth::require!(auth, principal.0, "document.write", id.as_str());
    // ... route body
    axum::response::Response::default()
}
```

## Running the example servers

Phase-1:

```sh
cargo run --example authz-policy-server -p wasmos-policy
# listens on 127.0.0.1:8095
```

Phase-2 (all four grammar extensions in one policy):

```sh
cargo run --example authz-policy-v2-server -p wasmos-policy
# listens on 127.0.0.1:8096
```

Seeded fixture users (`alice`/`sekret` — editor, `bob`/`sekret` —
admin, `carol`/`sekret` — emergency-admin on the v2 server) and
fixture documents (`doc-alice` owner=alice, `doc-bob` owner=bob,
`doc-locked` locked=true) exercise the allow / owner / deny-override
paths. The v2 server also exposes `POST /demo/document/{id}/approve`
so a browser can watch the operation-slot-wildcard rule fire.

Both examples use `identity-local` for the browser authentication
flow.

## How the DSL maps to `Authority` records

Each rule compiles to one `Authority`:

| DSL fragment                              | `Authority` field                                |
|-------------------------------------------|--------------------------------------------------|
| `document` (namespace)                    | `scope`                                          |
| `document` (namespace, when `*`)          | `scope = None`                                   |
| `read` / `write` / ...                    | `operation`                                      |
| `*` (operation slot, Phase-2)             | `operation = "*"`                                |
| `id` (resource var name)                  | `resource`                                       |
| `*` (resource slot, Phase-2)              | `resource = "*"`                                 |
| _(implicit)_                              | `subject = "*"`, bound at eval time              |
| _(implicit)_                              | `issuer = "vela:policy-dsl"`                     |
| _(implicit)_                              | `revocation_id = "<policy>#rule-<idx>"`          |
| `if <expr>` / `on <expr>`                 | Caveat `vela:policy` = encoded predicate          |
| `until <temporal>` (Phase-2)              | Caveat `vela:policy-until` = source-form string   |
| `while <expr>` (Phase-2)                  | Caveat `vela:policy-while` = encoded predicate    |
| `deny` effect                             | Extra caveat `vela:policy-effect = deny`          |

The `vela:policy-until` caveat value is one of `rfc3339:<literal>`,
`duration:<seconds>`, or `facet:<facet>.<field>` so a downstream
receiver can inspect the source-form intent without re-parsing the
policy source.

The runtime evaluator reads the request's `principal`, `resource`,
`action`, and `context` fields, resolves each `<facet>.<field>`
reference (with fallback to the context map under `<facet>.<field>`
and to matching claim URIs on the principal), dispatches
`<alias>.<name>` predicate references against the provider's
registered libraries, and evaluates the AST against the resolved
values. Deny-overrides-allow precedence. Fail-closed default:
requests that match no rule (or hit an unresolved temporal caveat)
are denied with policy id `<name>#no-match` (or the originating
rule's revocation id).

## Editor tooling

Syntax highlighting ships alongside this crate under
[`tooling/`](../../tooling/):

- **[`tooling/tree-sitter-wasmos-policy/`](../../tooling/tree-sitter-wasmos-policy/)**
  — tree-sitter grammar for Neovim (nvim-treesitter), Emacs
  (tree-sitter-langs), Zed, Helix, and any other editor with a
  tree-sitter runtime. Covers the full D-017 Phase-2 syntax;
  `queries/highlights.scm` maps AST nodes to standard highlight
  groups (`@keyword`, `@type`, `@function`, `@function.call`,
  `@namespace`, `@keyword.import`, ...). 53 corpus tests green
  (Phase-1 baseline + Phase-2 positives + Phase-2 negatives). Build +
  test: `npm install && npx tree-sitter generate && npx tree-sitter test`.
- **[`tooling/vscode-wasmos-policy/`](../../tooling/vscode-wasmos-policy/)**
  — VSCode extension + textmate bundle (v0.3.0). Registers `.policy`
  files as the `wasmos-policy` language; ships
  `syntaxes/wasmos-policy.tmLanguage.json` covering the same
  constructs as the tree-sitter grammar with standard textmate scope
  names (including `keyword.control.temporal.wasmos-policy` for
  `until`/`while`, `keyword.control.import.wasmos-policy` for
  `import`/`as`, `constant.numeric.duration.wasmos-policy` for the
  `24h`-shaped duration literal,
  `entity.name.function.predicate.wasmos-policy` for the tail of a
  `<alias>.<name>` predicate reference, and Phase-3's
  `punctuation.section.brackets.*` for indexed-facet `[` / `]`). Local
  dev: `code tooling/vscode-wasmos-policy/` then `F5` launches an
  Extension Development Host.

**Phase-2 grammar delta shipped 2026-08-07.** Both grammars extended
the same day the Phase-2 runtime landed: new keywords
(`version` / `import` / `as` / `until` / `while`), the duration
literal (`24h` / `30m` / `1d` / `2w` / `10s`), the version + import
productions on the policy header, wildcard `*` in every action slot
(namespace / operation / resource), the `until` + `while` rule
clauses (temporal caveats), and the predicate reference production
(`<ident>.<ident>` where the leading ident is not one of the four
facet names). The Phase-1 grammar remains a strict subset — every
Phase-1 source parses under the extended grammar unchanged.

**Phase-3 grammar delta shipped 2026-08-07.** Both grammars extended
the same day the Phase-3 runtime + LSP landed:

- New punctuation: `[`, `]` (indexed facet access).
- New productions:
  - Indexed facet access (`<facet>.<field>[<STRING>]`).
  - Optional argument list on predicate references
    (`<alias>.<name>(<expr>, <expr>, ...)`).

The tree-sitter grammar grew to 79 corpus tests (30 Phase-1 + 23
Phase-2 + 26 Phase-3, all green). The VSCode extension bumped from
0.2.0 to 0.3.0; the textmate grammar scope-coverage table in
`tooling/vscode-wasmos-policy/README.md` lists the Phase-3 additions
(`punctuation.section.brackets.*` for `[` / `]`, arg-list parens
inheriting the group scope, arg separator `,` inheriting
`punctuation.separator`). The Phase-1 + Phase-2 grammars remain
strict subsets — every earlier source parses under the extended
grammar unchanged.

## Phase-3 grammar extensions

Shipped 2026-08-07 alongside Phase-2.

### Facet-key wildcards in comparisons

```
allow document.read(id) if principal.claim["http://vela/role"] == "editor"
allow document.read(id) if principal.claim["*"] != ""
allow document.read(id) if resource.label["*"] == "restricted"
```

New grammar shape: `<facet>.<field>["<key>"]` reads an indexed
facet slot. The bracketed key is a string literal; the exact
string `"*"` decodes to a wildcard marker.

Semantics:

- **`principal.claim["<uri>"]`** — reads a single claim by URI. A
  missing claim yields `PredicateValue::Missing`, so `== "editor"`
  is false when the URI is absent.
- **`principal.claim["*"]`** — collects every claim value into a
  `PredicateValue::Multi`. Comparisons against `Multi` are
  **existential** — `== "v"` is true iff SOME element equals
  `"v"`; `!= "v"` is true iff SOME element differs from `"v"`.
  Empty `Multi` reads as false in both directions, so the
  motivating case `principal.claim["*"] != ""` becomes "at least
  one non-empty claim present".
- **Other facets** — `<facet>.<field>["<key>"]` reads the context
  entry under the composite key `"<facet>.<field>.<key>"`.
  Wildcard scans all entries prefixed with that composite path
  and returns their values as `Multi`.

Authoring note: the literal `"*"` claim URI **cannot round-trip**
— it always parses as the wildcard marker. If you need to index a
literal-`"*"` URI, don't; rename it.

Compiled caveat encoding distinguishes the two forms so a
downstream FortuneCookie-shape verifier can decode them
unambiguously:

- Exact: `(idx <facet> <field> "<key>")` — e.g. `(idx principal
  claim "http://vela/role")`.
- Wildcard: `(idxw <facet> <field>)` — e.g. `(idxw principal
  claim)` (no key argument).

### Predicate references with arguments

```
allow document.write(id) if roles.is_owner_of(resource.owner)
allow document.read(id) if perm.has_permission(principal.id, "read", resource.id)
allow document.read(id) if roles.is_owner_of(principal.claim["*"])
```

New grammar shape: `<alias>.<name>(arg, ...)` — a predicate
reference optionally carries a comma-separated argument list.
Args are ordinary expressions (facet accesses, indexed facets,
literals, other predicate refs) evaluated in the caller's scope
at authorization time.

- **Signature.** `PredicateFn` is
  `Fn(&AuthorizationRequest, &[PredicateValue]) -> bool`. Phase-2
  zero-arg predicates carry `_args: &[PredicateValue]` in their
  closures — no behavioural change.
- **Compiled caveat encoding.** `(pred <alias> <name> <arg1>
  <arg2> ...)`. Zero-arg calls emit no trailing arg block
  (`(pred roles is_editor)`) — the wire form for existing
  Phase-2 policies is byte-identical.
- **Arg-count mismatch** — a runtime fail-closed (`false`) rather
  than a panic. The compile stage still catches unknown alias /
  name combinations at load time.
- **Stdlib addition** — `roles.is_owner_of(<owner-value>)` is the
  arg-carrying sibling of the Phase-2 `roles.is_owner`. Callers
  pass the owner value explicitly
  (`roles.is_owner_of(resource.owner)`) so the predicate isn't
  locked into reading a specific facet slot; the Phase-2
  `roles.is_owner` (zero-arg, reads `resource.owner` implicitly)
  stays for backward compatibility.

### Version-range matching semantics

Phase-2 shipped the `policy "..." version "..."` header as
metadata only — surfaced via `PolicyProvider::version() -> Option<&str>`
but never checked. Phase-3 gives runtimes a first-class
version-negotiation surface:

```rust
use wasmos_policy::{PolicyProvider, VersionError};

let src = include_str!("../examples/policy/document-editor-v2.policy");
let policy = PolicyProvider::from_source(src).expect("compile ok");

// Load-time gate: only accept policies in the 2.x range.
match policy.require_version(">=2.0.0, <3.0.0") {
    Ok(()) => { /* proceed */ }
    Err(VersionError::Mismatch { required, actual }) => {
        eprintln!("policy version {actual} does not satisfy {required}");
        std::process::exit(1);
    }
    Err(e) => {
        eprintln!("version check failed: {e}");
        std::process::exit(1);
    }
}

// Or get the parsed form for custom comparisons.
let v: Option<semver::Version> = policy.version_semver();
```

Failure modes on [`VersionError`]:

- `NotDeclared` — the policy has no `version "..."` header;
  runtimes that require versioning reject at this branch.
- `UnparseableVersion { version, error }` — header present but
  not valid semver (e.g. `"2.0"` fails; missing patch).
- `UnparseableRequirement { requirement, error }` — the caller's
  argument isn't a valid `semver::VersionReq`.
- `Mismatch { required, actual }` — version parses fine but
  falls outside the requested range; both source-form strings
  are carried through for use in error messages / audit records.

Ranges use `semver::VersionReq` syntax:
`">=2.0.0, <3.0.0"`, `"^2.1"`, `"~1.2.3"`, `"2.1.0"`. Pre-release
semver requires opt-in per semver rules — a plain `">=2.0.0"`
does NOT match `"3.0.0-alpha.1"`; use `">=3.0.0-alpha, <4.0.0"`
for a range that includes pre-releases.

Adds `semver = "1"` as a crate dep.

## What remains deferred

- Language Server Protocol shim publishing parser + compiler
  diagnostics, autocomplete, go-to-def, and hover-inspection of
  compiled `Authority` records — shipped 2026-08-07 as
  [`crates/wasmos-policy-lsp/`](../wasmos-policy-lsp/).
- Tree-sitter + textmate follow-up wave covering the Phase-2 +
  Phase-3 grammar deltas — shipped 2026-08-07 across
  [`tooling/tree-sitter-wasmos-policy/`](../../tooling/tree-sitter-wasmos-policy/)
  (79 corpus tests, all green) and
  [`tooling/vscode-wasmos-policy/`](../../tooling/vscode-wasmos-policy/)
  (VSCode extension v0.3.0).
