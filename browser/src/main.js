// Page script — registers the Service Worker and provides a tiny UI
// for exercising the /api/* routes it intercepts.

const statusEl = document.getElementById("status");
const routesEl = document.getElementById("routes");
const outEl = document.getElementById("out");

const ROUTES = [
  { method: "GET",  path: "/api/" },
  { method: "GET",  path: "/api/health" },
  { method: "GET",  path: "/api/hello" },
  { method: "GET",  path: "/api/hello/browser" },
  { method: "GET",  path: "/api/whoami" },
  { method: "GET",  path: "/api/counter" },
  { method: "POST", path: "/api/echo", body: "browser echo body" },
];

for (const r of ROUTES) {
  const b = document.createElement("button");
  b.textContent = `${r.method} ${r.path}`;
  b.onclick = () => run(r);
  routesEl.appendChild(b);
}

async function run(r) {
  outEl.textContent = `→ ${r.method} ${r.path}\n`;
  try {
    const init = { method: r.method };
    if (r.body !== undefined) init.body = r.body;
    const resp = await fetch(r.path, init);
    const body = await resp.text();
    const headers = [...resp.headers.entries()]
      .map(([k, v]) => `${k}: ${v}`)
      .join("\n");
    outEl.textContent += `\n${resp.status} ${resp.statusText}\n${headers}\n\n${body}`;
  } catch (e) {
    outEl.textContent += `\nerror: ${e.message}`;
  }
}

async function main() {
  if (!("serviceWorker" in navigator)) {
    setStatus("Service Workers not supported in this browser.", "err");
    return;
  }
  setStatus("Registering Service Worker…");
  try {
    const reg = await navigator.serviceWorker.register("./src/sw.js", {
      type: "module",
      scope: "./",
    });
    await navigator.serviceWorker.ready;
    // Force a controlled reload the first time so /api/* is intercepted.
    if (!navigator.serviceWorker.controller) {
      setStatus("Service Worker installed — reloading to take control…");
      location.reload();
      return;
    }
    setStatus(`Ready — SW scope: ${reg.scope}`, "ok");
  } catch (e) {
    setStatus(`SW registration failed: ${e.message}`, "err");
  }
}

function setStatus(msg, kind) {
  statusEl.textContent = msg;
  statusEl.className = `status ${kind ?? ""}`;
}

main();
