# Browser tools · 19 December 2026

- Goal — give website builders six free tools under /tools while preserving the CLI catalog.
- State — feat/browser-tools. The homepage links to /tools. Contrast, SVG, QR, metadata, URL and CSS run in a browser worker using the six corresponding W19-02 studio modules. Input stays in the tab.
- Evidence — npm test and npm run build in website passed. Verified hash links, keyboard and touch-sized menu, changed inputs, clipboard action, QR download and URL cleanup on the local static export. Chromium covered 320, 390 and 1200 px.
- Design checks — source lint and page checks passed. The text comparison flagged both default hex values because they live in native inputs. Both were present at 390 and 1200 px.
- Preview — http://ink-tools.localhost:1355/tools via runbg ink-dec. No production changes.
- Next action — review the six browser tools before release.
