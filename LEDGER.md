# Decisions
- 2026-12-19 · Keep the existing command line catalog and add six browser tasks at /tools. Only the selected WebAssembly engine loads. The URL holds the tool name so shared links do not contain pasted text.

- 2026-12-19 · Promoted the verified deployment to dee.ink. The homepage links to the tools and all six live modules and the worker match the built files.

- 2026-12-19 · Keep the six featured links on the homepage and search all 40 browser tools in the existing workbench. Use 39 matching studio engines and a decode-only JWT reader. Serve examples and process local files inside a worker. The isolated release avoids mixing incompatible binaries from feat/wasm-tools-suite.

- 2026-12-19 · Promoted 08766dc from the isolated checkout to dee.ink. Verified all 47 deployed assets byte for byte and passed the tool suite against the downloaded files.

- 2026-12-19 · Launched the approved light browser directory at dee.ink. Five additional tools and five upgrades share the existing 40-tool set. Keep the new WASM binaries in wasm/suite because matching filenames in the original engine set have different interfaces. Legacy hash links resolve to canonical tool URLs.
- 2026-12-19 · Give each tool a static guide, example and related links. Narthex converts the published pages without form contents and searches the guide corpus. Tool pages omit third-party analytics to keep pasted data local. Google accepted the 46-URL sitemap after live verification.

- 2026-12-19 · Extend the row highlight 12 px beyond the content on both sides and leave 4 px above and below it. The icon and arrow stay aligned with adjacent rows.

- 2026-12-19 · SVG cleaning parses the document, never matches raw text. It removes only script and embedded elements, on… attributes and javascript:, vbscript: or non-image data: links. Why: the regex version ate label text and refused harmless SVGs. Workers lack DOMParser, so the parser is a strict tokenizer that refuses what it cannot read.
