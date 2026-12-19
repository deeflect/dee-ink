import { links } from "../seo";
export const metadata = { title: "Browser tools | dee.ink", alternates: { canonical: "/" } };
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
