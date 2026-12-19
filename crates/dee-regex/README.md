# dee-regex

Zero-dependency pure-Rust linear-time Thompson-NFA / PikeVM regex engine, static ReDoS catastrophic-backtracking auditor, and pure-SVG Railroad / NFA visualizer.

Dual-compiles from the same crate into:
- A `#![forbid(unsafe_code)]` native CLI (`dee-regex`) compliant with `FRAMEWORK.md`
- A `<25 KiB` gzipped `#![no_std]` `wasm32-unknown-unknown` binary (`dee_regex.wasm`) with zero external crates and zero host imports

## Capabilities

1. **Linear-Time Thompson-NFA / PikeVM Engine (`O(N * M)`):**
   - Capturing, named, and non-capturing groups, character classes (`\d`, `\w`, `\s`, negated classes, Unicode/ASCII ranges), greedy & lazy quantifiers (`*`, `+`, `?`, `{m,n}`), anchors (`^`, `$`, `\b`, `\B`, `\A`, `\z`), alternation, and flags (`i`, `m`, `s`).
   - Worst-case `O(len(text) * states)` execution with zero backtracking: `(a+)+b` against 50,000 `a`s completes in ~1.5 ms natively (~4.7 ms in browser WASM).
2. **Static ReDoS Complexity Auditor:**
   - Combines AST structural rules with an NFA Product-Graph Ambiguity Verifier (EDA exponential cycles & IDA polynomial chains).
   - Classifies patterns as `SAFE (O(n))`, `POLYNOMIAL (O(n^k))`, or `EXPONENTIAL (O(2^n))`, attributes exact byte sub-spans, synthesizes minimal witness attack strings, and emits concrete safe rewrites.
3. **Railroad Diagram & Thompson-NFA Layout Engine:**
   - Computes exact SVG coordinates, smooth cubic/quadratic rail tracks, group frames, and layered NFA state graphs directly inside Rust/WASM.
4. **Multi-Threaded Codebase Regex Sweeper (`dee-regex scan`):**
   - Extracts JS/TS/Astro/Svelte/Vue regex literals and `new RegExp(...)`, Python `re.*(...)`, and Rust `Regex::new(...)` read-only using pure `std::thread::scope`.

## Quick Start

```bash
# Audit a pattern for ReDoS
dee-regex check '^([a-z0-9]+[-._]?)+@[a-z0-9.-]+\.[a-z]{2,}$' --json

# Match with capture groups on the linear-time PikeVM
dee-regex match '(\d{4})-(\d{2})-(\d{2})' 'shipped 2026-12-18' --json

# Run 50,000-character linear-time stress check on an evil pattern
dee-regex match '(a+)+b' --stress a 50000 '!' --json

# Emit full ReDoS + Railroad SVG + Thompson NFA JSON (matches WASM output byte-for-byte)
dee-regex graph '(a+)+b' --json

# Sweep a repository read-only for ReDoS risks
dee-regex scan ./src --threads 12 --min-severity polynomial --json
```
