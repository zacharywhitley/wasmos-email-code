const NULL_HANDLE = 0n;

export function makeHandleTable() {
    const slots = [null];
    const free = [];
    return {
        insert(value) {
            let slot;
            if (free.length > 0) {
                slot = free.pop();
                slots[slot] = value;
            } else {
                slot = slots.length;
                slots.push(value);
            }
            return BigInt(slot);
        },
        get(handle) {
            if (handle === NULL_HANDLE) return null;
            const slot = Number(handle);
            if (slot < 1 || slot >= slots.length) return null;
            return slots[slot];
        },
        remove(handle) {
            if (handle === NULL_HANDLE) return null;
            const slot = Number(handle);
            if (slot < 1 || slot >= slots.length) return null;
            const value = slots[slot];
            if (value === null) return null;
            slots[slot] = null;
            free.push(slot);
            return value;
        },
    };
}
