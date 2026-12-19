import assert from "node:assert/strict";
import { convert, search } from "../narthex/engine.mjs";
import handler from "../api/search.mjs";

const page = convert(Buffer.from('<main><h1>Tools</h1><a href="/tools/png">PNG</a></main><script>ignore()</script>'), "https://dee.ink/");
assert.match(page.markdown, /# Tools/);
assert.match(page.markdown, /\[PNG\]\(https:\/\/dee\.ink\/tools\/png\)/);
assert.doesNotMatch(page.markdown, /ignore/);

const corpus = Buffer.from("## JSON\nSource: https://dee.ink/tools/json\n\n## PNG\nSource: https://dee.ink/tools/png\nCompress images.");
assert.match(search(corpus, "compress images"), /\n\n- \[PNG\]\(https:\/\/dee\.ink\/tools\/png\)/);

function request(q) {
  const headers = new Headers();
  const response = {
    statusCode: 200,
    setHeader: (name, value) => headers.set(name, value),
    end: body => { response.body = body; },
  };
  handler({ method: "GET", url: "/.well-known/search?q=" + encodeURIComponent(q) }, response);
  assert.match(headers.get("Content-Type"), /^text\/markdown/);
  assert.equal(headers.get("X-Robots-Tag"), "noindex");
  return response;
}
assert.match(request("png").body, /\(https:\/\/dee\.ink\/tools\/[^)]+\)/);
assert.match(request("").body, /Pass .*\?q=/);
assert.equal(request("a".repeat(2049)).statusCode, 400);
