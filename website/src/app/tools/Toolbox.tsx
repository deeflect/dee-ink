"use client";

import { useEffect, useRef, useState } from "react";
import {
  ArrowLeftRight, ArrowUpRight, Braces, Check, Contrast, Copy, Download,
  Link as LinkIcon, Menu, PenTool, QrCode, ScanText, Search, X,
} from "lucide-react";

const tools = {
  apca: { name: "Color contrast", icon: Contrast, sample: "#2555A0", label: "Text" },
  svg: { name: "Optimize SVG", icon: PenTool, label: "SVG code",
    sample: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 80 80">\n  <rect x="8" y="8" width="64" height="64" fill="#2555a0" />\n</svg>' },
  qr: { name: "Make a QR code", icon: QrCode, label: "Text or link", sample: "https://dee.ink/" },
  meta: { name: "Check meta tags", icon: ScanText, label: "Page HTML",
    sample: '<title>Field notes from the coast</title>\n<meta name="description" content="A guide to California tide pools.">' },
  url: { name: "Inspect a URL", icon: LinkIcon, label: "Website URL", sample: "https://example.org/notes?utm_source=newsletter&lang=en" },
  css: { name: "Check CSS", icon: Braces, label: "CSS",
    sample: ".button {\n  color: blue;\n  color: #2555a0;\n  padding: 8px 16px;\n}" },
};
type Tool = keyof typeof tools;
const ids = Object.keys(tools) as Tool[];
const defaults = Object.fromEntries(ids.map(id => [id, tools[id].sample])) as Record<Tool, string>;
type Result = {
  ratio?: number; normal?: boolean; large?: boolean; aaa?: boolean;
  title?: string; description?: string; output?: string; notes?: string[];
};
type Reply = { id: number; result?: Result; error?: string };

function validate(tool: Tool, input: string, bg: string) {
  if (tool === "apca" && ![input, bg].every(c => /^#[a-f0-9]{6}$/i.test(c))) return "Enter six hex digits, like #2555A0.";
  if (!input.trim()) return "Enter " + tools[tool].label.toLowerCase() + " to see results.";
  if (tool === "url" && (!URL.canParse(input) || !/^https?:\/\//i.test(input))) return "Enter a full http or https URL.";
  if (tool === "svg" && !/<svg[\s>]/i.test(input)) return "Paste an SVG document.";
}

function useResult(tool: Tool, input: string, bg: string) {
  const request = useRef(0);
  const engine = useRef<Worker | null>(null);
  useEffect(() => () => { engine.current?.terminate(); engine.current = null; }, []);
  const [reply, setReply] = useState<Reply>();
  const [loading, setLoading] = useState(false);
  const error = validate(tool, input, bg);
  useEffect(() => {
    setReply(undefined);
    setLoading(false);
    if (error) return;
    const id = ++request.current;
    const worker = engine.current ??= new Worker("/wasm/tools.js");
    const loadingTimer = setTimeout(() => setLoading(true), 220);
    const send = setTimeout(() => worker.postMessage({ id, tool, input, extra: bg }), tool === "apca" ? 0 : 140);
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
  }, [tool, input, bg, error]);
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
  const action = { svg: "Copy SVG", url: "Copy clean URL", css: "Copy minified CSS", qr: "Copy SVG", apca: "", meta: "" }[tool];
  return <section className="tool-output" aria-live="polite">
    <div className="result-head">
      <h2>{title}</h2>
      {output && <CopyButton text={output} label={action} />}
    </div>
    {description && <p>{description}</p>}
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
  const [bg, setBg] = useState("#E8EEF7");
  const menu = useRef<HTMLDialogElement>(null);
  const input = values[tool];
  const set = (value: string) => setValues(prev => ({ ...prev, [tool]: value }));
  const { message, result } = useResult(tool, input, bg);
  const matches = ids.filter(id => tools[id].name.toLowerCase().includes(query.trim().toLowerCase()));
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
    <label className="find-tool"><Search />{!query && <span>Find a tool</span>}
      <input type="search" value={query} aria-label="Find a tool" onChange={e => search(e.target.value)} />
    </label>
    {matches.map(id => {
      const { icon: Icon, name } = tools[id];
      return <a key={id} href={"#" + id} aria-current={id === tool ? "page" : undefined}
        onClick={() => { menu.current?.close(); search(""); }}><Icon />{name}</a>;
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
      <div className="tool-heading"><h1>{tools[tool].name}</h1>
        {tool === "apca" ? <CopyButton label="Copy colors" text={message ? "" : input + ", " + bg} /> :
          <button onClick={() => set(tools[tool].sample)}>Reset example</button>}
      </div>
      {tool === "apca" ? <>
        <div className="colors">
          <Color name="Text" value={input} update={set} />
          <button aria-label="Swap colors" onClick={() => { set(bg); setBg(input); }}><ArrowLeftRight /></button>
          <Color name="Background" value={bg} update={setBg} />
        </div>
        <div className="specimen" style={validate(tool, input, bg) ? undefined : { color: input, backgroundColor: bg }}>
          <span>Aa</span>The quick brown fox jumps over the lazy dog.
        </div>
        {result?.ratio !== undefined && <ContrastReport result={result} />}
      </> : <>
        <label className="data-input">{tools[tool].label}
          <textarea spellCheck={false} autoComplete="off" rows={tool === "qr" || tool === "url" ? 3 : 7}
            value={input} onChange={e => set(e.target.value)} />
        </label>
        {result && <Output tool={tool} result={result} />}
      </>}
      {message && <p role="status">{message}</p>}
    </section>
  </main>;
}
