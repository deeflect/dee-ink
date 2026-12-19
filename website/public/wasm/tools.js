// Each call gets its own linear memory. Keep only the compiled module between edits.
const modules = new Map();
const encoder = new TextEncoder();
const decoder = new TextDecoder();

async function run(tool, input, extra) {
  if (!["apca", "svg", "qr", "meta", "url", "css"].includes(tool)) throw Error("Unknown tool.");
  if (encoder.encode(input).length > 256 * 1024) throw Error("Use up to 256 KB of text.");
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
  switch (tool) {
    case "apca": wasm.wasm_check_pair(...source, ...write(extra)); break;
    case "svg": wasm.wasm_optimize_svg(...source, 0.25, 2); break;
    case "qr":
      wasm.wasm_encode(...source, ...write("M"), 4, ...write("#111111"), ...write("#ffffff"), 0);
      break;
    case "meta": wasm.wasm_audit(...source, ...write("https://example.org/")); break;
    default: wasm.wasm_audit(...source);
  }
  const data = new Uint8Array(wasm.memory.buffer, wasm.result_ptr(), wasm.result_len());
  const { ok, item, error } = JSON.parse(decoder.decode(data));
  if (!ok || !item) throw Error(error?.message || "Check your input and try again.");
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
