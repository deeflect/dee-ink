# dee.ink launch · 19 December 2026

- Live at https://dee.ink on dpl_cszsEvT7jjAwfyJJF7ZLPWGbwaHf (commit 430500f, input fixes for the converter, Markdown and SVG tools on top of the five crash fixes). Rollback: dpl_77DCCshDnR59gUNzMLZ6Q8uu1spx. Branch feat/ink-browser-launch is fast-forwarded to it. Main predates the 40-tool release. Never merge feat/wasm-tools-suite.
- 45 browser tools, legacy /tools#id links, the approved light directory, hard-hat portrait and interactive workshop. CLI catalog linked in the footer.
- Vercel project dee-ink uses website as its root. Run vercel build --prod at repository root after linking and pulling production settings. The static export includes generated cards, Markdown and feeds. Narthex powers /.well-known/search and Markdown conversion.
- npm test and build discovery checks passed. Live checks covered 249 resources and responses including 46 HTML pages, their Markdown routes and content negotiation, the search endpoint, and byte comparisons for cards, engines and examples. Chromium rendered all 45 results without overflow at 320, 390 and 1200 px. Legacy links and workshop tested.
- Craft source lint — 11 files: 0 strong, 0 weak, 0 house
- Page check — PASS: 0 failing, 0 warning(s) | kit 0/6 | words 176, 54 in first viewport
- Port check — PASS: 0 failing, 2 warning(s) | build/board icons:94/94 images:1/1 controls:48/0 headings:7/0 words:105/94. The static board uses divs for links and headings.
- Google Search Console accepted https://dee.ink/sitemap.xml on 19 December with HTTP 204. Processing pending. No traffic change established.
- Directory hover checked at 390 and 1280 px. Icons and chevrons retain their positions. npm test, production build and all 249 live checks passed again.
- Next action — check indexing and impressions for /tools/ after Google recrawls the sitemap.
