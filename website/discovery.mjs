import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import sharp from "sharp";

const read = (name) => JSON.parse(readFileSync("src/app/tools/" + name + ".json"));
const catalog = read("catalog"),
  guides = read("guides");
const base = "https://dee.ink";
const pages = Object.entries(catalog).map(([id, t]) => ({
  ...guides[id],
  name: t.name,
  group: t.group,
  url: base + "/tools/" + guides[id].slug,
}));
const home = {
  name: "dee.ink",
  slug: "home",
  title: pages.length + " free browser tools",
  url: base + "/",
  description: "Tools for design, files, media, data and code by Dee Kargaev. Inputs stay in your browser.",
};
const all = [home, ...pages];
const list = pages.map((g) => "- [" + g.title + "](" + g.url + "): " + g.description).join("\n");
const header = "# dee.ink\n\n> " + home.description + "\n\n## Browser tools\n\n";
writeFileSync(
  "public/llms.txt",
  header +
    list +
    "\n\n## Resources\n\n- [Full guide](" +
    base +
    "/llms-full.txt)\n- [Search](" +
    base +
    "/.well-known/search?q=png)\n",
);
writeFileSync(
  "public/llms-full.txt",
  all
    .map((g) =>
      ["## " + g.title, "Source: " + g.url, "", g.description, g.question, g.answer, g.example]
        .filter((s) => s !== undefined)
        .join("\n"),
    )
    .join("\n\n") + "\n",
);
const xml = (s) => s.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
writeFileSync(
  "public/sitemap.xml",
  '<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n' +
    all.map((g) => "  <url><loc>" + g.url + "</loc></url>").join("\n") +
    "\n</urlset>\n",
);
writeFileSync(
  "public/rss.xml",
  '<?xml version="1.0" encoding="UTF-8"?>\n<rss version="2.0"><channel><title>dee.ink</title><link>' +
    base +
    "/</link><description>" +
    home.description +
    "</description>\n" +
    pages
      .map(
        (g) =>
          "<item><title>" +
          xml(g.title) +
          "</title><link>" +
          g.url +
          "</link><guid>" +
          g.url +
          "</guid><description>" +
          xml(g.description) +
          "</description></item>",
      )
      .join("\n") +
    "\n</channel></rss>\n",
);
mkdirSync("public/cards", { recursive: true });
const avatar = readFileSync("public/builder/builder.png").toString("base64");
for (const g of all) {
  const lines = [""];
  for (const word of g.title.split(" ")) {
    if (lines.at(-1).length + word.length > 23) lines.push("");
    lines[lines.length - 1] = (lines.at(-1) + " " + word).trim();
  }
  const svg =
    '<svg width="1200" height="630" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><rect width="1200" height="630" fill="#fbfbfb"/><image x="74" y="64" width="90" height="108" xlink:href="data:image/png;base64,' +
    avatar +
    '"/><g fill="#161616" font-family="Inter,Arial,sans-serif" font-weight="500"><text x="188" y="140" font-size="46">dee.ink</text>' +
    lines
      .map((line, i) => '<text font-size="76" x="72" y="' + (298 + i * 91) + '">' + xml(line) + "</text>")
      .join("") +
    '<text x="76" y="562" font-size="32" fill="#5c5c5c">' +
    xml(g.group || "Design, files, data and code") +
    "</text></g></svg>";
  await sharp(Buffer.from(svg))
    .png()
    .toFile("public/cards/" + g.slug + ".png");
}
