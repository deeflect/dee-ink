// Each run gets fresh linear memory. Cache code only, never the input.
const modules = new Map();
const encoder = new TextEncoder();
const decoder = new TextDecoder();
const examples = {
  sqlite: ["example.sqlite"], png: ["gradient.png"], diff: ["gradient.png", "revised.png"],
  lufs: ["tone.wav"], font: ["variable.ttf"], pdf: ["book.pdf"], media: ["video.mp4"], faststart: ["video.mp4"],
};
const json = value => JSON.stringify(value, null, 2);
const count = (n, label) => n + " " + label + (n === 1 ? "" : "s");

async function fileBytes(value, example) {
  if (value === example) {
    const response = await fetch("./examples/" + example);
    if (!response.ok) throw Error("Couldn’t load the example. Choose your own file.");
    value = await response.blob();
  }
  if (!value?.size) throw Error("Choose a nonempty file.");
  if (value.size > 16 * 1024 * 1024) throw Error("Choose a file up to 16 MB.");
  return new Uint8Array(await value.arrayBuffer());
}

function decodeToken(input) {
  const parts = input.trim().split(".");
  function read(part) {
    const bytes = Uint8Array.from(atob(part.replace(/-/g, "+").replace(/_/g, "/")), c => c.charCodeAt(0));
    return JSON.parse(decoder.decode(bytes));
  }
  try {
    if (parts.length !== 3) throw Error();
    const header = read(parts[0]), claims = read(parts[1]);
    if (!header || typeof header.alg !== "string" || !claims || typeof claims !== "object" || Array.isArray(claims)) throw Error();
    const expiry = Number.isFinite(claims.exp) ? new Date(claims.exp * 1000) : null;
    return { title: header.alg + " · Signature not verified", output: json({ header, claims }),
      description: expiry ? (expiry <= new Date() ? "Expired " : "Expires ") + expiry.toISOString() : "No expiry claim" };
  } catch {
    throw Error("Enter a JWT with three dot-separated parts.");
  }
}

function vaultBundle(input) {
  const parts = input.split(/^===[ \t]+(.+?)[ \t]+===[ \t]*\r?$/m);
  if (parts.length === 1) parts.unshift("", "note.md");
  const chunks = [encoder.encode("VLT1")];
  function length(n) {
    const bytes = new Uint8Array(4);
    new DataView(bytes.buffer).setUint32(0, n, true);
    chunks.push(bytes);
  }
  length((parts.length - 1) / 2);
  for (const part of parts.slice(1)) {
    const bytes = encoder.encode(part.trimStart());
    length(bytes.length);
    chunks.push(bytes);
  }
  return new Blob(chunks).arrayBuffer().then(buffer => new Uint8Array(buffer));
}

