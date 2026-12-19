import { readFile } from "node:fs/promises";
import { strict as assert } from "node:assert";
import { createHash, createHmac } from "node:crypto";
import { runInNewContext } from "node:vm";

const file = new URL("../public/wasm/tools.js", import.meta.url);
let response;
const self = { postMessage: value => { response = value; } };
runInNewContext(await readFile(file, "utf8"), {
  self, TextEncoder, TextDecoder, WebAssembly,
  fetch: async path => new Response(await readFile(new URL(path, file))),
});

async function run(tool, input, extra) {
  await self.onmessage({ data: { id: 42, tool, input, extra } });
  assert.equal(response.id, 42);
  if (response.error) throw Error(response.error);
  return response.result;
}

// 1-6: Existing six engines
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

// 7: JSON formatter / validator / minifier / sorter
const jsonMin = await run("json", '{"b": 2, "a": 1}', "minify");
assert.equal(jsonMin.output, '{"b":2,"a":1}');
const jsonSort = await run("json", '{"b":2,"a":1}', "sort");
assert.ok(jsonSort.output.indexOf('"a"') < jsonSort.output.indexOf('"b"'));
await assert.rejects(run("json", '{"a": }', "pretty"), /Line 1/);

// 8: Diff engine (Myers)
const diff = await run("diff", "a\nb\nc\n", "a\nB\nc\nd\n");
assert.equal(diff.stats.added, 2);
assert.equal(diff.stats.removed, 1);
assert.match(diff.output, /\+B/);
assert.ok(diff.lines.some(l => l.op === "add" && l.text === "d"));

// 9: Regex (ReDoS-safe Thompson NFA)
const regex = await run("regex", "Order #1042 @dee", "/#(\\d+)|@(\\w+)/");
assert.equal(regex.matches.length, 2);
assert.equal(regex.matches[0].text, "#1042");
assert.equal(regex.matches[0].groups[0], "1042");
const t0 = performance.now();
const redos = await run("regex", "a".repeat(40) + "!", "(a+)+$");
assert.equal(redos.matches.length, 0);
assert.ok(performance.now() - t0 < 50, "ReDoS pattern should stay linear-time");

// 10: Hash & HMAC (cross-checked against OpenSSL)
const hash = await run("hash", "dee.ink", "secret-key");
const expectedSha256 = createHash("sha256").update("dee.ink").digest("hex");
const expectedHmac = createHmac("sha256", "secret-key").update("dee.ink").digest("hex");
assert.ok(hash.output.includes(expectedSha256));
assert.ok(hash.output.includes(expectedHmac));

// 11: JWT inspector + HS256 verification
const h64 = Buffer.from(JSON.stringify({ alg: "HS256", typ: "JWT" })).toString("base64url");
const p64 = Buffer.from(JSON.stringify({ sub: "dee", exp: 1800000000 })).toString("base64url");
const sig = createHmac("sha256", "topsecret").update(`${h64}.${p64}`).digest("base64url");
const jwtValid = await run("jwt", `Bearer ${h64}.${p64}.${sig}`, "1797700000\ntopsecret");
assert.match(jwtValid.title, /Signature valid/i);
const jwtBad = await run("jwt", `${h64}.${p64}.${sig}`, "1797700000\nwrong");
assert.match(jwtBad.notes.join("\n"), /INVALID/i);

// 12: Cron parser + leap year jump-ahead
const cron = await run("cron", "0 0 29 2 *", "1767225600");
assert.match(cron.output, /2028-02-29 00:00 UTC/);
assert.match(cron.output, /2032-02-29 00:00 UTC/);

// 13: Markdown to HTML + XSS check
const md = await run("md", "# Title\n\n[bad](javascript:alert(1))", "html");
assert.match(md.output, /<h1 id="title">Title<\/h1>/);
assert.ok(!md.output.includes("javascript:"));
assert.ok(md.notes.some(n => /javascript/i.test(n)));

// 14: OKLCH color converter + 11-step swatches
const color = await run("color", "#2555A0", "ink");
assert.equal(color.swatches.length, 11);
assert.match(color.output, /--ink-50:/);
assert.match(color.output, /--ink-950:/);

// 15: Data format converter (YAML -> JSON, JSON -> CSV)
const yamlToJson = await run("fmt", "name: dee.ink\ncount: 16\n", "json");
assert.equal(JSON.parse(yamlToJson.output).count, 16);
const jsonToCsv = await run("fmt", '[{"a":1,"b":"hi, there"}]', "csv");
assert.match(jsonToCsv.output, /"hi, there"/);

// 16: SQL formatter & linter
const sql = await run("sql", "delete from sessions; select * from users where name like '%a'", "format");
assert.match(sql.output, /DELETE FROM/);
assert.ok(sql.notes.some(n => /WHERE/i.test(n)));
assert.ok(sql.notes.some(n => /SELECT \*/i.test(n)));

// Shared guards
await assert.rejects(run("css", "x".repeat(262145)), /256 KB/);
await assert.rejects(run("diff", "a", "x".repeat(262145)), /256 KB/);
await assert.rejects(run("qr", "x".repeat(5000)));
await assert.rejects(run("missing", "a"), /Unknown/);
console.log("All 16 Rust WASM engines, modes, edge cases, and input limits passed.");
