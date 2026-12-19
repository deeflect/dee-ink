import { readFileSync } from "node:fs";

// Unmodified Narthex WASM by Deeflect (AGPL-3.0-only). Source and build scripts at
// https://github.com/deeflect/narthex/tree/d2edb8a2fa7942c13cdddb98f85abb2d4f9f83d2
const module = new WebAssembly.Module(readFileSync(new URL("./html2md_wasm.wasm", import.meta.url)));

function run(operation, input, arg, limit) {
  const wasm = new WebAssembly.Instance(module).exports;
  const second = Buffer.from(arg);
  const x = wasm.alloc(input.length);
  const y = wasm.alloc(second.length);
  const memory = new Uint8Array(wasm.memory.buffer);
  memory.set(input, x);
  memory.set(second, y);
  const result = wasm[operation](x, input.length, y, second.length, limit);
  return Buffer.from(wasm.memory.buffer, result, wasm.last_len()).toString();
}

export function convert(html, url) {
  return JSON.parse(run("html_to_markdown", html, url));
}

export function search(corpus, query) {
  return run("search_markdown", corpus, query, 8);
}
