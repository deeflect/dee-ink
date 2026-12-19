"use client";

import { useEffect, useRef, useState } from "react";
import {
  ArrowLeftRight, ArrowUpRight, Braces, Check, ChevronDown, Contrast, Copy, Download,
  Link as LinkIcon, Menu, PenTool, QrCode, ScanText, Search, X, FileText, FileCode,
  Database, Code, Terminal, AudioLines, FileImage, CalendarDays, Type, Image, Table,
  FileDiff, Clock, Binary, ListFilter, FileKey, FileVideo, FileJson, Network, Hash,
  Regex, Package, FileSearch, Film, Scan, BookOpen, ChartNoAxesColumn, FolderTree,
} from "lucide-react";
import catalog from "./catalog.json";

const tools: Record<Tool, {
  name: string; label: string; group: string; sample: string; keywords?: string;
  second?: string; extra?: string; accept?: string;
}> = catalog;
type Tool = keyof typeof catalog;
type Input = string | File;
const icons: Record<Tool, typeof Copy> = {
  apca: Contrast, svg: PenTool, qr: QrCode, meta: ScanText, url: LinkIcon, css: Braces,
  http: Network, ical: CalendarDays, pdf: FileText, font: Type, png: FileImage, diff: Image,
  media: FileVideo, faststart: Film, lufs: AudioLines, atlas: Scan, json: FileJson, csv: Table,
  sql: Code, sqlite: Database, yaml: FileCode, wire: Binary, base: Binary, ndjson: ListFilter,
  patch: FileDiff, openapi: Network, regex: Regex, pkg: Package, sem: ListFilter, glob: FolderTree,
  cron: Clock, id: Hash, jwt: FileKey, cidr: Network, "vault-lint": BookOpen,
  "traka-wave": ChartNoAxesColumn, ctx: Terminal, tok: Hash, vec: FileSearch, trace: ChartNoAxesColumn,
};
const ids = Object.keys(tools) as Tool[];
const featured = ids.slice(0, 6);
const groups = [...new Set(ids.map(id => tools[id].group))];
const all = "All tools";
const start = "Featured";
type Result = {
  ratio?: number; normal?: boolean; large?: boolean; aaa?: boolean;
  title?: string; description?: string; output?: string; notes?: string[];
  details?: string; bytes?: Uint8Array<ArrayBuffer>;
};
type Reply = { id: number; result?: Result; error?: string };

