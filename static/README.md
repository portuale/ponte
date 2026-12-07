# Vendored frontend JS (same-origin, no CDN)

The daemon often runs on hosts without network access, so the shell loads
these scripts from `/static/*` (embedded at compile time via `include_str!`)
instead of a CDN.

Pinned versions (downloaded from `https://unpkg.com` on 2026-11-30):

- `htmx.min.js` — [htmx.org 2.0.4](https://unpkg.com/htmx.org@2.0.4/dist/htmx.min.js)
  sha256: `e209dda5c8235479f3166defc7750e1dbcd5a5c1808b7792fc2e6733768fb447`
- `htmx-ext-sse.js` — [htmx-ext-sse 2.2.2](https://unpkg.com/htmx-ext-sse@2.2.2/sse.js)
  sha256: `83eca6fa0611fe2b0bf1700b424b88b5eced38ef448ef9760a2ea08fbc875611`
- `xterm.js` — xterm 6.0.0 (terminal page only)
  sha256: `14903579ff54664cd72f8e8699e6961a6272c21863ec1c3b118cdc8af5d4a972`
- `xterm.css` — xterm 6.0.0
  sha256: `854a7c0fb70e8b1a083c16797ab827299fb18744f5ad34f227b48337e33293c6`
- `xterm-addon-fit.js` — @xterm/addon-fit 0.11.0
  sha256: `ba3ea256ce0620a0992a197d6c9baea64823fc93d8da07a9e366ca9943c18527`
- `xterm-addon-webgl.js` — @xterm/addon-webgl 0.19.0
  sha256: `b85f8d4b3e9756bebb757e3fe47134d70f03ea3d6b187624426d2e2b65dec06c`

`ponte.js` is first-party (ES module with `<ponte-log>` / `<ponte-term>`),
not vendored. xterm files load only from `templates/terminal.html`.

To upgrade: replace the file, update the version + hash above and the comment
in `templates/shell.html`, and re-run the frontend tests (they assert the
`/static/*` references and the absence of remote script URLs).
- `cytoscape.min.js` — [cytoscape 3.30.4](https://unpkg.com/cytoscape@3.30.4/dist/cytoscape.min.js) (MIT, dependency graph page only; downloaded 2026-12-07)
  sha256: `1bb5340e549511e111b31e5684872c949ad33d40ea5dba0ad8e7d90c62c7b3b9`
- `depgraph.js` — ponte's own module for `/graph` (not vendored)
