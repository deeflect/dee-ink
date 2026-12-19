import { readFile } from "node:fs/promises";
import { strict as assert } from "node:assert";
import { runInNewContext } from "node:vm";

const file = new URL("../public/wasm/tools.js", import.meta.url);
let response;
const self = { postMessage: value => { response = value; } };
runInNewContext(await readFile(file, "utf8"), {
  self, TextEncoder, TextDecoder, WebAssembly, fetch: async path => new Response(await readFile(new URL(path, file))),
});
async function run(tool, input, extra) {
  await self.onmessage({ data: { id: 42, tool, input, extra } });
  assert.equal(response.id, 42);
  if (response.error) throw Error(response.error);
  return response.result;
}

const contrast = await run("apca", "#2555A0", "#E8EEF7");
assert.equal(contrast.ratio, 6.24);
assert.ok(contrast.normal && contrast.large && !contrast.aaa);
assert.equal((await run("apca", "#ffffff", "#ffffff")).normal, false);
assert.equal((await run("apca", "#ffffff", "#000000")).ratio, 21);
const svg = '<svg xmlns="http://www.w3.org/2000/svg"><rect width="4" height="4" fill="#ff0000"/></svg>';
assert.ok((await run("svg", svg)).output.length < svg.length);
assert.match((await run("qr", "https://dee.ink/")).output, /^<svg .*<path /);
const meta = await run("meta", "<title>Café</title>");
assert.equal(meta.title, "Café");
assert.ok(meta.notes.length);
assert.equal((await run("url", "https://example.org/a?utm_source=mail&lang=en")).output, "https://example.org/a?lang=en");
assert.match((await run("css", ".p {color:red;color:blue}")).notes[0], /Duplicate/);
await assert.rejects(run("css", "x".repeat(262145)), /256 KB/);
await assert.rejects(run("qr", "x".repeat(5000)));
await assert.rejects(run("missing", "a"), /Unknown/);
console.log("All six engines, repeated edits, tracking removal and input limits passed.");
