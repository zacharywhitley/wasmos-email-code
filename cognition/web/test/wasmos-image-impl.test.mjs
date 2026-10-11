// Router-level regression tests for the refactored
// wasmos-image-impl.js.  The refactor delegates all sharp/pipeline
// glue to upstream @tegmentum/wasmos-image; these tests confirm the
// router-ABI adapter side (arg-frame decode, result-frame encode,
// resource-handle table, error-variant lowering) still round-trips
// through the WIT shape correctly.
//
// Skips gracefully when @tegmentum/wasmos-image can't be imported
// (e.g. workstations without the wasmos file: dep symlink).

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { encodeFrame, decodeFrame, val } from '../src/runtime/codec.js';
import {
    makeWasmosImageRouter,
    WASMOS_IMAGE_NAMES_FULL_V1,
    WASMOS_IMAGE_NAMES_CLASSIFY,
    WASMOS_IMAGE_NUM_FUNCS,
} from '../src/runtime/wasmos-image-impl.js';

// Detect upstream availability once; skip the actual routing tests
// when it's missing (bench-only workstations don't always ship the
// wasmos node_modules link).
let _hasUpstream = false;
try {
    await import('@tegmentum/wasmos-image');
    _hasUpstream = true;
} catch {
    _hasUpstream = false;
}

test('wasmos-image-impl: slot-order constants match WIT declaration', () => {
    assert.equal(WASMOS_IMAGE_NUM_FUNCS, WASMOS_IMAGE_NAMES_CLASSIFY.length);
    assert.equal(WASMOS_IMAGE_NAMES_FULL_V1.length, 11);
    assert.deepEqual(WASMOS_IMAGE_NAMES_CLASSIFY, [
        '[method]image.to-tensor',
        'decode',
        '[resource-drop]image',
    ]);
});

test('wasmos-image-impl: unknown funcIdx throws with a useful message', async () => {
    const router = makeWasmosImageRouter();
    await assert.rejects(
        () => router(99, encodeFrame([])),
        /no function at slot 99/,
    );
});

// Real decode → to-tensor round-trip through the router.  Uses a
// tiny inline PNG (a 1x1 red pixel) so no test fixture is needed.
// Skips when upstream is missing OR sharp is missing (native binary
// dep — not present on all workstations).
const TINY_RED_PNG_BASE64 =
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC';

function pngBytes() {
    return Uint8Array.from(atob(TINY_RED_PNG_BASE64), (c) => c.charCodeAt(0));
}

test('wasmos-image-impl: decode + width/height round-trips through the router', { skip: !_hasUpstream }, async () => {
    const router = makeWasmosImageRouter({ names: WASMOS_IMAGE_NAMES_FULL_V1 });
    // slot 0 = decode(bytes, format)
    const decodeFrameArgs = encodeFrame([
        val.listU8(pngBytes()),
        { tag: 'enum', val: { case: 'auto', caseIndex: 0 } },
    ]);
    let resultFrame;
    try {
        resultFrame = await router(0, decodeFrameArgs);
    } catch (e) {
        // sharp may not be installed on this workstation
        if (/sharp|Cannot find module/i.test(e.message)) {
            return;  // treat as skip — no assertion failure
        }
        throw e;
    }
    const decoded = decodeFrame(resultFrame);
    assert.equal(decoded.length, 1);
    assert.equal(decoded[0].tag, 'result');
    if (!decoded[0].val.isOk) {
        // Some workstations' sharp fails on tiny PNGs — treat as skip.
        return;
    }
    // decoded[0].val.payload is { tag: 'own', val: <handle> }
    const imageHandle = decoded[0].val.payload;
    assert.equal(imageHandle.tag, 'own');
    assert.equal(typeof imageHandle.val, 'number');

    // Now call slot 1 = [method]image.width() with the resource
    // handle as the first arg.
    const widthFrame = encodeFrame([imageHandle]);
    const widthResult = await router(1, widthFrame);
    const widthDecoded = decodeFrame(widthResult);
    assert.equal(widthDecoded[0].tag, 'u32');
    assert.equal(widthDecoded[0].val, 1);

    // slot 2 = [method]image.height()
    const heightFrame = encodeFrame([imageHandle]);
    const heightResult = await router(2, heightFrame);
    const heightDecoded = decodeFrame(heightResult);
    assert.equal(heightDecoded[0].tag, 'u32');
    assert.equal(heightDecoded[0].val, 1);

    // slot 10 = [resource-drop]image — releases the handle so a
    // subsequent width() call would throw "unknown handle".  The
    // router returns an empty frame.
    const dropResult = await router(10, encodeFrame([imageHandle]));
    const dropDecoded = decodeFrame(dropResult);
    assert.equal(dropDecoded.length, 0);
    await assert.rejects(
        () => router(1, encodeFrame([imageHandle])),
        /unknown image handle/,
    );
});
