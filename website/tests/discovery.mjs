import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
const guides = JSON.parse(readFileSync("src/app/tools/guides.json"));
const read = (path) => readFileSync("out/" + path, "utf8");
const sitemap = read("sitemap.xml");
const slugs = Object.values(guides).map((g) => g.slug);
assert.equal(new Set(slugs).size, slugs.length);
assert.equal(sitemap.match(/<loc>/g).length, slugs.length + 1);
const home = read("index.md"),
  llms = read("llms.txt");
assert(!home.includes("All toolsAll tools"));
for (const guide of Object.values(guides)) {
  const path = "tools/" + guide.slug,
    url = "https://dee.ink/" + path;
  const html = read(path + ".html"),
    md = read(path + ".md");
  for (const source of [home, llms, sitemap]) assert(source.includes(url), url);
  assert(html.includes('rel="canonical" href="' + url + '"'), path);
  assert(html.includes('type="text/markdown" href="' + url + '.md"'), path);
  const graph = JSON.parse(html.match(/<script type="application\/ld\+json">(.*?)<\/script>/)[1])["@graph"];
  assert(
    graph.some((item) => item["@type"] === "WebApplication" && item.url === url),
    path,
  );
  assert(md.includes("## " + guide.question) && !md.includes("Reset example"), path);
  for (const id of guide.related) assert(md.includes("/tools/" + guides[id].slug + ")"), path);
  assert(readFileSync("out/cards/" + guide.slug + ".png").length > 1000);
}
assert(read("tools.html").includes('property="og:image" content="https://dee.ink/cards/home.png"'), "tools og:image");
console.log("Discovery checks passed for " + slugs.length + " tools.");
