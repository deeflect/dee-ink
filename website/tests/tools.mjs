import { readFile } from "node:fs/promises";
import { strict as assert } from "node:assert";
import { runInNewContext } from "node:vm";

const file = new URL("../public/wasm/tools.js", import.meta.url);
let response;
const self = { postMessage: value => { response = value; } };
runInNewContext(await readFile(file, "utf8"), {
  self, TextEncoder, TextDecoder, WebAssembly, Blob, atob, fetch: async path => new Response(await readFile(new URL(path, file))),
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

const catalog = JSON.parse(await readFile(new URL("../src/app/tools/catalog.json", import.meta.url)));
assert.equal(Object.keys(catalog).length, 40);
const results = {};
for (const [tool, entry] of Object.entries(catalog)) {
  const result = await run(tool, entry.sample, tool === "apca" ? "#E8EEF7" : entry.extra);
  assert.ok(result.title || result.ratio, tool);
  assert.doesNotMatch([result.title, result.description, result.output].join(" "), /\b(?:undefined|NaN)\b/, tool);
  results[tool] = result;
}
assert.equal(results.json.title, "3 changes");
assert.equal(results.sem.title, "0.2.9");
assert.match(results.ical.title, /^1 conflict/);
assert.match(results.vec.output, /Hadamard/);
assert.match(results.sql.output, /^CREATE TABLE/);
assert.match(results.sqlite.output, /table · books/);
assert.match(results.pdf.title, /PDF 1.7/);
assert.match(results.jwt.title, /Signature not verified/);
assert.match(results["vault-lint"].title, /2 notes/);
assert.match(results["traka-wave"].title, /9 sessions/);
assert.deepEqual(JSON.parse((await run("json", '{"n":1}', '{"n":2}')).output), [{ op: "replace", path: "/n", value: 2 }]);
assert.equal((await run("sem", "^2.0", "1.0.0,2.1.0,3.0.0")).title, "2.1.0");
assert.match((await run("patch", "old\n", "new\n")).output, /\+new/);
assert.equal((await run("cidr", "10.0.0.0/24\n10.0.1.0/24")).output, "10.0.0.0/23");
assert.equal((await run("cron", "* * * * *")).output.split("\n").length, 5);
assert.equal(JSON.parse((await run("ndjson", '{"team":"x","n":7}', "group_by=team\nmetric=n")).output)[0].mean, 7);
const png = new Blob([results.png.bytes]);
assert.deepEqual([...results.png.bytes.slice(0, 4)], [137, 80, 78, 71]);
assert.ok(results.diff.bytes.length > 0);
assert.equal((await run("diff", png, png)).title, "0 changed pixels");
assert.equal(JSON.parse((await run("media", new Blob([results.faststart.bytes]))).details).streaming.faststart, true);
await assert.rejects(run("jwt", "not-a-token"));
await assert.rejects(run("json", "{", "{}"));
await assert.rejects(run("sqlite", new Blob(["broken"])), /SQLite/);
await assert.rejects(run("png", new Blob(["broken"])), /PNG/);
await assert.rejects(run("pdf", new Blob([new Uint8Array(16 * 1024 * 1024 + 1)])), /16 MB/);
assert.equal((await run("pdf", "book.pdf")).title, "PDF 1.7");
console.log("40 examples, custom inputs, output round trips, file limits and error recovery passed.");
