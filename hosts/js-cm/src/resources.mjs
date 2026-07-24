// Handle registry for Component + Instance resources exposed through
// wasmcm:host/component-runtime. Each resource wraps an opaque runtime-guest
// handle (u32) that survives across host↔guest boundaries.

let nextId = 1;

export function makeRegistry() {
    const slots = new Map();
    return {
        insert(rec) {
            const id = nextId++;
            slots.set(id, rec);
            return id;
        },
        get(id) {
            return slots.get(id);
        },
        remove(id) {
            slots.delete(id);
        },
        size() {
            return slots.size;
        },
    };
}

export class Component {
    constructor(handle) {
        this.handle = handle;
    }
}

export class Instance {
    constructor(handle) {
        this.handle = handle;
    }
}
