import type { Metadata } from "next";
import guides from "./tools/guides.json";
import { ids, type Tool } from "./tools/catalog";

export const domain = "https://dee.ink";
export const links = Object.fromEntries(ids.map((id) => [id, "/tools/" + guides[id].slug])) as Record<Tool, string>;
export const creator = {
  "@type": "Person",
  "@id": "https://www.wikidata.org/entity/Q138828544",
  name: "Dee Kargaev",
  alternateName: ["Dmitry Kargaev", "Dmitrii Kargaev", "Deeflect"],
  url: "https://www.deeflect.com",
  sameAs: [
    "https://github.com/deeflect",
    "https://x.com/deeflectcom",
    "https://orcid.org/0009-0001-4788-2675",
    "https://www.linkedin.com/in/dkargaev",
  ],
};
export const site = {
  "@type": "WebSite",
  "@id": domain + "/#website",
  url: domain + "/",
  name: "dee.ink",
  publisher: creator,
  inLanguage: "en",
};
export const description =
  "45 free browser tools for design, files, data and code. Check color contrast, compress PNGs, compare JSON and more. Your input stays on your device.";
export function metadataFor(id?: Tool): Metadata {
  const url = id ? links[id] : "/";
  const title = id ? guides[id].title + " | dee.ink" : "dee.ink | 45 free browser tools for design and code";
  const summary = id ? guides[id].description : description;
  const image = "/cards/" + (id ? guides[id].slug : "home") + ".png";
  return {
    title,
    description: summary,
    alternates: { canonical: url, types: { "text/markdown": id ? url + ".md" : "/index.md" } },
    openGraph: {
      title,
      description: summary,
      url,
      siteName: "dee.ink",
      type: "website",
      images: [{ url: image, width: 1200, height: 630, alt: title }],
    },
    twitter: { title, description: summary, card: "summary_large_image", creator: "@deeflectcom", images: [image] },
  };
}
export function Schema({ graph }: { graph: object[] }) {
  return (
    <script
      type="application/ld+json"
      dangerouslySetInnerHTML={{
        __html: JSON.stringify({ "@context": "https://schema.org", "@graph": [site, ...graph] }).replace(
          /</g,
          "\\u003c",
        ),
      }}
    />
  );
}
