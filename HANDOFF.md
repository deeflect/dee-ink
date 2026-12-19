# dee.ink browser tools · 19 December 2026

- Goal — ship all 40 tools under /tools with the original six featured, category browsing and search.
- Branch — feat/forty-browser-tools. The menu and tool URLs share the existing workbench. Files stay in the tab. The JWT reader decodes public fields without signature verification or secret guessing.
- Evidence — production build, engine tests, custom inputs, invalid inputs and MP4/PNG round trips passed. Chromium ran every example at 1200 and 390 px and processed the website illustration as a custom file. Page and source checks passed. Chort text comparison flagged the expanded search and categories and missed two native color values.
- Release risk — another branch contains incompatible binaries under the same filenames. Use this branch’s website tree as a unit.
- Next action — verify the 40-tool deployment and production domain.
