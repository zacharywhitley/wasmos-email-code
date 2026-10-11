// End-to-end test for the @tegmentum/browser-file-system Node
// backend as consumed via `web/src/host/inference.js`'s migrated
// fetchBytes path.
//
// The Node backend is an in-memory tree — same contract as browser
// OPFS but no navigator dependency, so the cache path can be
// exercised under `node --test`.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
    createFileSystem,
    createNodeFileSystem,
} from '@tegmentum/browser-file-system';

test('browser-file-system: createFileSystem returns Node backend under node --test', async () => {
    const fs = await createFileSystem();
    assert.ok(fs, 'createFileSystem resolved');
    assert.equal(typeof fs.getOriginPrivateDirectory, 'function');
});

test('browser-file-system: OPFS round-trip — mkdir + create + write + read', async () => {
    const fs = createNodeFileSystem();
    const rootR = await fs.getOriginPrivateDirectory();
    assert.equal(rootR.tag, 'ok');
    const dirR = await fs.getDirectoryHandle(rootR.val, 'models', true);
    assert.equal(dirR.tag, 'ok');
    const fileR = await fs.getFileHandle(dirR.val, 'test.bin', true);
    assert.equal(fileR.tag, 'ok');
    const writerR = await fs.openWriter(fileR.val, false);
    assert.equal(writerR.tag, 'ok');
    const payload = new Uint8Array([1, 2, 3, 4, 5]);
    await fs.writeChunk(writerR.val, payload);
    const closeR = await fs.closeWriter(writerR.val);
    assert.equal(closeR.tag, 'ok');
    const readR = await fs.read(fileR.val);
    assert.equal(readR.tag, 'ok');
    assert.deepEqual(Array.from(readR.val), Array.from(payload));
});

test('browser-file-system: read-range returns the sliced window', async () => {
    const fs = createNodeFileSystem();
    const root = (await fs.getOriginPrivateDirectory()).val;
    const fh = (await fs.getFileHandle(root, 'range.bin', true)).val;
    const w = (await fs.openWriter(fh, false)).val;
    await fs.writeChunk(w, new Uint8Array([10, 20, 30, 40, 50, 60, 70, 80]));
    await fs.closeWriter(w);
    const r = await fs.readRange(fh, 2n, 3n);
    assert.equal(r.tag, 'ok');
    assert.deepEqual(Array.from(r.val), [30, 40, 50]);
});

test('browser-file-system: read-range out-of-range returns resource-exhausted', async () => {
    const fs = createNodeFileSystem();
    const root = (await fs.getOriginPrivateDirectory()).val;
    const fh = (await fs.getFileHandle(root, 'small.bin', true)).val;
    const w = (await fs.openWriter(fh, false)).val;
    await fs.writeChunk(w, new Uint8Array([1, 2]));
    await fs.closeWriter(w);
    const r = await fs.readRange(fh, 0n, 100n);
    assert.equal(r.tag, 'err');
    assert.equal(r.val.tag, 'resource-exhausted');
});

test('browser-file-system: list-entries after mkdir + create', async () => {
    const fs = createNodeFileSystem();
    const root = (await fs.getOriginPrivateDirectory()).val;
    const dir = (await fs.getDirectoryHandle(root, 'list-test', true)).val;
    await fs.getFileHandle(dir, 'a.bin', true);
    await fs.getFileHandle(dir, 'b.bin', true);
    await fs.getDirectoryHandle(dir, 'sub', true);
    const r = await fs.listEntries(dir);
    assert.equal(r.tag, 'ok');
    const names = r.val.map((e) => `${e.kind}:${e.info.name}`).sort();
    assert.deepEqual(names, ['directory:sub', 'file:a.bin', 'file:b.bin']);
});

test('browser-file-system: remove-entry on non-empty dir needs recursive', async () => {
    const fs = createNodeFileSystem();
    const root = (await fs.getOriginPrivateDirectory()).val;
    const dir = (await fs.getDirectoryHandle(root, 'rm-test', true)).val;
    await fs.getFileHandle(dir, 'inside.bin', true);
    const noRec = await fs.removeEntry(root, 'rm-test', false);
    assert.equal(noRec.tag, 'err');
    assert.equal(noRec.val.tag, 'invalid-state');
    const withRec = await fs.removeEntry(root, 'rm-test', true);
    assert.equal(withRec.tag, 'ok');
    const listing = (await fs.listEntries(root)).val;
    assert.equal(listing.find((e) => e.info.name === 'rm-test'), undefined);
});

test('browser-file-system: pickers return not-allowed on Node backend', async () => {
    const fs = createNodeFileSystem();
    const r1 = await fs.showOpenFilePicker();
    assert.equal(r1.tag, 'err');
    assert.equal(r1.val.tag, 'not-allowed');
    const r2 = await fs.showSaveFilePicker();
    assert.equal(r2.tag, 'err');
    assert.equal(r2.val.tag, 'not-allowed');
    const r3 = await fs.showDirectoryPicker();
    assert.equal(r3.tag, 'err');
    assert.equal(r3.val.tag, 'not-allowed');
});

test('browser-file-system: getFileInfo returns size + name', async () => {
    const fs = createNodeFileSystem();
    const root = (await fs.getOriginPrivateDirectory()).val;
    const fh = (await fs.getFileHandle(root, 'info.bin', true)).val;
    const w = (await fs.openWriter(fh, false)).val;
    await fs.writeChunk(w, new Uint8Array(1024));
    await fs.closeWriter(w);
    const info = (await fs.getFileInfo(fh)).val;
    assert.equal(info.name, 'info.bin');
    assert.equal(info.size, 1024n);
    assert.equal(typeof info.lastModifiedMs, 'bigint');
});

test('browser-file-system: keepExistingData=false truncates on writer open', async () => {
    const fs = createNodeFileSystem();
    const root = (await fs.getOriginPrivateDirectory()).val;
    const fh = (await fs.getFileHandle(root, 'trunc.bin', true)).val;
    let w = (await fs.openWriter(fh, false)).val;
    await fs.writeChunk(w, new Uint8Array([1, 2, 3, 4]));
    await fs.closeWriter(w);
    // Reopen with keepExistingData=false — buffer should start empty.
    w = (await fs.openWriter(fh, false)).val;
    await fs.writeChunk(w, new Uint8Array([99]));
    await fs.closeWriter(w);
    const r = await fs.read(fh);
    assert.deepEqual(Array.from(r.val), [99]);
});

test('browser-file-system: keepExistingData=true preserves prior bytes at cursor 0', async () => {
    const fs = createNodeFileSystem();
    const root = (await fs.getOriginPrivateDirectory()).val;
    const fh = (await fs.getFileHandle(root, 'append.bin', true)).val;
    let w = (await fs.openWriter(fh, false)).val;
    await fs.writeChunk(w, new Uint8Array([1, 2, 3, 4]));
    await fs.closeWriter(w);
    // Reopen with keepExistingData=true — writer buffer starts as the
    // existing bytes; cursor is 0, so writeChunk overwrites from the
    // start.
    w = (await fs.openWriter(fh, true)).val;
    await fs.writeChunk(w, new Uint8Array([99]));
    await fs.closeWriter(w);
    const r = await fs.read(fh);
    assert.deepEqual(Array.from(r.val), [99, 2, 3, 4]);
});
