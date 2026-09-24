# FC-0028 default policy — deny-by-default with metadata-driven and
# widening-verification overrides so the compiled bridge component
# can prove admission behaviour without needing a specific FC state
# shape.
#
# Deployment workflow: replace this file with your policy, run
# `cargo component build --release`, and the produced bridge.wasm
# carries the new policy embedded. Its content-addressed digest
# changes → FC-0002 integrity checks catch any manifest still
# referencing the old digest.

package fc

# Default answer is deny — safe fail-closed for a bridge that
# hasn't been asked anything specific.
default allow := false

# Allow when ctx carries an attribute keyed `fc.opa.test-allow`
# with a truthy value. Only used by the reference tests + the
# scaffold-verification demo; production policies should replace
# this with rules over `input.grants`, `input.chain`,
# `input.signatures`, etc. per FC-0028 §Input projection.
allow if {
    input.attributes["fc.opa.test-allow"] == "true"
}

# Allow when at least one effective grant surfaces through the
# widened `fortunecookie:authorization/grants` projection. Purely a
# widening witness — this rule exists so downstream tests can
# confirm the input schema is now populated with real grant records
# rather than the placeholder empty array the MVP scaffold emitted.
# Production policies should predicate on interface identity /
# operations / constraints rather than mere set non-emptiness.
allow if {
    count(input.grants) > 0
}

# Allow when at least one signature entry surfaces through the
# widened `fortunecookie:evidence/signatures` projection. Same
# rationale as the grants rule above — a witness that the projection
# populates `signatures[]` from the artifact's real signature table.
allow if {
    count(input.signatures) > 0
}

# Allow when at least one ancestor surfaces through the widened
# `ctx.delegation-chain()` projection. Same rationale — a witness
# that the bridge threads the delegation chain through to
# `input.chain[]` for delegate cookies. Production policies should
# predicate on specific ancestor ids rather than mere set
# non-emptiness.
allow if {
    count(input.chain) > 0
}

# Emit an audit line whenever admission runs — surfaces which
# policy branch fired for operators watching the FC verifier's
# ctx.log output. Advisory only per FC-0028 §Security; MUST NOT
# influence the decision.
deny_reason := "default deny: no allow rule matched" if {
    not allow
}

# FC-0029 §54 — deferred authorization. When present and non-empty,
# `data.fc.wait` short-circuits the allow/deny path in the bridge:
# the verifier emits `Decision::Challenge(ChallengeRequest)` with
# each entry encoded as a challenge param (`key = attribute`,
# `value = resolver_kind`). The FC-0029 authorization-request
# manager consumes the challenge and provisions the corresponding
# resolvers.
#
# The default is an empty array — swap the rule for your own policy
# when adding deferred authorization. Example:
#
#     wait contains {"attribute": "human.confirmed",
#                    "resolver_kind": "human"} if {
#         input.attributes["github.upstream"] == "true"
#     }
#
# would emit a wait for a human confirmation whenever the ctx
# attribute bag flags an upstream operation.
default wait := []

# Test-only wait witness: when the ctx attribute bag carries
# `fc.opa.request-human-wait == "true"`, emit a single-requirement
# wait for a human confirmation. Exercised by the
# fc-opa-bridge-tests suite's FC-0029 §54 Harness test; production
# policies replace this rule with their own domain conditions.
#
# Written as a complete rule (`wait := [...]`) rather than the
# incremental `wait contains {...}` shape because regorus 0.11
# does not yet support the `contains`+`default X := []` pairing.
wait := [{"attribute": "human.confirmed", "resolver_kind": "human"}] if {
    input.attributes["fc.opa.request-human-wait"] == "true"
}

# Test-only abstain-trigger: exercises the FC-0028 §Security
# 'broken-policy → Decision::Abstain' safety valve. When the ctx
# flag is set, this rule's body calls a nonexistent custom
# builtin; regorus adds the policy at parse-time but errors at
# eval-time when `data.fc.allow` is queried. The bridge's
# `Err(_) => Decision::Abstain` arm catches the error.
#
# Production policies MUST NOT rely on this — a real deployment
# never wires `fc.opa.trigger-abstain` in the attribute bag.
allow if {
    input.attributes["fc.opa.trigger-abstain"] == "true"
    __fc_opa_bridge_nonexistent_builtin__("boom") == true
}
