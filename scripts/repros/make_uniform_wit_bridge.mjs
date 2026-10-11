// §3.3 make_uniform: mapped range is null — WIT-bridge extension repro
//
// Follow-on to `scripts/repros/make_uniform_mapped_at_creation.mjs`
// which proved the raw JS + Dawn WebGPU works.  This one exercises
// cognition's `webgpu-host-impl.js` wrapper directly — same
// createBuffer({mappedAtCreation:true}) + getMappedRange sequence,
// but routed through the WebGpuHost class the runtime satisfier
// uses for `[method]buffer.get-mapped-range` bridge calls.
//
// If this ALSO succeeds, the failure must be on the guest-consumer
// side of the WIT wire (executorch-wasm's dawn-shim interpreting the
// canonical-ABI return bytes).  If it FAILS, the bug is in the JS
// wrapper before the wire even leaves it.

import { createWebGpuHostImpl } from '/Users/zacharywhitley/git/cognition/web/src/runtime/webgpu-host-impl.js';

async function main() {
    const host = await createWebGpuHostImpl();
    console.log('host:', host.constructor.name);

    // The WebGpuHost's methods take resource-shaped values but return
    // { tag: 'ok'|'err', val: ... } per canonical-ABI variant shape.
    // Walk the flow the shim would do:
    //   1. requestAdapter → adapter resource
    //   2. adapter.requestDevice → device resource
    //   3. device.createBuffer({mappedAtCreation:true, size:16, usage:Uniform|CopyDst}) → buffer resource
    //   4. buffer.getMappedRange(0, 16) → { tag: 'ok', val: MappedRange } | { tag: 'err', val: gpu-error }
    //   5. mapped-range.read(0, 16) → Uint8Array (should not throw)

    // Note: requestAdapter's WIT signature was collapsed from
    // result<adapter, ...> to option<adapter> — the JS returns the
    // adapter directly (or null), not a {tag, val} envelope.
    const adapter = await host.requestAdapter({});
    console.log('requestAdapter:', adapter?.constructor?.name ?? adapter);
    if (!adapter) {
        console.error('FAIL: requestAdapter returned null');
        process.exit(1);
    }

    const deviceResult = await host.requestDevice(adapter, {
        'required-features': [],
        'required-limits': null,
    });
    console.log('requestDevice:', {
        tag: deviceResult.tag,
        val: deviceResult.val?.constructor?.name ?? deviceResult.val,
    });
    if (deviceResult.tag !== 'ok') {
        console.error('FAIL: requestDevice returned err');
        process.exit(2);
    }
    const device = deviceResult.val;

    // WIT buffer-usage flags (bit order):
    //   bit 3 = COPY_DST, bit 6 = UNIFORM  → 0x48 = 72
    const bufResult = host.createBuffer(device, {
        size: 16n,
        usage: 72,
        mappedAtCreation: true,
    });
    console.log('createBuffer:', {
        tag: bufResult.tag,
        val: bufResult.val?.constructor?.name ?? bufResult.val,
    });
    if (bufResult.tag !== 'ok') {
        console.error('FAIL: createBuffer returned err', bufResult.val);
        process.exit(3);
    }
    const buf = bufResult.val;
    console.log('  buf.size=', buf.size, 'mapState=', buf.mapState);

    const rangeResult = host.bufferGetMappedRange(buf, 0n, 16n);
    console.log('bufferGetMappedRange:', {
        tag: rangeResult.tag,
        val: rangeResult.val?.constructor?.name ?? rangeResult.val,
    });
    if (rangeResult.tag !== 'ok') {
        console.error(`FAIL: bufferGetMappedRange returned err — bug is INSIDE the JS bridge`);
        console.error(`      err payload:`, rangeResult.val);
        process.exit(4);
    }

    console.log('SUCCESS through cognition\'s WIT-bridge JS.  The `make_uniform: mapped range is null` bug must therefore live either:');
    console.log('  (a) On the executorch-wasm dawn-shim side — misinterpreting the canonical-ABI return bytes.');
    console.log('  (b) In the runtime-guest\'s canon-lower plan for this specific `result<mapped-range, gpu-error>` return shape.');
    console.log('  (c) At buffer creation time — the composed guest may pass a `mappedAtCreation=true` flag differently across the wire than the raw call above.');
}

main().catch(e => { console.error('ERROR:', e); process.exit(99); });
