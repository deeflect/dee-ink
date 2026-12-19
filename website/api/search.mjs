import { readFileSync } from "node:fs";
import { search } from "../narthex/engine.mjs";

const corpus = readFileSync(new URL("../public/llms-full.txt", import.meta.url));

export default function handler(req, res) {
  res.setHeader("Content-Type", "text/markdown; charset=utf-8");
  res.setHeader("X-Robots-Tag", "noindex");
  res.setHeader("X-Content-Type-Options", "nosniff");
  res.setHeader("Accept-Query", "q");
  if (req.method !== "GET" && req.method !== "HEAD") {
    res.setHeader("Allow", "GET, HEAD");
    res.statusCode = 405;
    return res.end();
  }
  const query = new URL(req.url, "https://dee.ink").searchParams.get("q")?.trim();
  if (!query) return res.end('# Search results for: ""\n\nPass `?q=<query>` to search this site.\n');
  if (query.length > 2048) {
    res.statusCode = 400;
    return res.end("Query exceeds 2048 characters.\n");
  }
  res.end(search(corpus, query));
}
