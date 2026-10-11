import { defineConfig } from 'vite';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

// Alias @xyflow/system straight at the source tree in ~/git/xyflow so the
// spike consumes fresh source (no dist build required) and any local edit
// hot-reloads. If xyflow moves, adjust XYFLOW_ROOT.
const HERE = dirname(fileURLToPath(import.meta.url));
const XYFLOW_ROOT = resolve(HERE, '../../../xyflow');

export default defineConfig({
  resolve: {
    alias: {
      '@xyflow/system': resolve(XYFLOW_ROOT, 'packages/system/src/index.ts'),
    },
  },
  server: { port: 5310, strictPort: true },
});