function validate(tool: Tool, input: Input, bg: Input) {
  if (tools[tool].accept) return;
  if (typeof input !== "string" || typeof bg !== "string") return "Enter text.";
  if (tools[tool].second && !bg.trim() && !["patch", "glob"].includes(tool)) return "Enter both inputs.";
  if (tool === "apca" && ![input, bg].every(c => /^#[a-f0-9]{6}$/i.test(c))) return "Enter six hex digits, like #2555A0.";
  if (!input.trim() && !["patch", "glob"].includes(tool)) return "Enter " + tools[tool].label.toLowerCase() + " to see results.";
  if (tool === "url" && (!URL.canParse(input) || !/^https?:\/\//i.test(input))) return "Enter a full http or https URL.";
  if (tool === "svg" && !/<svg[\s>]/i.test(input)) return "Paste an SVG document.";
}

function useResult(tool: Tool, input: Input, extra: Input) {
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
    const worker = engine.current ??= new Worker("/wasm/tools.js?v=40");
    const loadingTimer = setTimeout(() => setLoading(true), 220);
    const send = setTimeout(() => worker.postMessage({ id, tool, input, extra }), tool === "apca" ? 0 : 140);
    const timeout = setTimeout(() => fail("This took too long. Try a smaller input."), 6500);
    function stop() {
      clearTimeout(loadingTimer);
      clearTimeout(send);
      clearTimeout(timeout);
      worker.onmessage = null;
      worker.onerror = null;
    }
    function fail(error: string) {
      worker.terminate();
      engine.current = null;
      finish({ id, error });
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

function Output({ tool, result }: { tool: Tool; result: Result }) {
  const { title, description, notes, output } = result;
  const qr = tool === "qr";
  const file = qr || tool === "svg";
  const svg = file && output ? "data:image/svg+xml;charset=utf-8," + encodeURIComponent(output) : undefined;
  const action = ({ svg: "Copy SVG", url: "Copy clean URL", css: "Copy minified CSS", qr: "Copy SVG", } as Partial<Record<Tool, string>>)[tool] ?? "Copy result";
  const [download, setDownload] = useState("");
  useEffect(() => {
    if (!result.bytes) return;
    const url = URL.createObjectURL(new Blob([result.bytes], { type: tool === "faststart" ? "video/mp4" : "image/png" }));
    setDownload(url);
    return () => URL.revokeObjectURL(url);
  }, [tool, result.bytes]);
  return <section className="tool-output" aria-live="polite">
    <div className="result-head">
      <h2>{title}</h2>
      {output && <CopyButton text={output} label={action} />}
    </div>
    {description && <p>{description}</p>}
    {qr && svg && <img width="264" height="264" src={svg} alt="Generated QR code" />}
    {output && !qr && <pre>{output}</pre>}
    {download && tool !== "faststart" && <img className="processed" src={download} alt={tool === "diff" ? "Pixel difference map" : "Compressed PNG"} />}
    {download && <a download={tool === "faststart" ? "optimized.mp4" : tool === "diff" ? "changes.png" : "compressed.png"} href={download}>
      <Download />Download {tool === "faststart" ? "MP4" : "PNG"}
    </a>}
    {svg && <a download={qr ? "qr-code.svg" : "optimized.svg"} href={svg}><Download /> Download SVG</a>}
    {notes && <ul>{notes.length ? notes.slice(0, 50).map((note, index) => <li key={index}>{note}</li>) : <li>No issues found</li>}
      {notes.length > 50 && <li>Showing 50 of {notes.length} findings</li>}</ul>}
    {result.details && <details>
      <summary>Full report</summary>
      <CopyButton text={result.details} label="Copy JSON" />
      <pre>{result.details.length > 60000 ? result.details.slice(0, 60000) + "\n… Copy JSON for the full report." : result.details}</pre>
    </details>}
  </section>;
}

function DataField({ label, value, accept, change, rows }: {
  label: string; value: Input; accept?: string; change: (value: Input) => void; rows: number;
}) {
  return <label className="data-input">
    {label}
    {accept ? <span className="file-field">
      <span>{typeof value === "string" ? "Example · " + value : value.name}</span>
      <strong>Choose file</strong>
      <input type="file" accept={accept} aria-label={label} onChange={e => {
        const file = e.target.files?.[0];
        if (file) change(file);
        e.target.value = "";
      }} />
    </span> : <textarea spellCheck={false} autoComplete="off" rows={rows} aria-label={label}
      value={typeof value === "string" ? value : ""} onChange={e => change(e.target.value)} />}
  </label>;
}

export default function Toolbox() {
  const [tool, select] = useState<Tool>("apca");
  const [query, search] = useState("");
  const [category, setCategory] = useState(start);
  const [values, setValues] = useState<Partial<Record<Tool, { input: Input; extra: Input }>>>({});
  const menu = useRef<HTMLDialogElement>(null);
  const current = tools[tool];
  const initial = { input: current.sample, extra: tool === "apca" ? "#E8EEF7" : current.extra ?? "" };
  const { input, extra } = values[tool] ?? initial;
  const set = (input: Input, next: Input = extra) => setValues(prev => ({ ...prev, [tool]: { input, extra: next } }));
  const { message, result } = useResult(tool, input, extra);
  const q = query.trim().toLowerCase();
  const matches = q ? ids.filter(id => {
    const t = tools[id];
    return [t.name, id, t.group, t.label, t.keywords, t.accept].join(" ").toLowerCase().includes(q);
  }) : category === start ? featured : category === all ? ids : ids.filter(id => tools[id].group === category);
  useEffect(() => {
    function sync() {
      const key = location.hash.slice(1);
      const selected = Object.hasOwn(tools, key) ? key as Tool : "apca";
      select(selected);
      setCategory(previous => key === "all" ? all : previous === all || previous === tools[selected].group
        ? previous : featured.includes(selected) ? start : tools[selected].group);
      window.scrollTo(0, 0);
      if (key === "all" && !desktop.matches) menu.current?.showModal();
      else menu.current?.close();
      search("");
    }
    const desktop = matchMedia("(min-width: 801px)");
    sync();
    const close = () => menu.current?.close();
    desktop.addEventListener("change", close);
    window.addEventListener("hashchange", sync);
    return () => {
      desktop.removeEventListener("change", close);
      window.removeEventListener("hashchange", sync);
    };
  }, []);

  const colors = tool === "apca" && typeof input === "string" && typeof extra === "string";
  const mark = <a className="ink-brand" href="/">dee.ink</a>;
  const nav = <nav aria-label="Browser tools">
    <label className="find-tool"><Search />
      <input type="search" value={query} aria-label="Find a tool" placeholder={"Search " + ids.length + " tools"}
        onChange={e => search(e.target.value)} onKeyDown={e => {
          if (e.key === "Enter" && matches.length) {
            location.hash = matches[0];
            search("");
            menu.current?.close();
          }
        }} />
    </label>
    {!q && <label className="category">
      <select aria-label="Tool category" value={category} onChange={e => setCategory(e.target.value)}>
        {[start, all, ...groups].map(group => <option key={group} value={group}>{group}</option>)}
      </select><ChevronDown />
    </label>}
    <div className="choices" key={q || category}>
      {matches.map(id => {
        const Icon = icons[id];
        return <a key={id} href={"#" + id} aria-current={id === tool ? "page" : undefined}
          onClick={() => { menu.current?.close(); search(""); }}><Icon />{tools[id].name}</a>;
      })}
    </div>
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
      <div className="tool-heading"><h1>{tools[tool].name}</h1>
        {colors ? <CopyButton label="Copy colors" text={message ? "" : input + ", " + extra} /> :
          <button onClick={() => set(initial.input, initial.extra)}>Reset example</button>}
      </div>
      {colors ? <>
        <div className="colors">
          <Color name="Text" value={input} update={set} />
          <button aria-label="Swap colors" onClick={() => set(extra, input)}><ArrowLeftRight /></button>
          <Color name="Background" value={extra} update={value => set(input, value)} />
        </div>
        <div className="specimen" style={validate(tool, input, extra) ? undefined : { color: input, backgroundColor: extra }}>
          <span>Aa</span>The quick brown fox jumps over the lazy dog.
        </div>
        {result?.ratio !== undefined && <ContrastReport result={result} />}
      </> : <>
        <div className="tool-fields">
          <DataField label={current.label} value={input} accept={current.accept} change={set}
            rows={["qr", "url", "vec", "cron", "sem", "regex"].includes(tool) ? 3 : current.second ? 5 : 7} />
          {current.second && <DataField label={current.second} value={extra} accept={current.accept}
            change={value => set(input, value)} rows={5} />}
        </div>
        {current.accept && <p className="local-file">Processed in this tab · Up to 16 MB per file</p>}
        {result && <Output tool={tool} result={result} />}
      </>}
      {message && <p role="status">{message}</p>}
    </section>
  </main>;
}
