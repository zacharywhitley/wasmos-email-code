# FC-0029 §54 demo policy — "forge upstream merge requires human
# confirmation".
#
# Companion to the `fc-forge-github-demo` Rust binary. That binary
# drives the FC-0029 architecture directly through
# fc-authz-manager; this policy expresses the same rule in Rego so
# a wasm-component variant of the demo (built via
# fc-opa-bridge-compile with this policy substituted for the
# scaffold's default policy.rego) exports the identical decision
# through the fortunecookie:core/verify surface.
#
# Rule:
#
#   * Merges of PRs against the tegmentum-owned space
#     (`input.attributes["forge.repo.owner"] == "tegmentum"`) allow
#     immediately.
#   * Merges of PRs against ANY OTHER upstream repo emit a wait for
#     a `human.confirmed` requirement — the FC-0029 §54 pattern
#     driving deferred authorization through the human resolver.
#   * Everything else denies by default.
#
# ── How to build a bridge component with this policy ─────────────
#
# 1. Copy this file over `fc-opa-bridge/policy.rego`.
# 2. Run `cargo component build --release` inside `fc-opa-bridge/`.
# 3. The produced `target/wasm32-unknown-unknown/release/
#    fc_opa_bridge.wasm` is a `fortunecookie:core/verify` component
#    that emits the wait / allow / deny decisions this policy
#    defines. Its content-addressed digest changes with the
#    policy, so any manifest referencing the previous digest
#    fails FC-0002 integrity — exactly the property FC-0028
#    §Toolchain requires.
#
# fc-opa-bridge-compile automates the copy + build + restore with
# a PolicyGuard so an operator's checkout is never left carrying
# a stranger's Rego.

package fc

# Fail-closed default. A bridge whose policy hits no `allow` rule
# and emits no `wait` requirement returns `Decision::Deny`.
default allow := false
default wait := []

# The trusted owner short-circuit — merges into the tegmentum-
# owned space proceed without any human check.
allow if {
    input.attributes["forge.action"] == "merge"
    input.attributes["forge.repo.owner"] == "tegmentum"
}

# All other merge attempts request a human confirmation via the
# FC-0029 §54 wait projection. The bridge emits
# `Decision::Challenge(ChallengeRequest)` with one Attribute param
# per (attribute, resolver_kind) tuple; downstream the
# `AuthorizationRequestManager` maps the challenge into a
# `Requirement` addressed to the resolver named here.
wait := [{
    "attribute": "human.confirmed",
    "resolver_kind": "human",
}] if {
    input.attributes["forge.action"] == "merge"
    input.attributes["forge.repo.owner"] != "tegmentum"
}

# Custom deny message that names the missing witness — makes the
# operator experience specific instead of the generic default.
deny_reason := "merges require an owner=tegmentum or a human review" if {
    not allow
    count(wait) == 0
}
