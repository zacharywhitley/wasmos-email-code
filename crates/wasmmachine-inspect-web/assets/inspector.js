(function () {
  "use strict";

  var snap = window.__SNAPSHOT__;
  if (!snap || typeof snap !== "object") {
    document.body.innerHTML = '<pre style="padding:24px;color:#ff6b6b">no snapshot embedded</pre>';
    return;
  }

  function textEl(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined && text !== null) e.textContent = String(text);
    return e;
  }

  function layerChips(layers) {
    var frag = document.createDocumentFragment();
    if (!layers || !layers.length) {
      frag.appendChild(textEl("span", "chip", "—"));
      return frag;
    }
    layers.forEach(function (l) {
      var cls = "chip layer-" + String(l).toLowerCase();
      frag.appendChild(textEl("span", cls, l));
    });
    return frag;
  }

  function row() {
    var tr = document.createElement("tr");
    for (var i = 0; i < arguments.length; i++) {
      var cell = arguments[i];
      var td = document.createElement("td");
      if (cell instanceof Node) td.appendChild(cell);
      else if (cell && typeof cell === "object" && cell.html) td.innerHTML = cell.html;
      else td.textContent = cell == null ? "" : String(cell);
      tr.appendChild(td);
    }
    return tr;
  }

  function fillTable(tbodySelector, rows) {
    var tbody = document.querySelector(tbodySelector + " tbody");
    tbody.textContent = "";
    rows.forEach(function (r) { tbody.appendChild(r); });
  }

  // -----------------------------------------------------------
  // Banner
  // -----------------------------------------------------------
  document.getElementById("principal-display").textContent = snap.principal.display || "(agent)";
  document.getElementById("principal-urn").textContent = snap.principal.urn || "";

  var classification = String(snap.classification || "Custom");
  var badge = document.getElementById("classification");
  badge.textContent = classification.toUpperCase();
  badge.classList.add(classification.toLowerCase());
  document.getElementById("classification-why").textContent = classificationWhy(classification, snap);

  document.getElementById("platform-label").textContent = snap.platform_label || "(unknown)";
  var pol = snap.policy || {};
  document.getElementById("policy-summary").textContent =
    (pol.engine || "(no engine)") +
    "  ·  " + statusLabel(pol.status) +
    "  ·  " + (pol.rules_loaded || 0) + " rule" + (pol.rules_loaded === 1 ? "" : "s");

  var id = snap.identity || {};
  document.getElementById("identity-summary").textContent =
    (id.machine_urn || "(no machine)") + "  ·  " + (id.agent_urn || "(no agent)");

  // -----------------------------------------------------------
  // Files
  // -----------------------------------------------------------
  var fs = snap.filesystem || [];
  if (!fs.length) {
    document.getElementById("files-empty").hidden = false;
    document.getElementById("files-table").hidden = true;
  } else {
    var fsRows = fs.map(function (g) {
      var mode = permLabel(g.read, g.write);
      var modeCls = "mode-" + (g.read && g.write ? "rw" : g.read ? "r" : g.write ? "w" : "none");
      return row(
        textEl("code", null, g.guest_path),
        textEl("span", modeCls, mode),
        persistenceLabel(g.persistence),
        textEl("code", null, g.backing_label || ""),
        layerChips(g.granted_by)
      );
    });
    fillTable("#files-table", fsRows);
  }

  // -----------------------------------------------------------
  // Network
  // -----------------------------------------------------------
  var net = snap.network || [];
  if (!net.length) {
    document.getElementById("network-empty").hidden = false;
    document.getElementById("network-table").hidden = true;
  } else {
    var netRows = net.map(function (g) {
      var ports = (g.ports && g.ports.length) ? g.ports.join(", ") : "any";
      return row(
        textEl("code", null, g.display),
        ports,
        layerChips(g.granted_by)
      );
    });
    fillTable("#network-table", netRows);
  }

  // -----------------------------------------------------------
  // Tools
  // -----------------------------------------------------------
  var caps = snap.capabilities || [];
  if (!caps.length) {
    document.getElementById("tools-empty").hidden = false;
    document.getElementById("tools-table").hidden = true;
  } else {
    var toolRows = caps.map(function (g) {
      return row(
        g.display || g.name,
        textEl("code", null, g.provider_label || ""),
        layerChips(g.granted_by)
      );
    });
    fillTable("#tools-table", toolRows);
  }

  // -----------------------------------------------------------
  // Secrets
  // -----------------------------------------------------------
  var secrets = snap.secrets || [];
  if (!secrets.length) {
    document.getElementById("secrets-empty").hidden = false;
    document.getElementById("secrets-table").hidden = true;
  } else {
    var sRows = secrets.map(function (g) {
      return row(
        g.display || g.name,
        g.scope_hint || "",
        layerChips(g.granted_by)
      );
    });
    fillTable("#secrets-table", sRows);
  }

  // -----------------------------------------------------------
  // Compute
  // -----------------------------------------------------------
  var compute = snap.compute || [];
  if (!compute.length) {
    document.getElementById("compute-empty").hidden = false;
    document.getElementById("compute-table").hidden = true;
  } else {
    var cRows = compute.map(function (g) {
      var iso = String(g.isolation || "");
      var isoCls = "iso-" + (
        iso === "HostAmbient" ? "ambient" :
        iso === "SharedProcess" ? "shared" :
        iso === "EphemeralVm" ? "vm" :
        "pool"
      );
      return row(
        g.display || "",
        kindLabel(g.kind),
        textEl("span", isoCls, iso),
        layerChips(g.granted_by)
      );
    });
    fillTable("#compute-table", cRows);
  }

  // -----------------------------------------------------------
  // Identity
  // -----------------------------------------------------------
  var kv = document.getElementById("identity-kv");
  function dtDd(dt, dd) {
    kv.appendChild(textEl("dt", null, dt));
    var d = textEl("dd", null, "");
    if (dd instanceof Node) d.appendChild(dd); else d.textContent = dd == null ? "" : String(dd);
    kv.appendChild(d);
  }
  dtDd("Machine", textEl("code", null, id.machine_urn || "(none)"));
  dtDd("Agent", textEl("code", null, id.agent_urn || "(none)"));
  dtDd("Session", textEl("code", null, id.session_urn || "(none)"));
  if (id.platform_identity_hint) {
    dtDd("Platform hint",
      (function () {
        var span = document.createElement("span");
        span.appendChild(textEl("code", null, id.platform_identity_hint));
        span.appendChild(textEl("span", "muted", "   (diagnostic only)"));
        return span;
      })()
    );
  }

  var ul = document.getElementById("attestations-list");
  (id.attestations || []).forEach(function (a) {
    var li = document.createElement("li");
    li.appendChild(textEl("span", a.ok ? "att-ok" : "att-bad", a.ok ? "✓" : "✗"));
    li.appendChild(textEl("strong", null, a.kind || "(attestation)"));
    li.appendChild(textEl("code", null, a.subject || ""));
    ul.appendChild(li);
  });
  if (!(id.attestations && id.attestations.length)) {
    ul.appendChild(textEl("li", "muted", "No attestations recorded."));
  }

  // -----------------------------------------------------------
  // Policy
  // -----------------------------------------------------------
  var pkv = document.getElementById("policy-kv");
  function pDtDd(dt, dd) {
    pkv.appendChild(textEl("dt", null, dt));
    var d = textEl("dd", null, "");
    if (dd instanceof Node) d.appendChild(dd); else d.textContent = String(dd);
    pkv.appendChild(d);
  }
  pDtDd("Engine", pol.engine || "(none)");
  pDtDd("Status", statusLabel(pol.status));
  pDtDd("Rules loaded", pol.rules_loaded || 0);

  // -----------------------------------------------------------
  // Tabs
  // -----------------------------------------------------------
  var tabs = document.querySelectorAll(".tab");
  tabs.forEach(function (btn) {
    btn.addEventListener("click", function () {
      tabs.forEach(function (b) { b.classList.remove("active"); });
      btn.classList.add("active");
      document.querySelectorAll(".panel").forEach(function (p) { p.classList.remove("active"); });
      var p = document.getElementById("panel-" + btn.dataset.tab);
      if (p) p.classList.add("active");
    });
  });

  // -----------------------------------------------------------
  // Footer stable hash of the snapshot (for operator cross-check)
  // -----------------------------------------------------------
  try {
    var h = fnv1a(JSON.stringify(snap));
    document.getElementById("snapshot-hash").textContent = "snapshot " + h;
  } catch (e) { /* ignore */ }

  // -----------------------------------------------------------
  // helpers
  // -----------------------------------------------------------
  function permLabel(r, w) {
    if (r && w) return "Read + Write";
    if (r) return "Read";
    if (w) return "Write";
    return "(none)";
  }
  function persistenceLabel(p) {
    switch (p) {
      case "Ephemeral":          return "Ephemeral";
      case "SessionPersistent":  return "Session";
      case "MachinePersistent":  return "Machine";
      case "GloballyPersistent": return "Global";
      default:                   return p || "";
    }
  }
  function kindLabel(k) {
    switch (k) {
      case "Wasm":        return "Wasm";
      case "NativeBuild": return "Native build";
      case "HostShell":   return "Host shell";
      case "Gpu":         return "GPU";
      default:            return k || "";
    }
  }
  function statusLabel(s) {
    switch (s) {
      case "Enforced":            return "Enforced";
      case "PermissiveWarnOnly":  return "Permissive (warn only)";
      case "Disabled":            return "Disabled";
      case "Unknown":             return "Unknown";
      default:                    return s || "(unknown)";
    }
  }
  function classificationWhy(c, s) {
    var fs = s.filesystem || [];
    var compute = s.compute || [];
    var caps = s.capabilities || [];
    var hasHostShell = compute.some(function (x) { return x.kind === "HostShell" || x.isolation === "HostAmbient"; });
    var hasRootWrite = fs.some(function (g) { return g.write && (g.guest_path === "/" || g.guest_path === ""); });
    var writeCount = fs.filter(function (g) { return g.write; }).length;
    var hasGpu = compute.some(function (x) { return x.kind === "Gpu"; });

    switch (c.toLowerCase()) {
      case "unrestricted":
        if (hasHostShell) return "A host-ambient compute grant is present. Treat as outside the sandbox.";
        if (hasRootWrite) return "A write grant on root ('/') makes the whole filesystem reachable.";
        return "Dangerous ambient authority is present.";
      case "elevated":
        if (hasGpu) return "A GPU compute grant is present.";
        if (writeCount > 2) return writeCount + " writable filesystem roots exceed the Restricted threshold of 2.";
        if (caps.length >= 10) return caps.length + " capabilities exceed the Restricted threshold of 10.";
        return "Grant count or kind exceeds Restricted thresholds.";
      case "restricted":
        return writeCount + " writable root" + (writeCount === 1 ? "" : "s") +
               ", " + caps.length + " capabilit" + (caps.length === 1 ? "y" : "ies") + ".";
      case "minimal":
        return "No writable filesystem grants; at most one capability.";
      case "custom":
        return "Opt-in classification profile.";
      default:
        return "";
    }
  }
  function fnv1a(str) {
    var h = 0x811c9dc5;
    for (var i = 0; i < str.length; i++) {
      h ^= str.charCodeAt(i);
      h = (h + ((h << 1) + (h << 4) + (h << 7) + (h << 8) + (h << 24))) >>> 0;
    }
    return h.toString(16).padStart(8, "0");
  }
})();
