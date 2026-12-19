# Decisions
- 2026-12-19 · Keep the existing command line catalog and add six browser tasks at /tools. Only the selected WebAssembly engine loads. The URL holds the tool name so shared links do not contain pasted text.

- 2026-12-19 · Promoted the verified deployment to dee.ink. The homepage links to the tools and all six live modules and the worker match the built files.

- 2026-12-19 · Added 10 standalone zero-dependency, zero-import Rust WASM browser tools (`json`, `diff`, `regex`, `hash`, `jwt`, `cron`, `md`, `color`, `fmt`, `sql`) under `wasm-crates/` using a unified `wasm_run(ptr, len, opt_ptr, opt_len)` JSON ABI so `/tools` grows to 16 lazy-loaded engines without shared runtime crates or JS glue.
