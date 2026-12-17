# Vendored frontend libraries

These files are vendored so the UI stays fully offline — no CDN at runtime.
They are embedded into the binary with `include_str!` (see `src/server.rs`)
and served by the server at `/vendor/...`. Do not hot-link or update them
casually: record every change here.

| File | Library | Version | License |
|------|---------|---------|---------|
| `marked.min.js` | [marked](https://github.com/markedjs/marked) | 18.4.2 | MIT |
| `purify.min.js` | [DOMPurify](https://github.com/cure53/DOMPurify) | 3.5.1 | MPL-2.0 |
| `highlight.min.js` | [highlight.js](https://github.com/highlightjs/highlight.js) | 11.11.1 | BSD-3-Clause |

## Provenance

- `marked.min.js` — the official npm artifact `lib/marked.umd.js` of marked
  18.4.2 (tarball: `https://registry.npmjs.org/marked/-/marked-18.4.2.tgz`),
  minified by jsDelivr (`https://cdn.jsdelivr.net/npm/marked@18.4.2/lib/marked.umd.min.js`).
  The npm package of v18 no longer ships a minified file; the UMD build is the
  official browser distribution.
  sha256: `ffd32820aea66338d2d63d03760932fd48de50ca2d20e715a1c7f299e4034e03`
- `purify.min.js` — the official npm dist file of DOMPurify 3.5.1
  (`https://cdn.jsdelivr.net/npm/dompurify@3.5.1/dist/purify.min.js`, same file
  as in the tarball `https://registry.npmjs.org/dompurify/-/dompurify-3.5.1.tgz`).
  sha256: `a13be6d8a4a810f42894a3112b219d642e403146100afee22d923a0ae9476d64`
- `highlight.min.js` — the highlight.js 11.11.1 common bundle (36 languages)
  from cdnjs (`https://cdnjs.cloudflare.com/ajax/libs/highlight.js/11.11.1/highlight.min.js`).
  sha256: `c4a399dd6f488bc97a3546e3476747b3e714c99c57b9473154c6fb8d259b9381`

## Notes

- `marked` is configured in `static/app.js`: GFM + line breaks, with renderer
  overrides for code blocks (the figure wrapper with Copy/Preview buttons) and
  links (`target="_blank" rel="noopener noreferrer"`).
- `DOMPurify` sanitizes every parse result with `ADD_TAGS: ['figure',
  'figcaption', 'button']` and `ADD_ATTR: ['target']` so the code-figure
  wrapper and the safe new-tab link attribute survive while any executable
  content from model output is stripped.