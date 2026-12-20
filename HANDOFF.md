# dee.ink launch · 19 December 2026

- Live at https://dee.ink on dpl_JDM1Xz8Rt5cBrC87ZQ1wAnV5o4vT (branch fix/svg-cleaner-dec19, commit 90e1ffe: the SVG cleaner parses the markup, so labels, ordinary links and linked images survive and the notice counts what was removed). Rollback: dpl_79YHdNpsMiEME3uYN3FjHKnhkqw7 (f1d573c). Earlier rollbacks: dpl_cszsEvT7jjAwfyJJF7ZLPWGbwaHf, dpl_77DCCshDnR59gUNzMLZ6Q8uu1spx. Main predates the 40-tool release. Never merge feat/wasm-tools-suite.
- Workers have no DOMParser, so tools.js reads the engine's SVG output with a strict XML tokenizer. It refuses malformed XML, markup inside CDATA or comments, and animations that set a script link. It never matches raw text.
- Audit 08 leftovers not reproduced on this code: numeric JWT secrets verify (tools.js always sends the time first; tests cover it), no :is() rule, no InkCharacter (builder rAF is cancelled on cleanup).
- 45 browser tools, legacy /tools#id links, the approved light directory, hard-hat portrait and interactive workshop. CLI catalog linked in the footer.
- Vercel project dee-ink uses website as its root. Run vercel build --prod at repository root after linking and pulling production settings. The static export includes generated cards, Markdown and feeds. Narthex powers /.well-known/search and Markdown conversion.
- npm test and build discovery checks passed. Live checks covered 249 resources and responses including 46 HTML pages, their Markdown routes and content negotiation, the search endpoint, and byte comparisons for cards, engines and examples. Chromium rendered all 45 results without overflow at 320, 390 and 1200 px. Legacy links and workshop tested.
- Craft source lint — 11 files: 0 strong, 0 weak, 0 house
- Page check — PASS: 0 failing, 0 warning(s) | kit 0/6 | words 176, 54 in first viewport
- Port check — PASS: 0 failing, 2 warning(s) | build/board icons:94/94 images:1/1 controls:48/0 headings:7/0 words:105/94. The static board uses divs for links and headings.
- Google Search Console accepted https://dee.ink/sitemap.xml on 19 December with HTTP 204. Processing pending. No traffic change established.
- Directory hover checked at 390 and 1280 px. Icons and chevrons retain their positions. npm test, production build and all 249 live checks passed again.
- Next action — check indexing and impressions for /tools/ after Google recrawls the sitemap.
