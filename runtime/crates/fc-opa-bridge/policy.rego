# FC-0028 default policy — deny-by-default with a metadata-driven
# override so the compiled bridge component can prove admission
# behaviour without needing a specific FC state shape.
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

# Emit an audit line whenever admission runs — surfaces which
# policy branch fired for operators watching the FC verifier's
# ctx.log output. Advisory only per FC-0028 §Security; MUST NOT
# influence the decision.
deny_reason := "default deny: no allow rule matched" if {
    not allow
}
