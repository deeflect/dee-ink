"use client";
import { useEffect, useRef, useState } from "react";
import {
  ArrowLeftRight,
  Check,
  Copy,
  Download,
  X,
  RotateCcw,
  Upload,
  File,
  CircleAlert,
  FileJson,
  ChevronDown,
} from "lucide-react";
import { tools, type Tool } from "./catalog";
import "./tools.css";

type Input = string | File;
type Result = {
  matches?: { text: string; groups: string[]; start: number; end: number }[];
  risk?: string;
  lines?: { op: "eq" | "del" | "add"; old_line: number | null; new_line: number | null; text: string }[];
  swatches?: { label: string; hex: string }[];
  ratio?: number;
  normal?: boolean;
  large?: boolean;
  aaa?: boolean;
  title?: string;
  description?: string;
  output?: string;
  notes?: string[];
  details?: string;
  bytes?: Uint8Array<ArrayBuffer>;
};
type Reply = { id: number; result?: Result; error?: string };

function validate(tool: Tool, input: Input, bg: Input) {
  if (tools[tool].accept) return;
  if (typeof input !== "string" || typeof bg !== "string") return "Enter text.";
  if (tools[tool].second && !bg.trim() && !["patch", "glob", "color", "hash", "jwt", "regex"].includes(tool))
    return "Enter both inputs.";
  if (tool === "apca" && ![input, bg].every((c) => /^#[a-f0-9]{6}$/i.test(c)))
    return "Enter six hex digits, like #2555A0.";
  if (!input.trim() && !["patch", "glob"].includes(tool))
    return "Enter " + tools[tool].label.toLowerCase() + " to see results.";
  if (tool === "url" && (!URL.canParse(input) || !/^https?:\/\//i.test(input)))
    return "Start the URL with https:// or http://";
  if (tool === "svg" && !/<svg[\s>]/i.test(input)) return "Paste an SVG document.";
}

function useResult(tool: Tool, input: Input, extra: Input) {
  const request = useRef(0);
  const engine = useRef<Worker | null>(null);
  useEffect(
    () => () => {
      engine.current?.terminate();
      engine.current = null;
    },
    [],
  );
  const [reply, setReply] = useState<Reply>();
  const [loading, setLoading] = useState(false);
  const error = validate(tool, input, extra);
  useEffect(() => {
    setReply(undefined);
    setLoading(false);
    if (error) return;
    const id = ++request.current;
    const worker = (engine.current ??= new Worker("/wasm/tools.js?v=45"));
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
  return (
    <button
      className="copy"
      disabled={!text}
      aria-label={status || label}
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(text);
          setStatus("Copied");
        } catch {
          setStatus("Select and copy");
          window.prompt("Clipboard access is off. Copy the selected text.", text);
        }
      }}
    >
      {status === "Copied" ? <Check /> : <Copy />}
      <span aria-live="polite">{status || label}</span>
    </button>
  );
}

function Color({ name, value, update }: { name: string; value: string; update: (s: string) => void }) {
  const valid = /^#[a-f0-9]{6}$/i.test(value);
  return (
    <div className="color-input">
      <label htmlFor={name}>{name}</label>
      <div className="field">
        <input
          type="color"
          aria-label={name + " color picker"}
          value={valid ? value : "#ffffff"}
          onChange={(e) => update(e.target.value.toUpperCase())}
        />
        <input
          type="text"
          id={name}
          spellCheck={false}
          value={value}
          aria-invalid={!valid}
          autoComplete="off"
          onFocus={(e) => e.currentTarget.select()}
          onChange={(e) => {
            const entered = e.target.value.trim().toUpperCase();
            update(/^[A-F0-9]{6}$/.test(entered) ? "#" + entered : entered);
          }}
        />
      </div>
    </div>
  );
}

function ContrastReport({ result, colors }: { result: Result; colors: string }) {
  const { ratio, normal, large, aaa } = result;
  function row(title: string, pass?: boolean, enhanced?: boolean) {
    return (
      <div className="verdict">
        {title}
        <strong>
          {pass ? <Check /> : <X />}
          {pass ? (enhanced ? "Pass AAA" : "Pass AA") : "Fail"}
        </strong>
      </div>
    );
  }
  return (
    <div aria-live="polite">
      <div className="spread ratio">
        <div>
          <strong>{ratio + ":1"}</strong>WCAG contrast ratio
        </div>
        <CopyButton label="Copy colors" text={colors} />
      </div>
      {row("Normal text", normal, aaa)}
      {row("Large text", large, normal)}
      {row("Graphics and controls", large)}
    </div>
  );
}

function Output({ tool, result }: { tool: Tool; result: Result }) {
  const { title, description, notes, output } = result;
  const qr = tool === "qr";
  const file = qr || tool === "svg";
  const svg = file && output ? "data:image/svg+xml;charset=utf-8," + encodeURIComponent(output) : undefined;
  const action =
    (
      {
        svg: "Copy SVG",
        url: "Copy URL",
        hash: "Copy all",
        color: "Copy CSS",
        "format-json": "Copy JSON",
        fmt: "Copy output",
        regex: "Copy matches",
        patch: "Copy diff",
        cron: "Copy times",
        sql: "Copy SQL",
        jwt: "Copy JSON",
        md: "Copy output",
        json: "Copy patch",
        yaml: "Copy JSON",
        csv: "Copy SQL",
        vec: "Copy matches",
        wire: "Copy schema",
        css: "Copy minified CSS",
        qr: "Copy SVG",
      } as Partial<Record<Tool, string>>
    )[tool] ?? "Copy result";
  const [download, setDownload] = useState("");
  useEffect(() => {
    if (!result.bytes) return;
    const url = URL.createObjectURL(
      new Blob([result.bytes], { type: tool === "faststart" ? "video/mp4" : "image/png" }),
    );
    setDownload(url);
    return () => URL.revokeObjectURL(url);
  }, [tool, result.bytes]);
  const [copied, mark] = useState("");
  const label =
    tool === "url"
      ? "Clean URL"
      : tool === "color"
        ? "Tonal scale"
        : tool === "regex" && result.matches
          ? result.matches.length + " matches"
          : tool === "cron"
            ? "Next 10 runs"
            : tool === "hash"
              ? "Digests"
              : tool === "format-json"
                ? "Valid JSON"
                : tool === "md"
                  ? "Output"
                  : tool === "sql"
                    ? "SQL"
                    : title;
  const copy = output && <CopyButton text={output} label={action} />;
  const short =
    tool === "color" ||
    tool === "format-json" ||
    tool === "hash" ||
    tool === "regex" ||
    tool === "md" ||
    tool === "fmt";
  return (
    <section className="result">
      <div className="spread">
        {/* Announce the summary only, not the whole formatted output on every keystroke. */}
        <div aria-live="polite">
          <h2>{label}</h2>
          {tool === "cron" && <p>{title}</p>}
          {description && !short && <p>{description}</p>}
        </div>
        {!file && copy}
      </div>
      {svg && (
        <>
          <div className={qr ? "qr" : "vector"}>
            <img
              width={qr ? 231 : 280}
              height={qr ? 231 : 160}
              src={svg}
              alt={qr ? "Generated QR code" : "Optimized SVG"}
            />
          </div>
          <div className="actions">
            <a className="pill primary" download={qr ? "qr-code.svg" : "optimized.svg"} href={svg}>
              <Download />
              Download SVG
            </a>
            {copy}
          </div>
        </>
      )}
      {result.swatches && (
        <>
          <div className="swatches">
            {result.swatches.map((s) => (
              <button
                key={s.label}
                title={s.hex}
                aria-label={"Copy " + s.hex}
                onClick={async () => {
                  try {
                    await navigator.clipboard.writeText(s.hex);
                    mark(s.hex);
                  } catch {
                    window.prompt("Copy this color", s.hex);
                  }
                }}
              >
                <span style={{ backgroundColor: s.hex }} />
                {copied === s.hex ? <Check /> : s.label}
              </button>
            ))}
          </div>
          {notes?.slice(0, 5).map((x) => (
            <div className="stat" key={x}>
              {x.split(": ")[0]}
              <code>{x.split(": ")[1]}</code>
            </div>
          ))}
          <details>
            <summary>
              CSS variables <ChevronDown />
            </summary>
            <pre>{output}</pre>
          </details>
        </>
      )}
      {result.risk && <p>Backtracking risk · {result.risk}</p>}
      {tool === "lufs" && title?.endsWith(" LUFS") && (
        <meter min={-48} max={0} value={parseFloat(result.title || "0")} aria-label="Integrated loudness" />
      )}
      {output && !qr && !result.swatches && <ResultBody tool={tool} result={result} output={output} />}
      {download && tool !== "faststart" && (
        <div className="processed">
          <img src={download} alt={tool === "diff" ? "Changed pixels" : "Compressed PNG"} />
        </div>
      )}
      {download && (
        <a
          className="pill primary"
          download={tool === "faststart" ? "optimized.mp4" : tool === "diff" ? "changes.png" : "compressed.png"}
          href={download}
        >
          <Download />
          Download {tool === "faststart" ? "MP4" : "PNG"}
        </a>
      )}
      {notes && notes.length > 0 && (
        <details open={!short}>
          <summary>
            {short ? "Details" : "Findings"} <ChevronDown />
          </summary>
          <ul>
            {notes.slice(0, 50).map((n, j) => (
              <li key={j}>
                <CircleAlert />
                {n}
              </li>
            ))}
          </ul>
          {notes.length > 50 && <p>Showing 50 of {notes.length} findings</p>}
        </details>
      )}
      {result.details && (
        <details>
          <summary>
            <FileJson />
            Full report <ChevronDown />
          </summary>
          <CopyButton text={result.details} label="Copy JSON" />
          <pre>
            {result.details.length > 60000
              ? result.details.slice(0, 60000) + "\n… Copy JSON for the full report."
              : result.details}
          </pre>
        </details>
      )}
    </section>
  );
}

function ResultBody({ tool, result, output }: { tool: Tool; result: Result; output: string }) {
  if (result.lines)
    return (
      <div className="diff">
        {result.lines.slice(0, 1000).map((line, i) => (
          <div className={line.op} key={i}>
            <span>{line.old_line}</span>
            <span>{line.new_line}</span>
            <code>
              {{ eq: " ", del: "-", add: "+" }[line.op]} {line.text}
            </code>
          </div>
        ))}
        {result.lines.length > 1000 && <p>Showing the first 1,000 lines. Copy the diff for all changes.</p>}
      </div>
    );
  if (result.matches)
    return (
      <div>
        {result.matches.slice(0, 200).map((match, i) => (
          <div className="stat" key={i}>
            <mark>{match.text || "Empty match"}</mark>
            <code>
              {match.groups
                .map((g, j) => (g ? "Group " + (j + 1) + " · " + g : ""))
                .filter(Boolean)
                .join(", ") || match.start + "–" + match.end}
            </code>
          </div>
        ))}
      </div>
    );
  if (tool === "cron")
    return (
      <div>
        {output.split("\n").map((line, i) => (
          <div key={i} className="stat">
            {line.slice(0, 10)}
            <code>{line.slice(11, 20)}</code>
          </div>
        ))}
      </div>
    );
  if (tool === "hash")
    return (
      <div>
        {output.split("\n").map((line, i) => {
          const [name, digest] = line.split(/:\s+/);
          return (
            <div key={i} className="digest">
              <div className="spread">
                {name}
                {digest && <CopyButton text={digest} label={"Copy " + name} />}
              </div>
              <code>{digest}</code>
            </div>
          );
        })}
      </div>
    );

  if (tool === "ctx")
    return (
      <div>
        {output.split("\n").map((line, i) => {
          const [mode, count, lines] = line.split(" · ");
          return (
            <div key={i} className="size">
              <div className="spread">
                {mode}
                <span>
                  {count} · {lines}
                </span>
              </div>
              <meter
                min={0}
                max={parseInt(output.split(" · ")[1]) || 1}
                value={parseInt(count) || 0}
                aria-label={mode}
              />
            </div>
          );
        })}
      </div>
    );
  if (tool === "atlas") {
    const sprites: { x: number; y: number; w: number; h: number; name: string }[] = JSON.parse(output);
    return (
      <div>
        <svg
          className="atlas"
          viewBox={"0 0 " + result.title?.replace(" × ", " ")}
          role="img"
          aria-label="Packed sprites"
        >
          {sprites.map((s, j) => (
            <rect
              key={j}
              x={s.x}
              y={s.y}
              width={s.w}
              height={s.h}
              fill={["#2555a0", "#e55832", "#5c5c5c"][j % 3]}
              stroke="white"
            >
              <title>{s.name}</title>
            </rect>
          ))}
        </svg>
        {sprites.slice(0, 100).map((s, j) => (
          <div key={j} className="stat">
            {s.name}
            <code>
              {s.w} × {s.h}
            </code>
          </div>
        ))}
      </div>
    );
  }
  if (["font", "ndjson", "traka-wave", "tok", "media", "sem"].includes(tool)) {
    const data = JSON.parse(output);
    const rows: [string, string][] =
      tool === "font"
        ? [
            ["Glyphs", data.num_glyphs],
            ["Units per em", data.upm],
            ["Weight", data.weight_class],
            ["Cap height", data.cap_height],
            ["x-height", data.x_height],
            ["Embedding", data.fs_type_label],
          ]
        : tool === "media" && !Array.isArray(data)
          ? Object.entries(data).map(([key, value]) => [key.replaceAll("_", " "), String(value)])
          : Array.isArray(data)
            ? data.slice(0, 100).map((item) => {
                if (tool === "tok") return [item.label, item.estimated_tokens + " tokens"];
                if (tool === "sem") return [item, "Matches"];
                if (tool === "ndjson") return [String(item.group), item.count + " events · p95 " + item.p95];
                if (tool === "traka-wave")
                  return [item.project, item.total_focus_hours + " hr · " + item.session_count + " sessions"];
                return [String(item.type ?? item.codec ?? "Stream"), JSON.stringify(item)];
              })
            : [];
    if (rows.length)
      return (
        <div>
          {rows.map(([key, value], i) => (
            <div className="stat" key={i}>
              {key}
              <code>{String(value ?? "Unavailable")}</code>
            </div>
          ))}
        </div>
      );
  }
  return <pre>{output}</pre>;
}
function Field({
  label,
  value,
  accept,
  change,
  secret,
  rows,
}: {
  label: string;
  value: Input;
  accept?: string;
  change: (v: Input) => void;
  secret?: boolean;
  rows: number;
}) {
  return (
    <label className="data-input">
      {label}
      {accept ? (
        <span className="file-field">
          <File />
          <span>{typeof value === "string" ? value : value.name}</span>
          <span className="pill">
            <Upload />
            Choose file
          </span>
          <input
            type="file"
            accept={accept}
            aria-label={label}
            onChange={(e) => {
              const next = e.target.files?.[0];
              if (next) change(next);
              e.target.value = "";
            }}
          />
        </span>
      ) : secret ? (
        <input
          type="password"
          placeholder="Leave empty to skip"
          autoComplete="off"
          value={String(value)}
          onChange={(e) => change(e.target.value)}
        />
      ) : (
        <textarea
          rows={rows}
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="off"
          value={String(value)}
          onChange={(e) => change(e.target.value)}
        />
      )}
    </label>
  );
}
const modes: Partial<Record<Tool, Record<string, string>>> = {
  "format-json": { pretty: "Pretty", minify: "Minify", sort: "Sort keys" },
  fmt: { json: "JSON", yaml: "YAML", toml: "TOML", csv: "CSV" },
  md: { html: "HTML", toc: "Contents" },
  sql: { format: "Format", minify: "Minify" },
};
export default function Toolbox({ tool }: { tool: Tool }) {
  const def = tools[tool],
    second = tool === "apca" ? "#E8EEF7" : (def.extra ?? "");
  const [input, set] = useState<Input>(def.sample);
  const [extra, update] = useState<Input>(second);
  const { result, message } = useResult(tool, input, extra);
  const pair = ["openapi", "json", "glob", "patch", "color"].includes(tool);
  return (
    <section className="bench">
      <div className="spread heading">
        <h1>{def.name}</h1>
        <button
          onClick={() => {
            set(def.sample);
            update(second);
          }}
          className="quiet"
        >
          <RotateCcw />
          Reset<span> example</span>
        </button>
      </div>
      {tool === "apca" ? (
        <>
          <div className="colors">
            <Color name="Text" value={String(input)} update={set} />
            <button
              aria-label="Swap colors"
              onClick={() => {
                set(extra);
                update(input);
              }}
            >
              <ArrowLeftRight />
            </button>
            <Color name="Background" value={String(extra)} update={update} />
          </div>
          <div
            className="specimen"
            style={
              validate(tool, input, extra) ? undefined : { color: String(input), backgroundColor: String(extra) }
            }
          >
            <span>Aa</span>The quick brown fox jumps over the lazy dog.
          </div>
          {result?.ratio !== undefined && <ContrastReport result={result} colors={input + ", " + extra} />}
        </>
      ) : (
        <>
          <div className={pair ? "fields pair" : "fields"}>
            {tool === "color" ? (
              <Color name="CSS color" value={String(input)} update={set} />
            ) : (
              <Field
                label={def.label}
                value={input}
                accept={def.accept}
                change={set}
                rows={
                  ["qr", "url", "vec", "cron", "sem", "regex"].includes(tool)
                    ? 1
                    : pair
                      ? 7
                      : Math.min(10, Math.max(4, def.sample.split("\n").length))
                }
              />
            )}
            {def.second && (
              <Field
                label={def.second}
                value={extra}
                accept={def.accept}
                change={update}
                secret={tool === "hash" || tool === "jwt"}
                rows={tool === "color" ? 1 : pair ? 7 : 4}
              />
            )}
          </div>
          {modes[tool] && (
            <div className="modes" role="group" aria-label="Output mode">
              {Object.entries(modes[tool]).map(([key, label]) => (
                <button key={key} aria-pressed={extra === key} onClick={() => update(key)}>
                  {label}
                </button>
              ))}
            </div>
          )}
          {result && <Output tool={tool} result={result} />}
        </>
      )}
      {message && (
        <p role="status" className="feedback">
          {message !== "Working…" && <CircleAlert />}
          {message}
        </p>
      )}
    </section>
  );
}
