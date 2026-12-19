import Directory from "./Directory";
import { ids, tools } from "./tools/catalog";
import { Schema, domain, metadataFor, links, description } from "./seo";

export const metadata = metadataFor();
export default function Home() {
  return (
    <>
      <Schema
        graph={[
          {
            "@type": "CollectionPage",
            url: domain + "/",
            name: "dee.ink",
            description,
            isPartOf: { "@id": domain + "/#website" },
            mainEntity: {
              "@type": "ItemList",
              numberOfItems: ids.length,
              itemListElement: ids.map((id, i) => ({
                "@type": "ListItem",
                position: i + 1,
                name: tools[id].name,
                url: domain + links[id],
              })),
            },
          },
        ]}
      />
      <Directory links={links} />
      <script
        defer
        src="https://tail.deeflect.com/script.js"
        data-website-id="bad7bc40-9b1e-4079-a592-9e933528a975"
        data-domains="dee.ink,www.dee.ink"
      />
    </>
  );
}
