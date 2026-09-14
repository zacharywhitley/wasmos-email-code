// Vite-style `?url` suffix on asset imports resolves to a string URL
// at build/serve time. `@tegmentum/wasmos-browser/runtime-guest.wasm`
// ships with a package.json subpath export that supports this suffix
// but the type surface doesn't declare it, so TypeScript needs an
// ambient module declaration to type-check the `import(...)` in
// `ducklink-store.ts::createDuckLinkDataset`.
declare module "@tegmentum/wasmos-browser/runtime-guest.wasm?url" {
  const url: string;
  export default url;
}
