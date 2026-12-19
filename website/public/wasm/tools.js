// Each call gets its own linear memory. Keep only the compiled module between edits.
const modules = new Map();
const encoder = new TextEncoder();
const decoder = new TextDecoder();

const LEGACY = new Set(["apca", "svg", "qr", "meta", "url", "css"]);
const UNIFIED = new Set(["json", "diff", "regex", "hash", "jwt", "cron", "md", "color", "fmt", "sql"]);
const MAX_BYTES = 256 * 1024;

async function run(tool, input, extra = "") {
  if (!LEGACY.has(tool) && !UNIFIED.has(tool)) throw Error("Unknown tool.");
  if (encoder.encode(input).length > MAX_BYTES) throw Error("Use up to 256 KB of text.");
  if (typeof extra === "string" && encoder.encode(extra).length > MAX_BYTES) {
    throw Error("Secondary input exceeds 256 KB.");
  }
  if (!modules.has(tool)) {
    const response = await fetch("./dee_" + tool + ".wasm");
    if (!response.ok) throw Error("Couldn’t load this tool. Try again.");
    modules.set(tool, await WebAssembly.compile(await response.arrayBuffer()));
  }
  const wasm = new WebAssembly.Instance(modules.get(tool)).exports;
  function write(text) {
    const bytes = encoder.encode(text);
    const ptr = wasm.alloc(bytes.length || 1);
    new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
    return [ptr, bytes.length];
  }

  const source = write(input);
  if (UNIFIED.has(tool)) {
    let opt = typeof extra === "string" ? extra : "";
    if (tool === "cron" && !opt.trim()) {
      opt = String(Math.floor(Date.now() / 1000));
    } else if (tool === "jwt" && !/^\d+(\n|$)/.test(opt)) {
      opt = String(Math.floor(Date.now() / 1000)) + "\n" + opt;
    }
    wasm.wasm_run(...source, ...write(opt));
  } else {
    switch (tool) {
      case "apca": wasm.wasm_check_pair(...source, ...write(extra)); break;
      case "svg": wasm.wasm_optimize_svg(...source, 0.25, 2); break;
      case "qr":
        wasm.wasm_encode(...source, ...write("M"), 4, ...write("#111111"), ...write("#ffffff"), 0);
        break;
      case "meta": wasm.wasm_audit(...source, ...write("https://example.org/")); break;
      default: wasm.wasm_audit(...source);
    }
  }

  const data = new Uint8Array(wasm.memory.buffer, wasm.result_ptr(), wasm.result_len());
  const { ok, item, error } = JSON.parse(decoder.decode(data));
  if (!ok || !item) throw Error(error?.message || "Check your input and try again.");

  if (UNIFIED.has(tool)) {
    return {
      title: item.title,
      description: item.description,
      output: item.output,
      notes: item.notes,
      swatches: item.swatches,
      stats: item.stats,
      lines: item.lines,
      matches: item.matches,
    };
  }
  switch (tool) {
    case "apca":
      return { ratio: item.wcag_ratio, normal: item.wcag_aa_normal, large: item.wcag_aa_large, aaa: item.wcag_aaa_normal };
    case "svg":
      return { output: item.optimized_svg, title: item.bytes_before + " B to " + item.bytes_after + " B" };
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
  }
}

self.onmessage = async ({ data: { id, tool, input, extra } }) => {
  try {
    self.postMessage({ id, result: await run(tool, input, extra) });
  } catch (e) {
    self.postMessage({ id, error: e instanceof WebAssembly.RuntimeError ? "Try a smaller input." : e.message });
  }
};
