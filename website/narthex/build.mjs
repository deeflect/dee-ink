import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { convert } from "./engine.mjs";

const corpus = readFileSync("out/llms-full.txt");
if (!corpus.length || corpus.length > 2 * 1024 * 1024 || !corpus.equals(readFileSync("public/llms-full.txt"))) {
  throw new Error("Expected the same non-empty llms-full.txt (up to 2 MiB) in public and out");
}

for (const file of readdirSync("out", { recursive: true })) {
  if (!file.endsWith(".html") || /^(?:404|500|google[\da-f]+)\.html$/.test(file)) continue;
  const path = file.slice(0, -5);
  const url = new URL("/" + path.replace(/(^|\/)index$/, ""), "https://dee.ink").href;
  // The interactive fields contain samples, not the guide. Keep the title and related links.
  const html = readFileSync(path === "tools" ? "out/index.html" : "out/" + file, "utf8")
    .replace(/<div class="search">[\s\S]*?<\/header>/, "</header>")
    .replace(/<div class="letters"[^>]*>[\s\S]*?<\/div>/, "")
    .replace(/<span class="count">\d+<\/span>/g, "")
    .replace(/<section class="bench">[\s\S]*?(<h1>.*?<\/h1>)[\s\S]*?<\/section>/, "$1")
    .replace(/<nav aria-label="Related tools">([\s\S]*?)<\/nav>/, "<h2>Related tools</h2><div>$1</div>")
    .replaceAll("</a>", "</a><br>");
  const page = convert(Buffer.from(html), url);
  if (page.limited || !page.markdown.trim()) throw new Error("Failed to convert " + file);
  const metadata = {
    title: page.title,
    description: page.description,
    image: page.image,
    url: page.canonical || url,
  };
  const markdown = [
    "---",
    ...Object.entries(metadata)
      .filter(([, value]) => value)
      .map(([key, value]) => key + ": " + JSON.stringify(value)),
    "agent:",
    '  endpoint: "https://dee.ink/.well-known/search?q={query}"',
    "  method: GET",
    "---",
    "",
    page.markdown.trim(),
    "",
  ].join("\n");
  writeFileSync("out/" + path + ".md", markdown);
}
