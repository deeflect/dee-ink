"use client";

import { useEffect, useRef, useState } from "react";
import {
  ArrowLeftRight, ArrowUpRight, Braces, Check, Clock, Contrast, Copy, Database,
  Download, FileJson, FileText, GitCompareArrows, Hash, KeyRound, Link as LinkIcon,
  Menu, Palette, PenTool, QrCode, Regex, Repeat, ScanText, Search, X,
} from "lucide-react";

type ModeOption = { id: string; label: string };
type ToolDef = {
  name: string;
  group: "Design & Web" | "Data & Code" | "Security & Time";
  keywords: string;
  icon: typeof Contrast;
  label: string;
  sample: string;
  extraSample?: string;
  extraLabel?: string;
  extraPlaceholder?: string;
  extraMultiline?: boolean;
  modes?: ModeOption[];
  copyLabel?: string;
  rows?: number;
};

const tools = {
  apca: {
    name: "Color contrast", group: "Design & Web", keywords: "wcag apca accessibility hex",
    icon: Contrast, label: "Text", sample: "#2555A0", extraSample: "#E8EEF7",
  },
  color: {
    name: "OKLCH & palette", group: "Design & Web", keywords: "oklch hsl rgb hex tailwind scale css variables",
    icon: Palette, label: "CSS color (Hex, RGB, HSL, OKLCH)", sample: "#2555A0",
    extraLabel: "CSS variable prefix", extraSample: "ink", extraPlaceholder: "brand",
    copyLabel: "Copy CSS variables", rows: 2,
  },
  svg: {
    name: "Optimize SVG", group: "Design & Web", keywords: "vector minify clean",
    icon: PenTool, label: "SVG code", copyLabel: "Copy SVG",
    sample: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 80 80">\n  <rect x="8" y="8" width="64" height="64" fill="#2555a0" />\n</svg>',
  },
  qr: {
    name: "Make a QR code", group: "Design & Web", keywords: "barcode link svg",
    icon: QrCode, label: "Text or link", sample: "https://dee.ink/", copyLabel: "Copy SVG", rows: 3,
  },
  meta: {
    name: "Check meta tags", group: "Design & Web", keywords: "seo opengraph og twitter html head",
    icon: ScanText, label: "Page HTML",
    sample: '<title>Field notes from the coast</title>\n<meta name="description" content="A guide to California tide pools.">',
  },
  url: {
    name: "Inspect a URL", group: "Design & Web", keywords: "utm tracking query clean punycode",
    icon: LinkIcon, label: "Website URL", copyLabel: "Copy clean URL", rows: 3,
    sample: "https://example.org/notes?utm_source=newsletter&lang=en",
  },
  css: {
    name: "Check CSS", group: "Design & Web", keywords: "lint minify stylesheet",
    icon: Braces, label: "CSS", copyLabel: "Copy minified CSS",
    sample: ".button {\n  color: blue;\n  color: #2555a0;\n  padding: 8px 16px;\n}",
  },
  json: {
    name: "Format JSON", group: "Data & Code", keywords: "validate minify sort keys pretty parser",
    icon: FileJson, label: "JSON", copyLabel: "Copy JSON",
    modes: [{ id: "pretty", label: "Pretty" }, { id: "minify", label: "Minify" }, { id: "sort", label: "Sort keys" }],
    extraSample: "pretty",
    sample: '{"project":"dee.ink","engines":["rust","wasm"],"fast":true,"count":16}',
  },
  fmt: {
    name: "Convert YAML/TOML/CSV", group: "Data & Code", keywords: "json yaml toml csv transform data",
    icon: Repeat, label: "JSON, YAML, TOML, or CSV", copyLabel: "Copy output",
    modes: [
      { id: "json", label: "To JSON" },
      { id: "yaml", label: "To YAML" },
      { id: "toml", label: "To TOML" },
      { id: "csv", label: "To CSV" },
    ],
    extraSample: "json",
    sample: "name: dee.ink\nruntime: rust-wasm\ntools:\n  - json\n  - diff\n  - regex\n",
  },
  diff: {
    name: "Diff text", group: "Data & Code", keywords: "compare patch myers unified",
    icon: GitCompareArrows, label: "Original", extraLabel: "Modified", extraMultiline: true,
    copyLabel: "Copy unified diff",
    sample: "const port = 3000;\nconst host = \"127.0.0.1\";\nconsole.log(\"starting\");\n",
    extraSample: "const port = 8080;\nconst host = \"127.0.0.1\";\nconst workers = 4;\nconsole.log(\"starting\");\n",
  },
  regex: {
    name: "Test regex", group: "Data & Code", keywords: "nfa redos safe match capture explain",
    icon: Regex, label: "Test text", extraLabel: "Pattern (ReDoS-safe Thompson NFA)",
    extraSample: "/#(\\d+)|@(\\w+)/", extraPlaceholder: "/pattern/im",
    copyLabel: "Copy matches", rows: 5,
    sample: "Order #1042 shipped to @dee on 2026-12-19.\nBackup #2088 queued for @ink.",
  },
  md: {
    name: "Markdown to HTML", group: "Data & Code", keywords: "gfm toc readability sanitize xss",
    icon: FileText, label: "Markdown", copyLabel: "Copy output",
    modes: [{ id: "html", label: "HTML" }, { id: "toc", label: "TOC" }],
    extraSample: "html",
    sample: "# Release notes\n\nCompiled locally in **Rust** WebAssembly.\n\n- [x] Zero server calls\n- [x] Instant preview\n",
  },
  sql: {
    name: "Format & lint SQL", group: "Data & Code", keywords: "postgres sqlite mysql query minify index",
    icon: Database, label: "SQL query", copyLabel: "Copy SQL",
    modes: [{ id: "format", label: "Format" }, { id: "minify", label: "Minify" }],
    extraSample: "format",
    sample: "select u.id, u.email, count(o.id) as orders from users u left join orders o on o.user_id = u.id where u.active = true group by u.id, u.email order by orders desc limit 20;",
  },
  hash: {
    name: "Hash & HMAC", group: "Security & Time", keywords: "sha256 sha512 sha1 md5 crc32 base64 entropy",
    icon: Hash, label: "Input text", extraLabel: "Optional HMAC secret",
    extraSample: "", extraPlaceholder: "Leave blank to skip HMAC",
    copyLabel: "Copy digests", rows: 4,
    sample: "Small Rust tools compiled to WebAssembly.",
  },
  jwt: {
    name: "Inspect JWT", group: "Security & Time", keywords: "token bearer hs256 verify decode claims",
    icon: KeyRound, label: "JWT (or Bearer token)", extraLabel: "Optional HS256/512 secret",
    extraSample: "", extraPlaceholder: "Enter secret to verify signature",
    copyLabel: "Copy decoded JSON", rows: 4,
    sample: "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkRlZSIsImlhdCI6MTUxNjIzOTAyMn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c",
  },
  cron: {
    name: "Explain cron", group: "Security & Time", keywords: "schedule utc next runs vixie timer",
    icon: Clock, label: "Cron expression (5-field or @macro)", copyLabel: "Copy next 10 runs", rows: 2,
    sample: "*/15 9-17 * * MON-FRI",
  },
} satisfies Record<string, ToolDef>;

