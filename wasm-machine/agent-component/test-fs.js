import * as fsPreopens from "wasi:filesystem/preopens@0.2.0";

export const run = {
  run() {
    const dirs = fsPreopens.getDirectories();
    const [root] = dirs[0];
    
    // WRITE file - minimal flags
    try {
      const fd = root.openAt(
        {},                       // pathFlags
        "output.txt",
        { create: true, truncate: true },   // openFlags
        { write: true },          // descriptorFlags - just write, no sync
      );
      const bytes = new TextEncoder().encode("Written from WASI component!\n");
      const written = fd.write(bytes, 0n);
      console.log("WROTE", written, "bytes to output.txt");
    } catch(e) {
      console.log("Write error:", JSON.stringify(String(e)));
    }

    // READ back
    try {
      const fd = root.openAt({}, "output.txt", {}, { read: true });
      const [data] = fd.read(4096, 0n);
      console.log("READ BACK:", new TextDecoder().decode(new Uint8Array(data)));
    } catch(e) {
      console.log("Read back error:", String(e));
    }
  }
};
