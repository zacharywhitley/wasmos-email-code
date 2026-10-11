// Empty stub for Node-only builtins the fork's loader dynamically
// imports only when running under Node. Browser Chrome never
// reaches those branches, so a stub that exports nothing meaningful
// keeps the bundler happy.
export const dirname = () => "";
export const resolve = (...args) => args.join("/");
export const join = (...args) => args.join("/");
export const fileURLToPath = (u) => String(u);
export function readFile() { throw new Error("browser bench: node:fs.readFile unavailable"); }
export const promises = { readFile };
export default {};