type Tool = keyof typeof tools;
const ids = Object.keys(tools) as Tool[];
const groups: ToolDef["group"][] = ["Design & Web", "Data & Code", "Security & Time"];
const defaults = Object.fromEntries(ids.map(id => [id, tools[id].sample])) as Record<Tool, string>;
const extraDefaults = Object.fromEntries(
  ids.map(id => [id, "extraSample" in tools[id] ? tools[id].extraSample : ""]),
) as Record<Tool, string>;

type Swatch = { label: string; hex: string; oklch: string; on_light: number; on_dark: number };
type DiffLine = { op: "eq" | "add" | "del"; old_line: number | null; new_line: number | null; text: string };
type RegexMatch = { start: number; end: number; text: string; groups: string[] };
type Result = {
  ratio?: number; normal?: boolean; large?: boolean; aaa?: boolean;
  title?: string; description?: string; output?: string; notes?: string[];
  swatches?: Swatch[]; lines?: DiffLine[]; matches?: RegexMatch[];
};
type Reply = { id: number; result?: Result; error?: string };

function validate(tool: Tool, input: string, extra: string) {
  if (tool === "apca" && ![input, extra].every(c => /^#[a-f0-9]{6}$/i.test(c))) {
    return "Enter six hex digits, like #2555A0.";
  }
  if (tool !== "diff" && tool !== "hash" && !input.trim()) {
    return "Enter " + tools[tool].label.toLowerCase() + " to see results.";
  }
  if (tool === "regex" && !extra.trim()) return "Enter a regex pattern to match.";
  if (tool === "url" && (!URL.canParse(input) || !/^https?:\/\//i.test(input))) {
    return "Enter a full http or https URL.";
  }
  if (tool === "svg" && !/<svg[\s>]/i.test(input)) return "Paste an SVG document.";
}

function useResult(tool: Tool, input: string, extra: string) {
  const request = useRef(0);
  const engine = useRef<Worker | null>(null);
  useEffect(() => () => { engine.current?.terminate(); engine.current = null; }, []);
  const [reply, setReply] = useState<Reply>();
  const [loading, setLoading] = useState(false);
  const error = validate(tool, input, extra);
  useEffect(() => {
    setReply(undefined);
    setLoading(false);
    if (error) return;
    const id = ++request.current;
    const worker = engine.current ??= new Worker("/wasm/tools.js");
    const loadingTimer = setTimeout(() => setLoading(true), 220);
    const send = setTimeout(() => worker.postMessage({ id, tool, input, extra }), tool === "apca" ? 0 : 120);
    const timeout = setTimeout(() => fail("This took too long. Try a smaller input."), 6500);
    function stop() {
      clearTimeout(loadingTimer);
      clearTimeout(send);
      clearTimeout(timeout);
      worker.onmessage = null;
      worker.onerror = null;
    }
    function fail(err: string) {
      worker.terminate();
      engine.current = null;
      finish({ id, error: err });
    }
    function finish(value: Reply) {
      stop();
      setLoading(false);
      setReply(value);
    }
    worker.onmessage = ({ data }: MessageEvent<Reply>) => {
      if (data.id === id) finish(data);
    };
    worker.onerror = () => fail("Couldn’t load this tool. Reload to try again.");
    return stop;
  }, [tool, input, extra, error]);
  return { result: reply?.result, message: error || reply?.error || (loading ? "Working…" : "") };
}

function CopyButton({ text, label }: { text: string; label: string }) {
  const [status, setStatus] = useState("");
  useEffect(() => {
    if (!status) return;
    const timer = setTimeout(() => setStatus(""), 2000);
    return () => clearTimeout(timer);
  }, [status]);
  return <button className="copy" disabled={!text} aria-label={status || label} onClick={async () => {
    try { await navigator.clipboard.writeText(text); setStatus("Copied"); }
    catch { setStatus("Copy failed"); }
  }}>
    {status === "Copied" ? <Check /> : <Copy />}<span aria-live="polite">{status || label}</span>
  </button>;
}

function Color({ name, value, update }: { name: string; value: string; update: (s: string) => void }) {
  const valid = /^#[a-f0-9]{6}$/i.test(value);
  return <div className="color-input">
    <label htmlFor={name}>{name}</label>
    <div className="field">
      <input type="color" aria-label={name + " color picker"} value={valid ? value : "#ffffff"}
        onChange={e => update(e.target.value.toUpperCase())} />
      <input type="text" id={name} spellCheck={false} value={value} aria-invalid={!valid} autoComplete="off"
        onFocus={e => e.currentTarget.select()}
        onChange={e => {
          const entered = e.target.value.trim().toUpperCase();
          update(/^[A-F0-9]{6}$/.test(entered) ? "#" + entered : entered);
        }} />
    </div>
  </div>;
}

function ContrastReport({ result }: { result: Result }) {
  const { ratio, normal, large, aaa } = result;
  function row(title: string, pass?: boolean, enhanced?: boolean) {
    return <div className="verdict">{title}<strong>{pass ? <Check /> : <X />}{pass ? (enhanced ? "Pass AAA" : "Pass AA") : "Fail"}</strong></div>;
  }
  return <div aria-live="polite">
    <div className="ratio"><strong>{ratio + ":1"}</strong>WCAG contrast ratio</div>
    {row("Normal text", normal, aaa)}
    {row("Large text", large, normal)}
    {row("Graphics and controls", large)}
  </div>;
}

function SwatchGrid({ swatches }: { swatches: Swatch[] }) {
  const [copied, setCopied] = useState("");
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(""), 1500);
    return () => clearTimeout(t);
  }, [copied]);
  return <div className="swatches" aria-label="Tonal color scale">
    {swatches.map(s => {
      const darkText = s.on_dark >= s.on_light;
      return <button key={s.label} className="swatch"
        style={{ backgroundColor: s.hex, color: darkText ? "#111111" : "#ffffff" }}
        title={`${s.label}: ${s.hex} (${s.oklch}) — click to copy hex`}
        onClick={async () => {
          try { await navigator.clipboard.writeText(s.hex); setCopied(s.label); } catch {}
        }}>
        <span>{s.label}</span>
        <code>{copied === s.label ? "Copied" : s.hex}</code>
      </button>;
    })}
  </div>;
}

