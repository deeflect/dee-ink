import { links, metadataFor } from "../seo";
// Legacy hash links land here before redirecting home, so share previews use the home card.
export const metadata = metadataFor();
export default function Legacy() {
  return (
    <main>
      <a href="/">All tools</a>
      <script
        dangerouslySetInnerHTML={{
          __html:
            "const paths=" +
            JSON.stringify(links) +
            ';const id=location.hash.slice(1);location.replace(Object.hasOwn(paths,id)?paths[id]:"/");',
        }}
      />
    </main>
  );
}
