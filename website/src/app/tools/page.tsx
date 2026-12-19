import type { Metadata } from "next";
import Toolbox from "./Toolbox";
import "./tools.css";

const title = "Free browser tools for websites | dee.ink";
const description = "Check contrast, optimize SVGs, create QR codes, inspect URLs, and review CSS and meta tags. Your input stays in your browser.";
export const metadata: Metadata = {
  title, description, alternates: { canonical: "/tools" },
  openGraph: { title, description, url: "/tools" },
  twitter: { title, description, card: "summary" },
};

export default function ToolsPage() {
  return <Toolbox />;
}
