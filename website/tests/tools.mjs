import { readFile } from "node:fs/promises";
import { strict as assert } from "node:assert";
import { runInNewContext } from "node:vm";

const file = new URL("../public/wasm/tools.js", import.meta.url);
let response;
const self = { postMessage: value => { response = value; } };
const worker = {
  self, TextEncoder, TextDecoder, WebAssembly, Blob, atob, Intl, fetch: async path => new Response(await readFile(new URL(path, file))),
};
runInNewContext(await readFile(file, "utf8"), worker);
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
assert.equal(Object.keys(catalog).length, 45);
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
assert.equal((await run("cron", "* * * * *")).output.split("\n").length, 10);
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
import { createHash, createHmac } from "node:crypto";
const jsonMin = await run("format-json", '{"b": 2, "a": 1}', "minify");
assert.equal(jsonMin.output, '{"b":2,"a":1}');
const jsonSort = await run("format-json", '{"b":2,"a":1}', "sort");
assert.ok(jsonSort.output.indexOf('"a"') < jsonSort.output.indexOf('"b"'));
await assert.rejects(run("format-json", '{"a": }', "pretty"), /Line 1/);

// 8: Diff engine (Myers)
const diff = await run("patch", "a\nb\nc\n", "a\nB\nc\nd\n");
assert.equal(diff.stats.added, 2);
assert.equal(diff.stats.removed, 1);
assert.match(diff.output, /\+B/);
assert.ok(diff.lines.some(l => l.op === "add" && l.text === "d"));

// 9: Regex (ReDoS-safe Thompson NFA)
const regex = await run("regex", "/#(\\d+)|@(\\w+)/", "Order #1042 @dee");
assert.equal(regex.matches.length, 2);
assert.equal(regex.matches[0].text, "#1042");
assert.equal(regex.matches[0].groups[0], "1042");
const t0 = performance.now();
const redos = await run("regex", "(a+)+$", "a".repeat(40) + "!");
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
const jwtValid = await run("jwt", `Bearer ${h64}.${p64}.${sig}`, "topsecret");
assert.match(jwtValid.title, /Signature valid/i);
const jwtBad = await run("jwt", `${h64}.${p64}.${sig}`, "wrong");
assert.match(jwtBad.notes.join("\n"), /INVALID/i);
// An all-digit secret is still a secret, not a timestamp.
const digitSig = createHmac("sha256", "123456").update(`${h64}.${p64}`).digest("base64url");
assert.match((await run("jwt", `${h64}.${p64}.${digitSig}`, "123456")).title, /Signature valid/);
assert.match((await run("jwt", `${h64}.${p64}.${digitSig}`, "1234567")).title, /Signature INVALID/);
const toolbox = await readFile(new URL("../src/app/tools/Toolbox.tsx", import.meta.url), "utf8");
assert.doesNotMatch(toolbox, /className="result" aria-live/, "live region must not wrap the whole output");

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

// Audit inputs that crashed or hung the suite engines now fail fast with a readable message.
const timed = async (tool, input, extra, pattern) => {
  const started = performance.now();
  await assert.rejects(run(tool, input, extra), pattern);
  assert.ok(performance.now() - started < 2000, tool);
};
assert.doesNotMatch((await run("md", "| a |\n| : |", "html")).output, /<table/);
await timed("fmt", "a.".repeat(5000) + "b = 1", "json", /nesting depth/);
await timed("regex", "/(?:(?:(?:(?:){200}){200}){200}){200}/", "aaaa", /repeats too much/);
await timed("sql", "(SELECT ".repeat(15000) + "1" + ")".repeat(15000), "format", /nest more than 64/);
await timed("color", "oklch(0.5 0.1 1e308turn)", "ink", /Non-finite hue/);

// Second audit pass: unclosed markers, long flows, sparse tables, long strings and script in SVG.
const fast = async (tool, input, extra) => {
  const started = performance.now();
  const result = await run(tool, input, extra);
  assert.ok(performance.now() - started < 2000, tool + " " + input.slice(0, 12));
  return result;
};
for (const unit of ["[", "__a ", "a *b", "![a]("]) assert.ok((await fast("md", unit.repeat(250000 / unit.length), "html")).output);
const unsafeLinks = await run("md", "[f](file:///etc/passwd) [b](blob:https://dee.ink/1) [ok](https://dee.ink)", "html");
assert.doesNotMatch(unsafeLinks.output, /file:|blob:/);
assert.match(unsafeLinks.output, /href="https:\/\/dee.ink"/);
assert.equal((await fast("fmt", "a: [\n" + "1,\n".repeat(80000) + "1]\n", "json")).output.match(/1/g).length, 80001);
await timed("fmt", "[" + Array.from({ length: 15000 }, (_, i) => `{"k${i}":1}`).join(",") + "]", "csv", /limit/);
await timed("fmt", Array.from({ length: 300 }, (_, i) => " ".repeat(i * 2) + "- a:").join("\n") + " 1\n", "json", /depth/);
assert.match((await fast("fmt", JSON.stringify({ a: "xé".repeat(80000) }), "yaml")).output, /^a: xéxé/);
assert.equal((await fast("fmt", "a,b\n" + '"long quoted cell, with comma",1\n'.repeat(7000), "json")).title, "CSV → JSON · 7000 rows · 2 columns");
const hostileSvg = await run("svg", '<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"><script>alert(1)</script>' +
  '<defs><path id="p" d="M0 0L5 5"/></defs><use href="#p"/><a href="javascript:alert(2)"><rect width="4" height="4" onclick="alert(3)"/></a></svg>');