// The SVG engine keeps scripts and event handlers. Strip them, then refuse anything still able to run code.
function inertSvg(svg) {
  const safeLink = /^\s*(#|https?:\/\/|data:image\/(png|jpe?g|gif|webp)[;,])/i;
  const output = svg
    .replace(/<(script|foreignObject)\b[^>]*\/>|<(script|foreignObject)\b[\s\S]*?<\/\2\s*>/gi, "")
    .replace(/\s+on[\w.:-]*\s*=\s*("[^"]*"|'[^']*'|[^\s>]+)/gi, "")
    .replace(/\s+(xlink:)?href\s*=\s*("[^"]*"|'[^']*'|[^\s>]+)/gi, (attr, _, value) =>
      safeLink.test(value.replace(/^["']/, "")) ? attr : "");
  if (/<\/?\s*(script|foreignObject|iframe|embed|object)\b|[\s"'/]on[\w.:-]*\s*=|javascript:|<(set|animate)\b[^>]*attributeName\s*=\s*["']?(xlink:)?href/i.test(output))
    throw Error("This SVG contains scripts the optimizer can’t remove. Remove them and try again.");
  return { output, notes: output === svg ? [] : ["Removed scripts, event handlers and unsafe links."] };
}

function lockfile(text) {
  if (text.includes("lockfileVersion:")) return "pnpm-lock.yaml";
  if (text.includes("[[package]]")) return text.includes("requires-python") ? "uv.lock" : "Cargo.lock";
  if (text.trimStart().startsWith("{")) return text.includes('"workspaces"') ? "bun.lock" : "package-lock.json";
  return "requirements.txt";
}

async function run(tool, input, extra = "") {
  for (const value of [input, extra]) {
    if (typeof value === "string" && encoder.encode(value).length > 256 * 1024) throw Error("Use up to 256 KB of text.");
  }
  if (tool === "jwt" && !extra) return decodeToken(input);
  // The two suites use different ABIs and some names refer to unrelated tools.
  const suite = {
    color: "color", md: "md", hash: "hash", "format-json": "json", fmt: "fmt",
    patch: "diff", jwt: "jwt", cron: "cron", sql: "sql", regex: extra ? "regex" : null,
  };
  const adapter = Object.hasOwn(suite, tool) && suite[tool];
  if (adapter) {
    const now = String(Math.floor(Date.now() / 1000));
    if (tool === "jwt") extra = now + "\n" + extra;
    if (tool === "cron") extra = now;
    if (tool === "regex") [input, extra] = [extra, input];
  }
  if (Object.hasOwn(examples, tool)) {
    const [first, second] = examples[tool];
    input = await fileBytes(input, first);
    if (second) extra = await fileBytes(extra, second);
    if (tool === "png" || tool === "diff") {
      for (const bytes of second ? [input, extra] : [input]) {
        const view = new DataView(bytes.buffer);
        if (bytes.length < 24 || view.getUint32(0) !== 0x89504e47) throw Error("Choose a PNG image.");
        if (view.getUint32(16) * view.getUint32(20) > 12000000) throw Error("Choose a PNG up to 12 megapixels.");
      }
    }
  }
  if (tool === "vault-lint") input = await vaultBundle(input);
  const now = new Date().toISOString().slice(0, 19) + "Z";
  const lines = () => input.endsWith("\n") ? input : input + "\n";
  // Only the selected adapter runs. Strings and bytes are passed as pointer/length pairs.
  const calls = {
    apca: () => call("wasm_check_pair", input, extra),
    svg: () => call("wasm_optimize_svg", input, 0.25, 2),
    qr: () => call("wasm_encode", input, "M", 4, "#111111", "#ffffff", 0),
    meta: () => call("wasm_audit", input, "https://example.org/"),
    url: () => call("wasm_audit", input),
    css: () => call("wasm_audit", input),
    http: () => call("wasm_audit", input),
    ical: () => call("wasm_conflicts", input, "", "", 200),
    pdf: () => call("wasm_inspect", input),
    font: () => call("wasm_inspect_font", input),
    png: () => call("wasm_quantize_png", input, 64, 1),
    diff: () => call("wasm_diff_png", input, extra, 0, 0, 0, 0, 0, 0, 1),
    media: () => call("wasm_inspect_media", input),
    faststart: () => call("wasm_relocate_mp4", input),
    lufs: () => call("wasm_audit_wav", input),
    atlas: () => call("wasm_pack_sprites", input, 0, 1, 1, 2, 0),
    json: () => call("wasm_diff", input, extra),
    csv: () => call("wasm_profile", input, "data", 0, 1),
    sql: () => call("wasm_analyze", input, 2),
    sqlite: () => call("wasm_scan_sqlite", input, "database.sqlite"),
    yaml: () => call("wasm_lint", input, "auto"),
    wire: () => call("wasm_dissect_text", input, 0, 0),
    base: () => call("wasm_inspect", input, 64),
    ndjson: () => call("wasm_agg", lines(), extra),
    patch: () => call("wasm_diff", input, extra, 1, 3),
    openapi: () => call("wasm_diff", input, extra),
    regex: () => call("wasm_analyze", input, ""),
    pkg: () => call("audit_lockfile", input, lockfile(input)),
    sem: () => call("wasm_resolve", input, extra),
    glob: () => call("wasm_audit", input, extra),
    cron: () => call("wasm_explain", input, now, "UTC", 5, 0),
    id: () => call("wasm_audit", input, "twitter"),
    cidr: () => call("wasm_audit", input),
    "vault-lint": () => call("wasm_lint_bundle", input, 1, 64, 180),
    "traka-wave": () => call("wasm_analyze", lines(), 18),
    ctx: () => call("wasm_compare_modes", input, "auto"),
    tok: () => call("wasm_inspect", input, 64),
    vec: () => {
      call("wasm_index_jsonl", extra, 64, 42);
      return call("wasm_query_compare", input, 5, 10, 60);
    },
    trace: () => call("wasm_analyze", lines()),
  };
  if (!adapter && !Object.hasOwn(calls, tool)) throw Error("Unknown tool.");
  const name = adapter ? "suite/dee_" + adapter : tool.includes("-") ? tool.replace("-", "_") : "dee_" + tool;
  if (!modules.has(name)) {
    const response = await fetch("./" + name + ".wasm");
    if (!response.ok) throw Error("Couldn’t load this tool. Try again.");
    modules.set(name, await WebAssembly.compile(await response.arrayBuffer()));
  }
  const wasm = new WebAssembly.Instance(modules.get(name)).exports;
  function write(value) {
    if (typeof value === "number") return [value];
    const bytes = typeof value === "string" ? encoder.encode(value) : value;
    const ptr = (wasm.alloc || wasm.wasm_alloc)(bytes.length || 1);
    new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
    return [ptr, bytes.length];
  }
  function call(fn, ...args) {
    const size = wasm[fn](...args.flatMap(write));
    const ptr = (wasm.result_ptr || wasm.wasm_result_ptr || wasm.wasm_report_ptr)();
    const length = adapter ? wasm.result_len() : wasm.wasm_report_len ? wasm.wasm_report_len() : size;
    if (!length || length > 8 * 1024 * 1024) throw Error("Try a smaller input.");
    const result = JSON.parse(decoder.decode(new Uint8Array(wasm.memory.buffer, ptr, length)));
    if (result.ok === false || result.error) throw Error(result.error?.message || result.message ||
      (typeof result.error === "string" ? result.error : "Check your input and try again."));
    return result.item ?? result;
  }

  if (adapter) {
    const result = call("wasm_run", input, extra);
    if (tool === "regex") {
      const pattern = extra.replace(/^\/(.*)\/[a-z]*$/, "$1");
      const risk = await run("regex", pattern).catch(() => null);
      if (risk) result.risk = risk.description;
    }
    return result;
  }
  const item = calls[tool]();
  const result = describe(tool, item);
  if (tool === "diff") wasm.wasm_encode_heatmap_png();
  const download = { png: "out", diff: "png", faststart: "wasm_output" }[tool];
  if (download) {
    const len = wasm[download + "_len"]();
    if (len) result.bytes = new Uint8Array(wasm.memory.buffer, wasm[download + "_ptr"](), len).slice();
  }
  return result;
}

function describe(tool, item) {
  const report = (title, description, output, findings) => ({
    title, description, output,
    notes: findings?.map(f => [f.file || f.path || f.package, f.line ? "Line " + f.line : "", f.message || f.detail || f.title || f.code].filter(Boolean).join(" · ")),
    details: json(item),
  });
  switch (tool) {
    case "apca":
      return { ratio: item.wcag_ratio, normal: item.wcag_aa_normal, large: item.wcag_aa_large, aaa: item.wcag_aaa_normal };
    case "svg":
      return { ...inertSvg(item.optimized_svg), title: item.bytes_before + " B to " + item.bytes_after + " B" };
    case "qr":
      return { output: item.svg, title: "QR code" };
    case "meta":
      return { title: item.extracted.title || "Missing page title", description: item.extracted.description || "Missing description",
        notes: item.findings.map(f => f.detail || f.title) };
    case "url":
      return { title: item.host_unicode || item.host_ascii, output: item.cleaned_url,
        notes: item.findings.map(f => f.detail || f.title) };
    case "css":
      return { title: item.summary.rule_count + (item.summary.rule_count === 1 ? " rule" : " rules"),
        output: item.minified, notes: item.diagnostics.map(d => "Line " + d.line + " · " + d.message) };
    case "http":
      return report(count(item.finding_count, "finding"), count(item.route_count, "route"),
        undefined, item.routes.flatMap(r => r.findings || []));
    case "ical":
      return report(count(item.conflict_count, "conflict"), count(item.occurrence_count, "occurrence"), undefined, item.findings);
    case "pdf":
      return report("PDF " + item.version, count(item.page_count, "page") + " · " + count(item.fonts.length, "font") +
        " · " + count(item.images.length, "image"), undefined, item.findings);
    case "font":
      return report(item.name?.full_name || item.name?.family || item.format,
        item.format + (item.is_variable ? " · Variable" : "") + " · " + count(item.tables.length, "table"), json(item.metrics));
    case "png":
      return report(item.orig_bytes + " B to " + item.out_bytes + " B",
        item.width + " × " + item.height + " · " + item.palette_size + " colors · Lossy");
    case "diff":
      return report(count(item.changed_px, "changed pixel"), item.width + " × " + item.height + " · " + item.diff_pct + "% changed");
    case "media":
      return report(item.container, (item.duration_s == null ? "Unknown duration" : item.duration_s + " s") +
        " · " + item.file_bytes + " B", json(item.streams ?? item.streaming));
    case "faststart":
      return report(item.faststart_before ? "Already optimized" : "MP4 ready for streaming",
        item.input_bytes + " B to " + item.output_bytes + " B");
    case "lufs":
      return report(item.integrated_lufs == null ? "Below the loudness threshold" : item.integrated_lufs + " LUFS",
        "True peak " + item.true_peak_dbtp + " dBTP · " + item.sample_rate + " Hz");
    case "atlas":
      return report(item.width + " × " + item.height, count(item.sprite_count, "sprite") + " · " + item.efficiency_pct + "% filled", json(item.placements));
    case "json":
      return report(item.equal ? "Identical JSON" : count(item.ops_total, "change"), "JSON Patch", json(item.patch));
    case "csv":
      return report(count(item.row_count, "row") + " × " + count(item.column_count, "column"),
        "SQLite table definition", item.ddl_sqlite, item.formula_findings.map(f => ({ message: "Possible formula in row " + f.row + ", column " + f.col })));
    case "sql":
      return report("Formatted SQL", count(item.lint.total_findings, "finding"), item.pretty, item.lint.findings);
    case "sqlite":
      return report(count(item.total_pages, "page"), count(item.header_freelist_count, "free page") + " · " + item.page_size + " B per page",
        item.objects.map(o => o.type + " · " + o.name).join("\n"));
    case "yaml":
      return report(item.format.toUpperCase() + " · " + count(item.findings.length, "finding"), "Normalized JSON", item.normalized_json, item.findings);
    case "wire":
      return report(item.format, count(item.byte_length, "byte"), item.proto_skeleton || json(item.json_value || item.tree));
    case "base":
      return report(count(item.byte_len, "byte"), item.format + " · " + count(item.distinct_bytes, "distinct byte"), item.hexdump);
    case "ndjson":
      return report(count(item.matched_lines, "matching event"), count(item.malformed_lines, "malformed line"), json(item.items));
    case "patch":
      return report(count(item.additions, "addition") + " · " + count(item.deletions, "deletion"), undefined, item.unified);
    case "openapi":
      return report(count(item.breaking_count, "breaking change"), count(item.total_changes, "change") + " in total", undefined, item.changes);
    case "regex":
      return report("Backtracking risk", item.redos.severity.toLowerCase() + " · " + item.redos.complexity,
        count(item.num_groups, "capture group") + " · " + count(item.nfa_states, "automaton state"));
    case "pkg":
      return report(count(item.summary.total_packages, "package"), item.format + " · " + count(item.findings.length, "finding"), undefined, item.findings);
    case "sem":
      return report(item.highest || "No matching version", item.matched_count + " of " + item.total_candidates + " match", json(item.matching));
    case "glob":
      return report(item.ignored_count + " of " + item.path_count + " ignored", undefined, undefined, item.findings);
    case "cron":
      return report(item.summary, "Upcoming runs in UTC", item.next.map(r => r.weekday + "  " + r.iso).join("\n"));
    case "id":
      return report(count(item.parsed_count, "valid ID"), item.primary_format + " · " + item.invalid_count + " invalid", undefined, item.diagnostics);
    case "cidr":
      return report(count(item.aggregated_total, "merged range"), count(item.overlap_count, "overlap"), [...item.v4_aggregated, ...item.v6_aggregated].join("\n"));
    case "vault-lint":
      return report(count(item.summary.files_scanned, "note"), count(item.summary.total_findings, "finding"), undefined, item.findings);
    case "traka-wave":
      return report(count(item.meta.total_sessions, "session"), item.meta.total_focus_hours + " hours · " + count(item.wave_cadence.wave_count, "wave"), json(item.waves));
    case "ctx":
      return report("Code size by mode", item.detected_lang, item.modes.map(m => m.mode + " · " + count(m.out_bytes, "byte") + " · " + m.out_lines + " lines").join("\n"));
    case "tok":
      return report("About " + count(item.summary.bpe_tokens, "token"), "Compact BPE estimate. Counts vary by model.", json(item.model_estimates));
    case "vec":
      return report("Closest matches", undefined, item.pipelines.hybrid_rrf.map(m => m.id + " · " + m.text).join("\n\n"));
    case "trace":
      return report(count(item.summary.events, "event"), count(item.summary.sessions, "session") + " · " + count(item.summary.error_count, "error"), undefined, item.findings);
  }
}

self.onmessage = async ({ data: { id, tool, input, extra } }) => {
  try {
    const result = await run(tool, input, extra);
    self.postMessage({ id, result }, result.bytes ? [result.bytes.buffer] : []);
  } catch (e) {
    const error = e instanceof WebAssembly.RuntimeError ? "Try a smaller input." :
      e instanceof TypeError || e instanceof SyntaxError ? "Couldn’t read this input. Check the format and try again." : e.message;
    self.postMessage({ id, error });
  }
};
