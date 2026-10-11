# DEPRECATED — jco alias targets

The `.js` files in this directory (`phonemizer.js`, `inference.js`,
`tokenizer.js`) exist as browser-side host implementations that jco's
transpiled component code imports via bare specifiers matching the
`.wit` interface names:

- `tegmentum:inflect/phonemizer` → `phonemizer.js`
- `tegmentum:ai/inference`       → `inference.js`

Vite's `resolve.alias` in `web/vite.config.js` used to rewrite those
bare specifiers to file paths in this directory.

**Status (2026-08):** the browser stack has moved to the wasmos
framework (`@tegmentum/wasmos-browser` — see `SpeechAdoptPanel`,
`OpencvPanel`, and the adopt-mode Embed panels). Adopt-mode panels do
NOT go through jco and do NOT import these files.

The old jco-transpiled panels (`SpeechPanel.jsx` + `src/speech.js`,
`EmbedPanel.jsx` + `src/embed.js`, `EmbedE5Panel.jsx` +
`src/embed-e5.js`) are being retired in parallel by sibling agents.
Once those removals land:

1. The `resolve.alias` block in `vite.config.js` (already commented
   out with an explanatory note) becomes dead code and can be deleted.
2. This whole directory can be deleted — but only after someone greps
   the repository and confirms no non-jco caller has picked up the
   host modules as a regular import (e.g. adopt-mode code re-using
   `inference.js`'s ORT wrapper). If nothing depends on them, delete;
   otherwise, hoist the still-used bits out first.

Do NOT delete these files as part of the jco panel-side removal
commits — they are load-bearing until then. This note only exists to
mark the intent.
