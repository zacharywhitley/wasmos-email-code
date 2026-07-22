// @ts-nocheck — internal wasm-boundary code; public API shape is checked via generated/index.d.ts
export function createDescriptorTable() {
    const slots = [null, null, null, null];
    const free = [];
    return {
        insert(entry) {
            if (free.length > 0) {
                const fd = free.pop();
                slots[fd] = entry;
                return fd;
            }
            slots.push(entry);
            return slots.length - 1;
        },
        get(fd) {
            if (fd < 0 || fd >= slots.length) return null;
            return slots[fd];
        },
        remove(fd) {
            const entry = this.get(fd);
            if (entry === null) return null;
            slots[fd] = null;
            if (fd >= 3) free.push(fd);
            return entry;
        },
    };
}
