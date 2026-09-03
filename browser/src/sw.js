// Service Worker — boots the `wasmos-app-axum` component once on
// `activate`, then intercepts every fetch under this SW's scope and
// services it by running the request through the WASM component.
//
// Served via `python3 -m http.server 8770 --directory .` from
// browser/, which puts this file at http://localhost:8770/src/sw.js
// with a scope that covers the whole browser/ tree.

import { boot } from "./boot.mjs";
import { serve } from "./request-bridge.mjs";

// Same-origin URL of the primary core module (unbundled from the
// axum component wrapper by `wasm-tools component unbundle`).
const MAIN_WASM_URL = new URL("../modules-axum/main.wasm", import.meta.url);

let handlerPromise = null;
function getHandler() {
  if (!handlerPromise) {
    handlerPromise = (async () => {
      const bytes = await (await fetch(MAIN_WASM_URL)).arrayBuffer();
      return boot(new Uint8Array(bytes));
    })();
  }
  return handlerPromise;
}

self.addEventListener("install", (event) => {
  self.skipWaiting();
  event.waitUntil(getHandler());
});

self.addEventListener("activate", (event) => {
  event.waitUntil(self.clients.claim());
});

self.addEventListener("fetch", (event) => {
  const url = new URL(event.request.url);
  // Only handle same-origin requests under our synthetic /api/ prefix
  // — everything else (page, script, wasm, favicon) hits the real
  // HTTP server so the SW itself can load.
  if (url.origin !== self.location.origin) return;
  if (!url.pathname.startsWith("/api/")) return;

  event.respondWith(
    (async () => {
      const handler = await getHandler();
      // Rewrite /api/<path> to <path> so the component sees the routes
      // it actually knows about (/, /health, /hello, /whoami).
      const inner = new URL(url.href);
      inner.pathname = url.pathname.slice("/api".length) || "/";
      const innerRequest = new Request(inner.href, {
        method: event.request.method,
        headers: event.request.headers,
      });
      return serve(handler, innerRequest);
    })(),
  );
});
