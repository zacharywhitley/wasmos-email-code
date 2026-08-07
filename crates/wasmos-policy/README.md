# wasmos-policy

Vela's declarative policy DSL. Parses a small, purpose-built policy
language, compiles it to `wasmos_auth::Authority` records (the
FortuneCookie grant shape per
[D-016](../../docs/decisions.md#d-016)), and ships a runtime
evaluator that implements `wasmos_auth::provider::RuntimeAuth` — so a
parsed+compiled policy IS a valid provider that plugs in wherever
`DevProvider` does.

Landed as [D-017](../../docs/decisions.md#d-017) on 2026-08-07.

## Grammar (7-line summary)

```
policy    ::= 'policy' STRING '{' rule* '}'
rule      ::= effect action_spec ('if' expr)? ('on' expr)?
effect    ::= 'allow' | 'deny'
action_spec ::= (IDENT | '*') '.' IDENT '(' IDENT ')'
expr      ::= facet_access | comparison | 'and' | 'or' | 'not' | '(' expr ')'
comparison ::= expr ('==' | '!=') expr
facet_access ::= ('principal' | 'resource' | 'action' | 'context') '.' IDENT
```

`*` in the namespace slot matches any action namespace. `on <expr>`
is an alias for `if <expr>` (they AND when both are present).
Comments are `#` to end of line. String escapes: `\n`, `\t`, `\"`,
`\\`. Numbers are decimal integers or `<int>.<int>` floats. Booleans
are the bare tokens `true` and `false`.

## Example policy

```
policy "document-editor" {
    # Editors and admins can read documents.
    allow document.read(id)
        if principal.role == "editor" or principal.role == "admin"

    # Admins can write any document; editors can only write their own.
    allow document.write(id)
        if principal.role == "admin"
        or (principal.role == "editor" and resource.owner == principal.id)

    # A locked document is write-locked for everyone — deny overrides
    # the matching allow above.
    deny document.write(id) if resource.locked == "true"
}
```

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

## Running the example server

```sh
cargo run --example authz-policy-server -p wasmos-policy
```

Listens on `127.0.0.1:8095`. Loads
`examples/policy/document-editor.policy`, wires it as the
`RuntimeAuth`, and gates two demo routes:

- `POST /demo/document/{id}/read`
- `POST /demo/document/{id}/write`

Seeded fixture users (`alice`/`sekret` — editor, `bob`/`sekret` —
admin) and fixture documents (`doc-alice` owner=alice, `doc-bob`
owner=bob, `doc-locked` locked=true) exercise the allow / owner /
deny-override paths. Uses `identity-local` for the browser
authentication flow.

## How the DSL maps to `Authority` records

Each rule compiles to one `Authority`:

| DSL fragment              | `Authority` field                        |
|---------------------------|------------------------------------------|
| `document`                | `scope`                                  |
| `read` / `write` / ...    | `operation`                              |
| `id` (resource var name)  | `resource`                               |
| _(implicit)_              | `subject = "*"`, bound at eval time      |
| _(implicit)_              | `issuer = "vela:policy-dsl"`             |
| _(implicit)_              | `revocation_id = "<policy>#rule-<idx>"`  |
| `if <expr>` / `on <expr>` | Caveat with key `vela:policy`, value =   |
|                           | prefix-form s-expression of the predicate|
| `deny` effect             | Extra caveat `vela:policy-effect = deny` |

The runtime evaluator reads the request's `principal`, `resource`,
`action`, and `context` fields, resolves each `<facet>.<field>`
reference (with fallback to the context map under `<facet>.<field>`
and to matching claim URIs on the principal), and evaluates the AST
against them. Deny-overrides-allow precedence. Fail-closed default:
requests that match no rule are denied with policy id
`<name>#no-match`.

## Editor tooling

Syntax highlighting ships alongside this crate under
[`tooling/`](../../tooling/):

- **[`tooling/tree-sitter-wasmos-policy/`](../../tooling/tree-sitter-wasmos-policy/)**
  — tree-sitter grammar for Neovim (nvim-treesitter), Emacs
  (tree-sitter-langs), Zed, Helix, and any other editor with a
  tree-sitter runtime. 30 corpus test cases covering every D-017
  Phase-1 construct; `queries/highlights.scm` maps AST nodes to
  standard highlight groups (`@keyword`, `@type`, `@function`, ...).
  Build + test: `npm install && npx tree-sitter generate && npx tree-sitter test`.
- **[`tooling/vscode-wasmos-policy/`](../../tooling/vscode-wasmos-policy/)**
  — VSCode extension + textmate bundle. Registers `.policy` files as
  the `wasmos-policy` language; ships
  `syntaxes/wasmos-policy.tmLanguage.json` covering the same
  constructs as the tree-sitter grammar with standard textmate scope
  names. Local dev: `code tooling/vscode-wasmos-policy/` then `F5`
  launches an Extension Development Host.

Both grammars target the same source language. When the DSL grows
(Phase-2 versioning / imports / wildcards / temporal — see below), both
grammars extend together.

A Language Server Protocol shim — diagnostics from the parser +
compiler, autocomplete for facet fields, hover-inspection of the
compiled `Authority` — is deferred to Phase-3.

## What's deferred to Phase-2

- Per-policy versioning: `[[policy]] version = "..."` metadata.
- `import` of shared predicate libraries.
- Richer wildcards (in resource / facet-key slots).
- Temporal caveats: `until`, `while`.

## What's deferred to Phase-3

- Language Server Protocol shim publishing parser + compiler
  diagnostics, autocomplete, go-to-def, and hover-inspection of
  compiled `Authority` records.
