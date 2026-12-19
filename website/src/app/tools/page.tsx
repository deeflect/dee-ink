import type { Metadata } from "next";
import Toolbox from "./Toolbox";
import "./tools.css";

const title = "40 free browser tools | dee.ink";
const description = "Compare JSON, compress PNGs, inspect PDFs and fonts, check contrast, create QR codes and more. Your input stays in your browser.";
export const metadata: Metadata = {
  title, description, alternates: { canonical: "/tools" },
  openGraph: { title, description, url: "/tools" },
  twitter: { title, description, card: "summary" },
};

export default function ToolsPage() {
  return <Toolbox />;
}
