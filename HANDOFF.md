# Browser WASM tools suite · 19 December 2026

- Goal — expand `/tools` on dee.ink into a fast, zero-dependency, pure-Rust WebAssembly local workbench while preserving the CLI catalog and existing six tools.
- State — `feat/wasm-tools-suite` (stacked on `feat/browser-tools`). Added 10 standalone zero-import Rust WASM crates under `wasm-crates/dee-wasm-*` + reproducible `wasm-crates/build-all.sh`, wired all 16 tools into `website/public/wasm/tools.js` and `website/src/app/tools/Toolbox.tsx` (grouped sidebar, keyword search, mode toggles, OKLCH swatch strip, line-by-line Myers diff view, highlighted Thompson-NFA regex preview).
- Evidence — `wasm-crates/build-all.sh` passed (106 Rust unit tests across 10 crates, 0 imports per `.wasm`, 41–150 KB each); `npm test` passed (all 16 WASM engines + OpenSSL hash/HMAC + ReDoS linear-time check + input caps); `npm run build` passed (Next.js static export, `/tools` 9.85 kB).
- Unverified — live browser visual/responsive pass on the 10 new tool views (not opened in Chromium; verified via static build + Node WASM harness only).
- Next action — review `feat/wasm-tools-suite` locally in browser, then merge/deploy to production on Vercel.
