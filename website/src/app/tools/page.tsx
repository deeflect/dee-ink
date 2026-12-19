import type { Metadata } from "next";
import Toolbox from "./Toolbox";
import "./tools.css";

const title = "Free Rust WebAssembly browser tools | dee.ink";
const description = "16 fast local Rust WebAssembly tools: contrast, OKLCH palettes, SVG, QR, meta, URL, CSS, JSON, YAML/TOML/CSV, diff, ReDoS-safe regex, Markdown, SQL, hash/HMAC, JWT, and cron. Your input stays in your browser.";
export const metadata: Metadata = {
  title, description, alternates: { canonical: "/tools" },
  openGraph: { title, description, url: "/tools" },
  twitter: { title, description, card: "summary" },
};

export default function ToolsPage() {
  return <Toolbox />;
}
