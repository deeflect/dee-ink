"use client";
import { useState, useEffect, useRef } from "react";
import {
  ChevronRight,
  ArrowRight,
  Palette,
  Repeat,
  ArrowUpRight,
  Braces,
  Check,
  ChevronDown,
  Contrast,
  Link as LinkIcon,
  PenTool,
  QrCode,
  ScanText,
  Search,
  X,
  FileText,
  FileCode,
  Database,
  Code,
  Terminal,
  AudioLines,
  FileImage,
  CalendarDays,
  Type,
  Image,
  Table,
  FileDiff,
  Clock,
  Binary,
  ListFilter,
  FileKey,
  FileVideo,
  FileJson,
  Network,
  Hash,
  Regex,
  Package,
  FileSearch,
  Film,
  Scan,
  BookOpen,
  ChartNoAxesColumn,
  FolderTree,
} from "lucide-react";
import { tools, ids, groups, type Tool } from "./tools/catalog";
import Builder from "./Builder";
const icons: Record<Tool, typeof Check> = {
  apca: Contrast,
  svg: PenTool,
  qr: QrCode,
  meta: ScanText,
  url: LinkIcon,
  css: Braces,
  http: Network,
  ical: CalendarDays,
  pdf: FileText,
  font: Type,
  png: FileImage,
  diff: Image,
  media: FileVideo,
  faststart: Film,
  lufs: AudioLines,
  atlas: Scan,
  json: FileJson,
  csv: Table,
  sql: Code,
  sqlite: Database,
  yaml: FileCode,
  wire: Binary,
  base: Binary,
  ndjson: ListFilter,
  patch: FileDiff,
  openapi: Network,
  regex: Regex,
  pkg: Package,
  sem: ListFilter,
  glob: FolderTree,
  cron: Clock,
  id: Hash,
  jwt: FileKey,
  cidr: Network,
  "vault-lint": BookOpen,
  "traka-wave": ChartNoAxesColumn,
  ctx: Terminal,
  tok: Hash,
  vec: FileSearch,
  trace: ChartNoAxesColumn,
  "format-json": Braces,
  hash: Hash,
  md: FileText,
  color: Palette,
  fmt: Repeat,
};

function Preview({ id }: { id: Tool }) {
  if (id === "apca")
    return (
      <div className="letters" role="img" aria-label="Blue and white type sample">
        <span>A</span>
        <span>a</span>
      </div>
    );
  return (
    <div className="drawing" aria-hidden>
      <svg viewBox="0 0 300 164" fill="none">
        <g transform="translate(10 2)">
          <path
            d={tools.svg.sample.match(/ d="([^"]+)"/)?.[1]}
            stroke="#E55832"
            strokeWidth="9"
            strokeLinecap="round"
          />
          <path d="M82 32L162 64M164 19L216 81" stroke="#161616" strokeWidth="1.1" />
          {[
            [82, 32],
            [162, 64],
            [164, 19],
            [216, 81],
          ].map(([x, y]) => (
            <circle key={x} cx={x} cy={y} r="3" fill="#161616" />
          ))}
          {[
            [22, 120],
            [122, 48],
            [102, 116],
            [190, 50],
            [157, 102],
            [258, 78],
          ].map(([x, y]) => (
            <rect
              key={x}
              x={x - 3.5}
              y={y - 3.5}
              width="7"
              height="7"
              stroke="#161616"
              strokeWidth="1.3"
              fill="white"
            />
          ))}
        </g>
      </svg>
    </div>
  );
}

export default function Directory({ links }: { links: Record<Tool, string> }) {
  const [query, search] = useState("");
  const [category, select] = useState("");
  const field = useRef<HTMLInputElement>(null);
  const q = query.trim().toLowerCase();
  const results = ids.filter((id) => {
    const entry = tools[id];
    return q
      ? [entry.name, entry.group, entry.label, entry.keywords, entry.accept, id, links[id]]
          .join(" ")
          .toLowerCase()
          .includes(q)
      : !category || entry.group === category;
  });
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key === "/" && !e.metaKey && !e.ctrlKey && !e.altKey && document.activeElement !== field.current) {
        e.preventDefault();
        field.current?.focus();
      }
    };
    document.addEventListener("keydown", key);
    return () => document.removeEventListener("keydown", key);
  }, []);
  return (
    <main className="directory">
      <header>
        <div className="brand">
          <Builder small={false} />
          <h1>dee.ink</h1>
        </div>
        <p>{ids.length} tools for design and code. Everything runs in your browser.</p>
        <div className="search">
          <Search />
          <label htmlFor="find-tool" className="search-label" hidden={!!query}>
            Find a tool
          </label>
          <input
            id="find-tool"
            aria-label="Find a tool"
            ref={field}
            type="search"
            value={query}
            onChange={(e) => search(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && results.length) location.assign(links[results[0]]);
              if (e.key === "Escape") {
                search("");
                field.current?.blur();
              }
            }}
          />
          {query ? (
            <button
              aria-label="Clear search"
              onClick={() => {
                search("");
                field.current?.focus();
              }}
            >
              <X />
            </button>
          ) : (
            <>
              <kbd>/</kbd>
              <div className="category">
                <span>{category || "All tools"}</span>
                <ChevronDown />
                <select aria-label="Tool category" value={category} onChange={(e) => select(e.target.value)}>
                  <option value="">All tools</option>
                  {groups.map((g) => (
                    <option key={g}>{g}</option>
                  ))}
                </select>
              </div>
            </>
          )}
        </div>
      </header>
      {!results.length && (
        <section role="status">
          <h2>No tools match “{query}”</h2>
          <button
            className="pill"
            onClick={() => {
              search("");
              field.current?.focus();
            }}
          >
            <X />
            Clear search
          </button>
        </section>
      )}
      {groups.map((group) => {
        const matches = results.filter((id) => tools[id].group === group);
        if (!matches.length) return null;
        const featured = group === tools.apca.group && !q;
        return (
          <section key={group}>
            <div className="spread">
              <h2>{group}</h2>
              <span className="count">{matches.length}</span>
            </div>
            {featured && (
              <div className="previews">
                {matches.slice(0, 2).map((id) => (
                  <a key={id} href={links[id]} aria-label={tools[id].name}>
                    <Preview id={id} />
                    <p className="spread">
                      {tools[id].name}
                      <ArrowRight />
                    </p>
                  </a>
                ))}
              </div>
            )}
            <div className="rows">
              {matches.slice(featured ? 2 : 0).map((id) => {
                const Icon = icons[id];
                return (
                  <a key={id} href={links[id]}>
                    <Icon />
                    {tools[id].name}
                    <ChevronRight />
                  </a>
                );
              })}
            </div>
          </section>
        );
      })}
      <footer className="spread">
        <a href="https://www.deeflect.com">
          By Dee <ArrowUpRight />
        </a>
        <a href="https://github.com/deeflect/dee-ink/tree/main/crates" aria-label="CLI tools on GitHub">
          <svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor">
            <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0016 8c0-4.42-3.58-8-8-8z" />
          </svg>
          CLI tools <ArrowUpRight />
        </a>
      </footer>
    </main>
  );
}
