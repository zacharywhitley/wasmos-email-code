// Public entry point. The `makeFetchImpls` factory grows here whenever
// a consumer needs the full `browser:fetch` implementer surface; today
// this package ships only the feature-creature capability probe.
export { probe } from './probe.mjs'