function DiffPreview({ lines }: { lines: DiffLine[] }) {
  return <div className="diff-view" role="region" aria-label="Line-by-line diff">
    {lines.map((line, i) => (
      <div key={i} className={`diff-row diff-${line.op}`}>
        <span className="diff-num">{line.old_line ?? ""}</span>
        <span className="diff-num">{line.new_line ?? ""}</span>
        <span className="diff-sig">{line.op === "add" ? "+" : line.op === "del" ? "−" : " "}</span>
        <span className="diff-text">{line.text}</span>
      </div>
    ))}
  </div>;
}

function RegexHighlight({ text, matches }: { text: string; matches: RegexMatch[] }) {
  const chars = Array.from(text);
  const parts: Array<{ text: string; hit: boolean }> = [];
  let cursor = 0;
  for (const m of matches) {
    if (m.start < cursor || m.end > chars.length) continue;
    if (m.start > cursor) parts.push({ text: chars.slice(cursor, m.start).join(""), hit: false });
    if (m.end > m.start) parts.push({ text: chars.slice(m.start, m.end).join(""), hit: true });
    cursor = m.end;
  }
  if (cursor < chars.length) parts.push({ text: chars.slice(cursor).join(""), hit: false });
  return <pre className="regex-preview" aria-label="Highlighted matches">
    {parts.map((p, i) => p.hit ? <mark key={i}>{p.text}</mark> : <span key={i}>{p.text}</span>)}
  </pre>;
}