assert.doesNotMatch(hostileSvg.output, /script|onload|onclick|javascript/i);
assert.match(hostileSvg.output, /href="#p"/);
assert.deepEqual([...hostileSvg.notes], ["Removed 1 script, 2 event handlers, and 1 unsafe link."]);
await assert.rejects(run("svg", '<svg xmlns="http://www.w3.org/2000/svg"><set attributeName="href" to="javascript:alert(1)"/></svg>'), /scripts/);

// SVG cleaning parses the markup: text and ordinary links pass, only parsed elements and attributes are cut.
const svgNs = '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">';
const cleanSvg = async body => {
  const result = await run("svg", svgNs + body + "</svg>");
  assert.equal(worker.inertSvg(result.output).output, result.output);
  return result;
};
for (const label of ["Turn on = off", "Set one = 1", "Never use javascript: links"]) {
  const result = await cleanSvg(`<text x="1" y="9">${label}</text>`);
  assert.ok(result.output.includes(`>${label}</text></svg>`), label);
  assert.deepEqual([...result.notes], [], label);
}
const keptLinks = await cleanSvg('<desc>javascript: is text here</desc><a href="https://example.com/online=1?onclick=2"><image href="photo.jpg" width="4" height="4"/></a>' +
  '<image href="data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22/%3E" width="4" height="4"/>');
assert.match(keptLinks.output, /href="https:\/\/example.com\/online=1\?onclick=2"/);
assert.match(keptLinks.output, /href="photo.jpg"/);
assert.match(keptLinks.output, /href="data:image\/svg\+xml,/);
assert.deepEqual([...keptLinks.notes], []);
const figma = '<svg width="24" height="24" viewBox="0 0 24 24" fill="none" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">' +
  '<g clip-path="url(#clip0_1_2)" filter="url(#f)"><path fill-rule="evenodd" clip-rule="evenodd" d="M12 2a10 10 0 1 1 0 20 10 10 0 0 1 0-20Z" fill="url(#paint0_linear)"/>' +
  '<rect x="4" y="4" width="16" height="16" rx="3" fill="url(#pattern0)"/><text x="2" y="22" font-family="Inter" font-size="4">Q&amp;A &lt;one = 1&gt;</text></g>' +
  '<defs><filter id="f" x="0" y="0" width="24" height="24" filterUnits="userSpaceOnUse"><feGaussianBlur stdDeviation="1"/></filter>' +
  '<pattern id="pattern0" patternContentUnits="objectBoundingBox" width="1" height="1"><use xlink:href="#image0" transform="scale(0.01)"/></pattern>' +
  '<linearGradient id="paint0_linear" x1="2" y1="2" x2="22" y2="22" gradientUnits="userSpaceOnUse"><stop stop-color="#FF5C00"/><stop offset="1" stop-color="#7000FF" stop-opacity="0.5"/></linearGradient>' +
  '<clipPath id="clip0_1_2"><rect width="24" height="24" fill="white"/></clipPath>' +
  '<image id="image0" width="100" height="100" xlink:href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="/></defs></svg>';
assert.equal(worker.inertSvg(figma).output, figma);
assert.equal(worker.inertSvg(figma).notes.length, 0);
assert.equal((await run("svg", figma)).notes.length, 0);
const cleaned = async (input, note) => {
  const result = await run("svg", input);
  assert.doesNotMatch(result.output, /script|onload|alert|data:image\/svg/i, input);
  assert.deepEqual([...result.notes], [note], input);
};
await cleaned(svgNs + '<a href="JaVa\nScRiPt:alert(1)"><rect width="4" height="4"/></a></svg>', "Removed 1 unsafe link.");
await cleaned(svgNs + '<a xlink:href="&#106;avascript:alert(1)"><rect width="4" height="4"/></a></svg>', "Removed 1 unsafe link.");
await cleaned(svgNs + '<a href=" &#x09;vbscript:alert(1)"><rect width="4" height="4"/></a></svg>', "Removed 1 unsafe link.");
await cleaned('<svg xmlns="http://www.w3.org/2000/svg" onload=alert(1)><rect width="4" height="4"/></svg>', "Removed 1 event handler.");
await cleaned(svgNs + '<use href="data:image/svg+xml,%3Csvg id=%22x%22 xmlns=%22http://www.w3.org/2000/svg%22/%3E#x"/></svg>', "Removed 1 unsafe link.");
await cleaned(svgNs + '<svg><script>alert(1)</script><svg><script href="x.js"/></svg><rect width="4" height="4"/></svg></svg>', "Removed 2 scripts.");
assert.deepEqual([...worker.inertSvg(svgNs + '<foreignObject><div onclick="alert(1)">x</div></foreignObject><rect width="4"/></svg>').notes], ["Removed 1 embedded object."]);
await assert.rejects(run("svg", svgNs + '<animate attributeName="href" values="#a;javascript:alert(1)"/></svg>'), /scripts/);
await assert.rejects(run("svg", svgNs + '<set attributeName="xlink:href" to="JAVASCRIPT:alert(1)"/></svg>'), /scripts/);
await assert.rejects(run("svg", svgNs + '<title><![CDATA[><img src=x onerror=alert(1)>]]></title></svg>'), /scripts/);
for (const broken of ["<svg><g><rect></svg>", "<svg><rect width=4/></svg>", '<svg><a href="&js;"/></svg>', "<svg/><svg/>", "<svg>"]) {
  assert.throws(() => worker.inertSvg(broken), /well-formed/, broken);
}
await assert.rejects(run("svg", "<svg><g><rect></svg>"), /well-formed/);

console.log("45 examples, custom inputs, output round trips, file limits and error recovery passed.");
