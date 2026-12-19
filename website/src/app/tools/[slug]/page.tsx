import { notFound } from "next/navigation";
import { ArrowLeft, ArrowRight } from "lucide-react";
import Builder from "../../Builder";
import { Schema, domain, links, metadataFor, creator } from "../../seo";
import { ids, tools, type Tool } from "../catalog";
import guides from "../guides.json";
import Toolbox from "../Toolbox";

type Props = { params: Promise<{ slug: string }> };
export const dynamicParams = false;
export function generateStaticParams() {
  return ids.map((id) => ({ slug: guides[id].slug }));
}
async function resolveTool({ params }: Props) {
  const { slug } = await params;
  return ids.find((id) => guides[id].slug === slug) ?? notFound();
}
export async function generateMetadata(props: Props) {
  return metadataFor(await resolveTool(props));
}
export default async function Page(props: Props) {
  const id = await resolveTool(props);
  const guide = guides[id],
    url = domain + links[id];
  return (
    <main>
      <Schema
        graph={[
          {
            "@type": "WebApplication",
            name: guide.title,
            url,
            description: guide.description,
            creator,
            applicationCategory: "DeveloperApplication",
            operatingSystem: "Any",
            browserRequirements: "JavaScript and WebAssembly",
            offers: { "@type": "Offer", price: "0", priceCurrency: "USD" },
            isPartOf: { "@id": domain + "/#website" },
          },
          {
            "@type": "BreadcrumbList",
            itemListElement: [
              { "@type": "ListItem", position: 1, name: "Browser tools", item: domain + "/" },
              { "@type": "ListItem", position: 2, name: tools[id].name, item: url },
            ],
          },
        ]}
      />
      <nav className="tool-nav spread">
        <a className="brand" href="/">
          <Builder small />
          dee.ink
        </a>
        <a href="/">
          <ArrowLeft />
          All tools
        </a>
      </nav>
      <Toolbox tool={id} />
      <section className="guide">
        <h2>{guide.question}</h2>
        <p>{guide.answer}</p>
        <p>{guide.example}</p>
        <nav aria-label="Related tools">
          {(guide.related as Tool[]).map((key) => (
            <a key={key} href={links[key]}>
              {tools[key].name} <ArrowRight />
            </a>
          ))}
        </nav>
      </section>
    </main>
  );
}