function Output({ tool, input, result }: { tool: Tool; input: string; result: Result }) {
  const { title, description, notes, output, swatches, lines, matches } = result;
  const qr = tool === "qr";
  const file = qr || tool === "svg";
  const svg = file && output ? "data:image/svg+xml;charset=utf-8," + encodeURIComponent(output) : undefined;
  const def = tools[tool] as ToolDef;
  const action = def.copyLabel || "Copy output";
  return <section className="tool-output" aria-live="polite">
    <div className="result-head">
      <h2>{title}</h2>
      {output && <CopyButton text={output} label={action} />}
    </div>
    {description && <p>{description}</p>}
    {swatches && swatches.length > 0 && <SwatchGrid swatches={swatches} />}
    {lines && lines.length > 0 && <DiffPreview lines={lines} />}
    {matches && matches.length > 0 && <RegexHighlight text={input} matches={matches} />}
    {qr && svg && <img width="264" height="264" src={svg} alt="Generated QR code" />}
    {output && !qr && <pre>{output}</pre>}
    {svg && <a download={qr ? "qr-code.svg" : "optimized.svg"} href={svg}><Download /> Download SVG</a>}
    {notes && <ul>{notes.length ? notes.slice(0, 50).map((note, index) => <li key={index}>{note}</li>) : <li>No issues found</li>}
      {notes.length > 50 && <li>Showing 50 of {notes.length} findings</li>}</ul>}
  </section>;
}

export default function Toolbox() {
  const [tool, select] = useState<Tool>("apca");
  const [query, search] = useState("");
  const [values, setValues] = useState(defaults);
  const [extras, setExtras] = useState(extraDefaults);
  const menu = useRef<HTMLDialogElement>(null);
  const input = values[tool];
  const extra = extras[tool];
  const def = tools[tool] as ToolDef;
  const set = (value: string) => setValues(prev => ({ ...prev, [tool]: value }));
  const setExtra = (value: string) => setExtras(prev => ({ ...prev, [tool]: value }));
  const { message, result } = useResult(tool, input, extra);
  const q = query.trim().toLowerCase();
  const matches = ids.filter(id => {
    const t = tools[id];
    return t.name.toLowerCase().includes(q) || t.keywords.includes(q) || id.includes(q);
  });

  useEffect(() => {
    function sync() {
      const key = location.hash.slice(1) as Tool;
      select(ids.includes(key) ? key : "apca");
      menu.current?.close();
      search("");
    }
    sync();
    const desktop = matchMedia("(min-width: 801px)");
    const close = () => menu.current?.close();
    desktop.addEventListener("change", close);
    window.addEventListener("hashchange", sync);
    return () => {
      desktop.removeEventListener("change", close);
      window.removeEventListener("hashchange", sync);
    };
  }, []);

  const mark = <a className="ink-brand" href="/">dee.ink</a>;
  const nav = <nav aria-label="Browser tools">
    <label className="find-tool"><Search />{!query && <span>Find a tool ({ids.length})</span>}
      <input type="search" value={query} aria-label="Find a tool" onChange={e => search(e.target.value)} />
    </label>
    {groups.map(group => {
      const groupIds = matches.filter(id => tools[id].group === group);
      if (!groupIds.length) return null;
      return <div className="nav-group" key={group}>
        <span className="group-title">{group}</span>
        {groupIds.map(id => {
          const { icon: Icon, name } = tools[id];
          return <a key={id} href={"#" + id} aria-current={id === tool ? "page" : undefined}
            onClick={() => { menu.current?.close(); search(""); }}><Icon />{name}</a>;
        })}
      </div>;
    })}
    {!matches.length && <p>No tools found</p>}
  </nav>;
  const cli = <a href="/" className="cli">Command line tools <ArrowUpRight /></a>;

  return <main className="toolbox">
    <header>{mark}<button onClick={() => menu.current?.showModal()}><Menu />Tools</button></header>
    <dialog aria-label="Choose a tool" ref={menu} onClose={() => search("")} onKeyDown={e => {
      if (e.key === "Escape") menu.current?.close();
    }} onClick={e => { if (e.target === menu.current) menu.current.close(); }}>
      <div><button aria-label="Close tools" onClick={() => menu.current?.close()}><X /></button>{nav}{cli}</div>
    </dialog>
    <aside>{mark}{nav}<img src="/ink-desk.png" alt="" width="144" height="192" />{cli}</aside>
    <section className="workbench" key={tool}>
      <div className="tool-heading"><h1>{def.name}</h1>
        {tool === "apca" ? <CopyButton label="Copy colors" text={message ? "" : input + ", " + extra} /> :
          <button onClick={() => { set(def.sample); setExtra(def.extraSample ?? ""); }}>Reset example</button>}
      </div>
      {def.modes && (
        <div className="modes" role="group" aria-label="Output mode">
          {def.modes.map(m => (
            <button key={m.id} type="button" aria-pressed={extra === m.id}
              onClick={() => setExtra(m.id)}>{m.label}</button>
          ))}
        </div>
      )}
      {tool === "apca" ? <>
        <div className="colors">
          <Color name="Text" value={input} update={set} />
          <button aria-label="Swap colors" onClick={() => { set(extra); setExtra(input); }}><ArrowLeftRight /></button>
          <Color name="Background" value={extra} update={setExtra} />
        </div>
        <div className="specimen" style={validate(tool, input, extra) ? undefined : { color: input, backgroundColor: extra }}>
          <span>Aa</span>The quick brown fox jumps over the lazy dog.
        </div>
        {result?.ratio !== undefined && <ContrastReport result={result} />}
      </> : <>
        {def.extraLabel && !def.extraMultiline && (
          <label className="data-input sub-input">{def.extraLabel}
            <input type="text" spellCheck={false} autoComplete="off" value={extra}
              placeholder={def.extraPlaceholder} onChange={e => setExtra(e.target.value)} />
          </label>
        )}
        {def.extraMultiline ? (
          <div className="dual-inputs">
            <label className="data-input">{def.label}
              <textarea spellCheck={false} autoComplete="off" rows={8} value={input} onChange={e => set(e.target.value)} />
            </label>
            <label className="data-input">{def.extraLabel}
              <textarea spellCheck={false} autoComplete="off" rows={8} value={extra} onChange={e => setExtra(e.target.value)} />
            </label>
          </div>
        ) : (
          <label className="data-input">{def.label}
            <textarea spellCheck={false} autoComplete="off" rows={def.rows ?? 7}
              value={input} onChange={e => set(e.target.value)} />
          </label>
        )}
        {result && <Output tool={tool} input={input} result={result} />}
      </>}
      {message && <p role="status">{message}</p>}
    </section>
  </main>;
}
