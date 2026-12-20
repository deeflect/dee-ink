use std::alloc::{alloc as rust_alloc, dealloc as rust_dealloc, Layout};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::ptr::NonNull;
use std::slice;
use std::sync::Mutex;

const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_BLOCK_DEPTH: usize = 16;
const MAX_INLINE_DEPTH: usize = 16;
/// Bytes scanned by failed inline lookaheads. Each unclosed `[`, `*` or `_` rescans to the end of its block.
const MAX_INLINE_WORK: usize = 1 << 25;
const WPM: usize = 220;

static RESULT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

// ---------------------------------------------------------------------------
// WASM ABI (zero imports)
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return NonNull::dangling().as_ptr();
    }
    let Ok(layout) = Layout::from_size_align(len, 1) else {
        return std::ptr::null_mut();
    };
    // SAFETY: layout has non-zero size and alignment 1.
    unsafe { rust_alloc(layout) }
}

#[no_mangle]
pub extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if len == 0 || ptr.is_null() {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(len, 1) {
        // SAFETY: caller passes pointer and length previously returned by `alloc`.
        unsafe { rust_dealloc(ptr, layout) };
    }
}

#[no_mangle]
pub extern "C" fn result_ptr() -> *const u8 {
    let guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_empty() {
        NonNull::dangling().as_ptr()
    } else {
        guard.as_ptr()
    }
}

#[no_mangle]
pub extern "C" fn result_len() -> usize {
    RESULT.lock().unwrap_or_else(|e| e.into_inner()).len()
}

#[no_mangle]
pub extern "C" fn wasm_run(ptr: *const u8, len: usize, opt_ptr: *const u8, opt_len: usize) {
    let json = match (read_input(ptr, len), read_input(opt_ptr, opt_len)) {
        (Ok(md), Ok(opt)) => run_markdown(md, opt),
        (Err((code, msg)), _) | (_, Err((code, msg))) => error_json(code, msg),
    };
    let mut guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
    *guard = json.into_bytes();
}

fn read_input<'a>(ptr: *const u8, len: usize) -> Result<&'a str, (&'static str, &'static str)> {
    if len == 0 {
        return Ok("");
    }
    if ptr.is_null() {
        return Err(("invalid_pointer", "Null input pointer with non-zero length."));
    }
    if len > MAX_INPUT_BYTES {
        return Err(("input_too_large", "Input exceeds maximum supported size."));
    }
    // SAFETY: host allocated `len` valid bytes via `alloc`.
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).map_err(|_| ("invalid_utf8", "Input must be valid UTF-8."))
}

// ---------------------------------------------------------------------------
// Public types & entrypoint
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Html,
    Toc,
}

impl Mode {
    pub fn parse(opt: &str) -> Result<Self, String> {
        match opt.trim().to_ascii_lowercase().as_str() {
            "" | "html" => Ok(Mode::Html),
            "toc" => Ok(Mode::Toc),
            other => Err(format!("Unknown mode '{other}'. Expected 'html' or 'toc'.")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub level: u8,
    pub slug: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocStats {
    pub words: usize,
    pub chars: usize,
    pub reading_minutes: usize,
    pub headings: usize,
    pub links: usize,
    pub code_blocks: usize,
    pub html_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct CompileResult {
    pub html: String,
    pub toc: String,
    pub headings: Vec<Heading>,
    pub audit_notes: Vec<String>,
    pub stats: DocStats,
}

pub fn run_markdown(input: &str, opt: &str) -> String {
    let mode = match Mode::parse(opt) {
        Ok(m) => m,
        Err(msg) => return error_json("invalid_mode", &msg),
    };

    let compiled = compile_markdown(input);
    let output = match mode {
        Mode::Html => &compiled.html,
        Mode::Toc => &compiled.toc,
    };

    let title = format!(
        "{} · {} min read · {}",
        plural(compiled.stats.words, "word", "words"),
        compiled.stats.reading_minutes,
        plural(compiled.stats.headings, "heading", "headings"),
    );

    let out_label = if mode == Mode::Toc { "TOC" } else { "HTML" };
    let description = format!(
        "{} · {} · {} · {} B {}",
        plural(compiled.stats.links, "link", "links"),
        plural(compiled.stats.code_blocks, "code block", "code blocks"),
        plural(compiled.stats.chars, "char", "chars"),
        fmt_num(output.len()),
        out_label,
    );

    let mut notes = Vec::with_capacity(compiled.headings.len() + compiled.audit_notes.len());
    for h in &compiled.headings {
        notes.push(format!("H{} #{} — {}", h.level, h.slug, h.text));
    }
    notes.extend(compiled.audit_notes);

    ok_json(&title, &description, output, &notes)
}

pub fn compile_markdown(input: &str) -> CompileResult {
    let normalized = normalize_newlines(input);
    let lines: Vec<&str> = normalized.split('\n').collect();

    let mut ctx = ParseCtx::default();
    let mut html = String::with_capacity(input.len() + input.len() / 4);
    parse_blocks(&lines, 0, &mut ctx, &mut html);

    let html = html.trim_end_matches('\n').to_string();
    let toc = render_toc(&ctx.headings);
    let words = ctx.words;
    let chars = input.chars().count();
    let reading_minutes = if words == 0 {
        0
    } else {
        (words + WPM - 1) / WPM
    };

    let stats = DocStats {
        words,
        chars,
        reading_minutes,
        headings: ctx.headings.len(),
        links: ctx.links,
        code_blocks: ctx.code_blocks,
        html_bytes: html.len(),
    };

    CompileResult {
        html,
        toc,
        headings: ctx.headings,
        audit_notes: ctx.audits,
        stats,
    }
}

fn normalize_newlines(input: &str) -> String {
    if !input.contains('\r') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

fn render_toc(headings: &[Heading]) -> String {
    if headings.is_empty() {
        return String::new();
    }
    let mut out = String::from("<nav class=\"toc\">\n<ul>\n");
    for h in headings {
        let _ = write!(out, "  <li class=\"toc-h{}\"><a href=\"#", h.level);
        escape_html(&h.slug, &mut out);
        out.push_str("\">");
        escape_html(&h.text, &mut out);
        out.push_str("</a></li>\n");
    }
    out.push_str("</ul>\n</nav>");
    out
}

// ---------------------------------------------------------------------------
// Parser state
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ParseCtx {
    headings: Vec<Heading>,
    used_slugs: HashSet<String>,
    last_heading_level: Option<u8>,
    audits: Vec<String>,
    words: usize,
    links: usize,
    code_blocks: usize,
    inline_work: usize,
}

impl ParseCtx {
    fn charge_inline(&mut self, bytes: usize) {
        let was_open = self.inline_work <= MAX_INLINE_WORK;
        self.inline_work += bytes;
        if was_open && self.inline_work > MAX_INLINE_WORK {
            self.audits
                .push("Too many unclosed inline markers; the rest is shown as plain text".to_string());
        }
    }

    fn register_heading(&mut self, level: u8, plain_text: &str) -> String {
        let base = slugify(plain_text);
        let slug = unique_slug(&base, &mut self.used_slugs);
        if let Some(prev) = self.last_heading_level {
            if level > prev + 1 {
                self.audits.push(format!(
                    "Skipped heading level: H{prev} → H{level} (#{slug})"
                ));
            }
        }
        self.last_heading_level = Some(level);
        self.headings.push(Heading {
            level,
            slug: slug.clone(),
            text: plain_text.to_string(),
        });
        slug
    }

    fn count_words(&mut self, text: &str) {
        for tok in text.split_whitespace() {
            if tok.chars().any(|c| c.is_alphanumeric()) {
                self.words += 1;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Block parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Ul,
    Ol,
}

struct ListMarker<'a> {
    indent: usize,
    kind: ListKind,
    start: usize,
    content: &'a str,
}

fn parse_blocks(lines: &[&str], depth: usize, ctx: &mut ParseCtx, out: &mut String) {
    let mut i = 0;
    let n = lines.len();

    while i < n {
        let line = lines[i];

        if line.trim().is_empty() {
            i += 1;
            continue;
        }

        // 1. Fenced code block (``` or ~~~)
        if let Some((fence_char, fence_len, lang)) = parse_fence_open(line) {
            i += 1;
            let mut body = String::new();
            while i < n {
                if is_fence_close(lines[i], fence_char, fence_len) {
                    i += 1;
                    break;
                }
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(lines[i]);
                i += 1;
            }
            ctx.code_blocks += 1;
            ctx.count_words(&body);
            let clean_lang = sanitize_lang(lang);
            if clean_lang.is_empty() {
                out.push_str("<pre><code>");
            } else {
                out.push_str("<pre><code class=\"language-");
                escape_html(&clean_lang, out);
                out.push_str("\">");
            }
            escape_html(&body, out);
            out.push_str("</code></pre>\n");
            continue;
        }

        // 2. ATX Heading (#..######)
        if let Some((level, content)) = parse_atx_heading(line) {
            let mut inner_html = String::new();
            let mut plain = String::new();
            render_inline(content, false, 0, ctx, &mut inner_html, &mut plain);
            let plain_trimmed = plain.trim();
            ctx.count_words(plain_trimmed);
            let slug = ctx.register_heading(level, plain_trimmed);
            let _ = write!(out, "<h{level} id=\"");
            escape_html(&slug, out);
            out.push_str("\">");
            out.push_str(&inner_html);
            let _ = writeln!(out, "</h{level}>");
            i += 1;
            continue;
        }

        // 3. Horizontal rule (---, ***, ___)
        if is_horizontal_rule(line) {
            out.push_str("<hr>\n");
            i += 1;
            continue;
        }

        // 4. Blockquote (>)
        if depth < MAX_BLOCK_DEPTH && strip_blockquote_prefix(line).is_some() {
            let mut inner_lines = Vec::new();
            while i < n {
                if let Some(stripped) = strip_blockquote_prefix(lines[i]) {
                    inner_lines.push(stripped);
                    i += 1;
                } else {
                    break;
                }
            }
            let mut inner_html = String::new();
            parse_blocks(&inner_lines, depth + 1, ctx, &mut inner_html);
            out.push_str("<blockquote>\n");
            out.push_str(&inner_html);
            out.push_str("</blockquote>\n");
            continue;
        }

        // 5. GFM Pipe Table
        if i + 1 < n {
            if let Some((headers, aligns)) = parse_table_header(line, lines[i + 1]) {
                i += 2;
                let col_count = aligns.len();
                out.push_str("<table>\n<thead>\n<tr>");
                for (col_idx, cell) in headers.iter().enumerate() {
                    emit_table_cell("th", aligns[col_idx], cell, ctx, out);
                }
                out.push_str("</tr>\n</thead>\n");

                let mut body_rows: Vec<Vec<String>> = Vec::new();
                while i < n {
                    let row_line = lines[i];
                    if row_line.trim().is_empty()
                        || !row_line.contains('|')
                        || parse_fence_open(row_line).is_some()
                        || parse_atx_heading(row_line).is_some()
                        || is_horizontal_rule(row_line)
                        || strip_blockquote_prefix(row_line).is_some()
                    {
                        break;
                    }
                    let mut cells = split_table_row(row_line);
                    cells.truncate(col_count);
                    while cells.len() < col_count {
                        cells.push(String::new());
                    }
                    body_rows.push(cells);
                    i += 1;
                }

                if !body_rows.is_empty() {
                    out.push_str("<tbody>\n");
                    for row in &body_rows {
                        out.push_str("<tr>");
                        for (col_idx, cell) in row.iter().enumerate() {
                            emit_table_cell("td", aligns[col_idx], cell, ctx, out);
                        }
                        out.push_str("</tr>\n");
                    }
                    out.push_str("</tbody>\n");
                }
                out.push_str("</table>\n");
                continue;
            }
        }

        // 6. Lists (unordered, ordered, task lists, nested)
        if depth < MAX_BLOCK_DEPTH {
            if let Some(marker) = parse_list_marker(line) {
                parse_list(lines, &mut i, marker.indent, marker.kind, depth, ctx, out);
                continue;
            }
        }

        // 7. Paragraph
        let mut para_lines: Vec<&str> = Vec::new();
        while i < n {
            let cur = lines[i];
            if cur.trim().is_empty() {
                break;
            }
            if !para_lines.is_empty() && is_block_interrupt(lines, i) {
                break;
            }
            para_lines.push(cur);
            i += 1;
        }
        render_paragraph(&para_lines, ctx, out);
    }
}

fn is_block_interrupt(lines: &[&str], idx: usize) -> bool {
    let line = lines[idx];
    if parse_fence_open(line).is_some()
        || parse_atx_heading(line).is_some()
        || is_horizontal_rule(line)
        || strip_blockquote_prefix(line).is_some()
        || parse_list_marker(line).is_some()
    {
        return true;
    }
    if idx + 1 < lines.len() && parse_table_header(line, lines[idx + 1]).is_some() {
        return true;
    }
    false
}

fn render_paragraph(para_lines: &[&str], ctx: &mut ParseCtx, out: &mut String) {
    out.push_str("<p>");
    let mut plain = String::new();
    for (idx, raw) in para_lines.iter().enumerate() {
        let trimmed_start = raw.trim_start();
        let hard_break = idx + 1 < para_lines.len()
            && (trimmed_start.ends_with("  ") || trimmed_start.ends_with('\\'));
        let piece = if hard_break {
            if let Some(stripped) = trimmed_start.strip_suffix('\\') {
                stripped
            } else {
                trimmed_start.trim_end()
            }
        } else {
            trimmed_start.trim_end()
        };
        render_inline(piece, false, 0, ctx, out, &mut plain);
        if idx + 1 < para_lines.len() {
            plain.push(' ');
            if hard_break {
                out.push_str("<br>\n");
            } else {
                out.push('\n');
            }
        }
    }
    ctx.count_words(&plain);
    out.push_str("</p>\n");
}

fn parse_list(
    lines: &[&str],
    i: &mut usize,
    base_indent: usize,
    kind: ListKind,
    depth: usize,
    ctx: &mut ParseCtx,
    out: &mut String,
) {
    let first = match parse_list_marker(lines[*i]) {
        Some(m) => m,
        None => return,
    };

    match kind {
        ListKind::Ul => out.push_str("<ul>\n"),
        ListKind::Ol => {
            if first.start != 1 {
                let _ = writeln!(out, "<ol start=\"{}\">", first.start);
            } else {
                out.push_str("<ol>\n");
            }
        }
    }

    let n = lines.len();
    while *i < n {
        if lines[*i].trim().is_empty() {
            let mut look = *i + 1;
            while look < n && lines[look].trim().is_empty() {
                look += 1;
            }
            if look < n {
                if let Some(m) = parse_list_marker(lines[look]) {
                    if m.indent == base_indent && m.kind == kind {
                        *i = look;
                        continue;
                    }
                }
            }
            break;
        }

        let Some(marker) = parse_list_marker(lines[*i]) else {
            break;
        };
        if marker.indent != base_indent || marker.kind != kind {
            break;
        }

        *i += 1;
        let (task_state, rest) = parse_task_checkbox(marker.content);
        if let Some(checked) = task_state {
            out.push_str("<li class=\"task-list-item\">");
            if checked {
                out.push_str("<input type=\"checkbox\" checked disabled> ");
            } else {
                out.push_str("<input type=\"checkbox\" disabled> ");
            }
        } else {
            out.push_str("<li>");
        }

        let mut item_text = String::from(rest.trim_end());
        while *i < n {
            let next_line = lines[*i];
            if next_line.trim().is_empty() {
                break;
            }
            if parse_list_marker(next_line).is_some()
                || parse_fence_open(next_line).is_some()
                || parse_atx_heading(next_line).is_some()
                || is_horizontal_rule(next_line)
                || strip_blockquote_prefix(next_line).is_some()
            {
                break;
            }
            if !item_text.is_empty() {
                item_text.push(' ');
            }
            item_text.push_str(next_line.trim());
            *i += 1;
        }

        let mut plain = String::new();
        render_inline(&item_text, false, 0, ctx, out, &mut plain);
        ctx.count_words(&plain);

        // Parse any nested child lists belonging to this item.
        if depth + 1 < MAX_BLOCK_DEPTH {
            loop {
                let mut look = *i;
                while look < n && lines[look].trim().is_empty() {
                    look += 1;
                }
                if look < n {
                    if let Some(child) = parse_list_marker(lines[look]) {
                        if child.indent > base_indent {
                            *i = look;
                            out.push('\n');
                            parse_list(lines, i, child.indent, child.kind, depth + 1, ctx, out);
                            continue;
                        }
                    }
                }
                break;
            }
        }

        out.push_str("</li>\n");
    }

    match kind {
        ListKind::Ul => out.push_str("</ul>\n"),
        ListKind::Ol => out.push_str("</ol>\n"),
    }
}

fn parse_task_checkbox(content: &str) -> (Option<bool>, &str) {
    let bytes = content.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'[' && bytes[2] == b']' {
        let state = match bytes[1] {
            b' ' => Some(false),
            b'x' | b'X' => Some(true),
            _ => None,
        };
        if let Some(checked) = state {
            if bytes.len() == 3 {
                return (Some(checked), "");
            }
            if bytes[3] == b' ' || bytes[3] == b'\t' {
                return (Some(checked), &content[4..]);
            }
        }
    }
    (None, content)
}

fn leading_spaces_up_to_3(line: &str) -> Option<&str> {
    let mut spaces = 0;
    let bytes = line.as_bytes();
    while spaces < bytes.len() && bytes[spaces] == b' ' {
        spaces += 1;
        if spaces > 3 {
            return None;
        }
    }
    Some(&line[spaces..])
}

fn parse_fence_open(line: &str) -> Option<(char, usize, &str)> {
    let rest = leading_spaces_up_to_3(line)?;
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = rest.bytes().take_while(|&b| b == first as u8).count();
    if count < 3 {
        return None;
    }
    let info = rest[count..].trim();
    if first == '`' && info.contains('`') {
        return None;
    }
    let lang = info.split_whitespace().next().unwrap_or("");
    Some((first, count, lang))
}

fn is_fence_close(line: &str, fence_char: char, min_len: usize) -> bool {
    let Some(rest) = leading_spaces_up_to_3(line) else {
        return false;
    };
    let count = rest.bytes().take_while(|&b| b == fence_char as u8).count();
    count >= min_len && rest[count..].trim().is_empty()
}

fn sanitize_lang(lang: &str) -> String {
    lang.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '.' | '#'))
        .collect()
}

fn parse_atx_heading(line: &str) -> Option<(u8, &str)> {
    let rest = leading_spaces_up_to_3(line)?;
    let level = rest.bytes().take_while(|&b| b == b'#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let after = &rest[level..];
    if !after.is_empty() && !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    let mut content = after.trim();
    // Strip optional closing sequence of `#` preceded by space/tab.
    let without_hashes = content.trim_end_matches('#');
    if without_hashes.len() < content.len() {
        if without_hashes.is_empty() {
            content = "";
        } else if without_hashes.ends_with(' ') || without_hashes.ends_with('\t') {
            content = without_hashes.trim_end();
        }
    }
    Some((level as u8, content))
}

fn is_horizontal_rule(line: &str) -> bool {
    let Some(rest) = leading_spaces_up_to_3(line) else {
        return false;
    };
    let mut marker: Option<u8> = None;
    let mut count = 0usize;
    for b in rest.bytes() {
        match b {
            b' ' | b'\t' => {}
            b'-' | b'*' | b'_' => {
                if let Some(m) = marker {
                    if m != b {
                        return false;
                    }
                } else {
                    marker = Some(b);
                }
                count += 1;
            }
            _ => return false,
        }
    }
    count >= 3
}

fn strip_blockquote_prefix(line: &str) -> Option<&str> {
    let rest = leading_spaces_up_to_3(line)?;
    let after = rest.strip_prefix('>')?;
    Some(after.strip_prefix(' ').unwrap_or(after))
}

fn parse_list_marker(line: &str) -> Option<ListMarker<'_>> {
    if is_horizontal_rule(line) {
        return None;
    }
    let mut indent = 0usize;
    let mut idx = 0usize;
    let bytes = line.as_bytes();
    while idx < bytes.len() {
        match bytes[idx] {
            b' ' => {
                indent += 1;
                idx += 1;
            }
            b'\t' => {
                indent += 4;
                idx += 1;
            }
            _ => break,
        }
    }
    let rest = &line[idx..];
    let rbytes = rest.as_bytes();
    if rbytes.is_empty() {
        return None;
    }

    // Unordered: -, *, + followed by space/tab or EOL
    if matches!(rbytes[0], b'-' | b'*' | b'+') {
        if rbytes.len() == 1 {
            return Some(ListMarker {
                indent,
                kind: ListKind::Ul,
                start: 1,
                content: "",
            });
        }
        if rbytes[1] == b' ' || rbytes[1] == b'\t' {
            return Some(ListMarker {
                indent,
                kind: ListKind::Ul,
                start: 1,
                content: &rest[2..],
            });
        }
        return None;
    }

    // Ordered: 1..=9 digits followed by '.' or ')' and space/tab or EOL
    let digits = rbytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits <= 9 && digits < rbytes.len() {
        if matches!(rbytes[digits], b'.' | b')') {
            let start = rest[..digits].parse::<usize>().ok()?;
            let after_delim = digits + 1;
            if after_delim == rbytes.len() {
                return Some(ListMarker {
                    indent,
                    kind: ListKind::Ol,
                    start,
                    content: "",
                });
            }
            if rbytes[after_delim] == b' ' || rbytes[after_delim] == b'\t' {
                return Some(ListMarker {
                    indent,
                    kind: ListKind::Ol,
                    start,
                    content: &rest[after_delim + 1..],
                });
            }
        }
    }
    None
}

fn parse_table_header(header_line: &str, delim_line: &str) -> Option<(Vec<String>, Vec<Align>)> {
    if !header_line.contains('|') || !delim_line.contains('|') {
        return None;
    }
    let delim_cells = split_table_row(delim_line);
    if delim_cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(delim_cells.len());
    for cell in &delim_cells {
        let t = cell.trim();
        if t.is_empty() {
            return None;
        }
        let left_colon = t.starts_with(':');
        let right_colon = t.ends_with(':');
        // A lone ":" both starts and ends with a colon; slicing it as [1..0] panicked.
        let inner = t.strip_prefix(':').unwrap_or(t);
        let inner = inner.strip_suffix(':').unwrap_or(inner);
        if inner.is_empty() || !inner.bytes().all(|b| b == b'-') {
            return None;
        }
        let align = match (left_colon, right_colon) {
            (true, true) => Align::Center,
            (true, false) => Align::Left,
            (false, true) => Align::Right,
            (false, false) => Align::None,
        };
        aligns.push(align);
    }

    let headers = split_table_row(header_line);
    if headers.len() != aligns.len() {
        return None;
    }
    Some((headers, aligns))
}

fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = if let Some(prefix) = trimmed.strip_suffix('|') {
        // Keep trailing pipe if escaped (`\|`).
        let backslashes = prefix.bytes().rev().take_while(|&b| b == b'\\').count();
        if backslashes % 2 == 1 {
            trimmed
        } else {
            prefix
        }
    } else {
        trimmed
    };

    let mut cells = Vec::new();
    let mut cur = String::new();
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut in_code: usize = 0;

    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'|' {
            cur.push('|');
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if in_code == 0 {
                in_code = run;
            } else if in_code == run {
                in_code = 0;
            }
            cur.push_str(&trimmed[i..i + run]);
            i += run;
            continue;
        }
        if bytes[i] == b'|' && in_code == 0 {
            cells.push(cur.trim().to_string());
            cur.clear();
            i += 1;
            continue;
        }
        let ch = trimmed[i..].chars().next().unwrap();
        cur.push(ch);
        i += ch.len_utf8();
    }
    cells.push(cur.trim().to_string());
    cells
}

fn emit_table_cell(tag: &str, align: Align, cell: &str, ctx: &mut ParseCtx, out: &mut String) {
    let _ = write!(out, "<{tag}");
    match align {
        Align::Left => out.push_str(" style=\"text-align:left\""),
        Align::Center => out.push_str(" style=\"text-align:center\""),
        Align::Right => out.push_str(" style=\"text-align:right\""),
        Align::None => {}
    }
    out.push('>');
    let mut plain = String::new();
    render_inline(cell, false, 0, ctx, out, &mut plain);
    ctx.count_words(&plain);
    let _ = write!(out, "</{tag}>");
}

// ---------------------------------------------------------------------------
// Inline parser
// ---------------------------------------------------------------------------

fn render_inline(
    src: &str,
    in_link: bool,
    depth: usize,
    ctx: &mut ParseCtx,
    html: &mut String,
    plain: &mut String,
) {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let b = bytes[i];
        let can_scan = ctx.inline_work <= MAX_INLINE_WORK;

        // 1. Backslash escape
        if b == b'\\' && i + 1 < len && bytes[i + 1].is_ascii_punctuation() {
            let ch = bytes[i + 1] as char;
            escape_html_char(ch, html);
            plain.push(ch);
            i += 2;
            continue;
        }

        // 2. Inline code span
        if b == b'`' && can_scan {
            let run = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some(close_pos) = find_closing_backticks(bytes, i + run, run) {
                let mut content = &src[i + run..close_pos];
                if content.len() >= 2
                    && content.starts_with(' ')
                    && content.ends_with(' ')
                    && content.bytes().any(|c| c != b' ')
                {
                    content = &content[1..content.len() - 1];
                }
                html.push_str("<code>");
                escape_html(content, html);
                html.push_str("</code>");
                plain.push_str(content);
                i = close_pos + run;
                continue;
            }
            ctx.charge_inline(len - i);
            for _ in 0..run {
                html.push('`');
                plain.push('`');
            }
            i += run;
            continue;
        }

        // 3. Image ![alt](src)
        if b == b'!' && i + 1 < len && bytes[i + 1] == b'[' && depth < MAX_INLINE_DEPTH && can_scan {
            if let Some((alt_raw, url_raw, title_opt, end_pos)) = parse_link_or_image(src, i + 1) {
                let mut discard_html = String::new();
                let mut alt_plain = String::new();
                render_inline(
                    alt_raw,
                    true,
                    depth + 1,
                    ctx,
                    &mut discard_html,
                    &mut alt_plain,
                );
                let alt_trimmed = alt_plain.trim();
                if alt_trimmed.is_empty() {
                    ctx.audits
                        .push(format!("Image missing alt text ({})", url_raw.trim()));
                }
                let safe_url = sanitize_url(url_raw, true, &mut ctx.audits);
                html.push_str("<img src=\"");
                escape_html(&safe_url, html);
                html.push_str("\" alt=\"");
                escape_html(alt_trimmed, html);
                html.push('"');
                if let Some(title) = title_opt {
                    html.push_str(" title=\"");
                    escape_html(title, html);
                    html.push('"');
                }
                html.push('>');
                plain.push_str(alt_trimmed);
                i = end_pos;
                continue;
            }
        }

        // 4. Link [text](url)
        if b == b'[' && !in_link && depth < MAX_INLINE_DEPTH && can_scan {
            if let Some((label, url_raw, title_opt, end_pos)) = parse_link_or_image(src, i) {
                let safe_url = sanitize_url(url_raw, false, &mut ctx.audits);
                ctx.links += 1;
                html.push_str("<a href=\"");
                escape_html(&safe_url, html);
                html.push('"');
                if let Some(title) = title_opt {
                    html.push_str(" title=\"");
                    escape_html(title, html);
                    html.push('"');
                }
                html.push('>');
                render_inline(label, true, depth + 1, ctx, html, plain);
                html.push_str("</a>");
                i = end_pos;
                continue;
            }
        }

        // 5. Strikethrough ~~text~~
        if b == b'~' && i + 1 < len && bytes[i + 1] == b'~' && depth < MAX_INLINE_DEPTH && can_scan {
            if let Some(close_pos) = find_closing_delim_pair(src, i + 2, b'~') {
                let inner = &src[i + 2..close_pos];
                if !inner.is_empty() && !inner.starts_with(' ') && !inner.ends_with(' ') {
                    html.push_str("<del>");
                    render_inline(inner, in_link, depth + 1, ctx, html, plain);
                    html.push_str("</del>");
                    i = close_pos + 2;
                    continue;
                }
            }
        }

        // 6. Bold / Italic (* or _)
        if (b == b'*' || b == b'_') && depth < MAX_INLINE_DEPTH && can_scan {
            let run = bytes[i..].iter().take_while(|&&c| c == b).count();
            let prev_is_word = prev_char(src, i).is_some_and(|c| c.is_alphanumeric());
            let underscore_ok = b != b'_' || !prev_is_word;

            if underscore_ok {
                // Try *** / ___ first
                if run >= 3 {
                    if let Some(close_pos) = find_closing_emph(src, i + 3, b, 3) {
                        let inner = &src[i + 3..close_pos];
                        if valid_emph_inner(inner) {
                            html.push_str("<strong><em>");
                            render_inline(inner, in_link, depth + 1, ctx, html, plain);
                            html.push_str("</em></strong>");
                            i = close_pos + 3;
                            continue;
                        }
                    }
                }
                // Try ** / __
                if run >= 2 {
                    if let Some(close_pos) = find_closing_emph(src, i + 2, b, 2) {
                        let inner = &src[i + 2..close_pos];
                        if valid_emph_inner(inner) {
                            html.push_str("<strong>");
                            render_inline(inner, in_link, depth + 1, ctx, html, plain);
                            html.push_str("</strong>");
                            i = close_pos + 2;
                            continue;
                        }
                    }
                }
                // Try * / _
                if run >= 1 {
                    if let Some(close_pos) = find_closing_emph(src, i + 1, b, 1) {
                        let inner = &src[i + 1..close_pos];
                        if valid_emph_inner(inner) {
                            html.push_str("<em>");
                            render_inline(inner, in_link, depth + 1, ctx, html, plain);
                            html.push_str("</em>");
                            i = close_pos + 1;
                            continue;
                        }
                    }
                }
            }
        }

        // 7. Plain character (HTML-escaped). An opener landing here failed a scan to the end of `src`.
        let scanned = can_scan
            && depth < MAX_INLINE_DEPTH
            && match b {
                b'[' => !in_link,
                b'!' => bytes.get(i + 1) == Some(&b'['),
                b'~' => bytes.get(i + 1) == Some(&b'~'),
                b'*' => true,
                b'_' => !prev_char(src, i).is_some_and(|c| c.is_alphanumeric()),
                _ => false,
            };
        if scanned {
            ctx.charge_inline(len - i);
        }
        let ch = src[i..].chars().next().unwrap();
        escape_html_char(ch, html);
        plain.push(ch);
        i += ch.len_utf8();
    }
}

fn prev_char(src: &str, idx: usize) -> Option<char> {
    if idx == 0 {
        None
    } else {
        src[..idx].chars().next_back()
    }
}

fn valid_emph_inner(inner: &str) -> bool {
    !inner.is_empty()
        && !inner.starts_with(char::is_whitespace)
        && !inner.ends_with(char::is_whitespace)
}

fn find_closing_backticks(bytes: &[u8], start: usize, run_len: usize) -> Option<usize> {
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let count = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if count == run_len {
                return Some(i);
            }
            i += count;
        } else {
            i += 1;
        }
    }
    None
}

fn find_closing_delim_pair(src: &str, start: usize, delim: u8) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut i = start;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some(end) = find_closing_backticks(bytes, i + run, run) {
                i = end + run;
                continue;
            }
            i += run;
            continue;
        }
        if bytes[i] == delim && bytes[i + 1] == delim {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_closing_emph(src: &str, start: usize, delim: u8, want: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    if start >= len || src[start..].starts_with(char::is_whitespace) {
        return None;
    }

    let mut i = start;
    let mut inner_single_open = false;
    let mut inner_double_open = false;

    while i < len {
        if bytes[i] == b'\\' && i + 1 < len {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if let Some(end) = find_closing_backticks(bytes, i + run, run) {
                i = end + run;
                continue;
            }
            i += run;
            continue;
        }
        if bytes[i] == delim {
            let run = bytes[i..].iter().take_while(|&&c| c == delim).count();
            let next_pos = i + run;
            let after_is_word = next_pos < len
                && src[next_pos..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric());
            let underscore_close_ok = delim != b'_' || !after_is_word;
            let before_is_ws = prev_char(src, i).is_some_and(char::is_whitespace);

            if want == 2 && run == 1 {
                inner_single_open = !inner_single_open;
                i += 1;
                continue;
            }
            if want == 1 && run == 2 {
                inner_double_open = !inner_double_open;
                i += 2;
                continue;
            }

            if underscore_close_ok && !before_is_ws {
                if want == 1 && run == 1 {
                    return Some(i);
                }
                if want == 1 && run >= 3 && inner_double_open {
                    // For `*italic **and bold***`, reserve the first `**` to close inner `**`.
                    return Some(i + 2);
                }
                if want == 2 && run == 2 {
                    return Some(i);
                }
                if want == 2 && run >= 3 {
                    // For `**bold *and italic***`, reserve the first `*` to close inner `*`.
                    return Some(if inner_single_open { i + 1 } else { i });
                }
                if want == 3 && run >= 3 {
                    return Some(i);
                }
            }
            i += run;
            continue;
        }
        i += 1;
    }
    None
}

fn parse_link_or_image(src: &str, open_bracket: usize) -> Option<(&str, &str, Option<&str>, usize)> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    if open_bracket >= len || bytes[open_bracket] != b'[' {
        return None;
    }

    // Find matching `]` respecting nesting, escapes, and code spans.
    let mut i = open_bracket + 1;
    let mut bracket_depth = 1usize;
    while i < len && bracket_depth > 0 {
        match bytes[i] {
            b'\\' if i + 1 < len => {
                i += 2;
                continue;
            }
            b'`' => {
                let run = bytes[i..].iter().take_while(|&&c| c == b'`').count();
                if let Some(end) = find_closing_backticks(bytes, i + run, run) {
                    i = end + run;
                    continue;
                }
                i += run;
                continue;
            }
            b'[' => bracket_depth += 1,
            b']' => {
                bracket_depth -= 1;
                if bracket_depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    if bracket_depth != 0 {
        return None;
    }
    let close_bracket = i;
    if close_bracket + 1 >= len || bytes[close_bracket + 1] != b'(' {
        return None;
    }

    let label = &src[open_bracket + 1..close_bracket];
    let dest_start = close_bracket + 2;

    // Parse destination and optional title up to matching `)`.
    let mut j = dest_start;
    while j < len && matches!(bytes[j], b' ' | b'\t') {
        j += 1;
    }
    if j >= len {
        return None;
    }

    let url_raw: &str;
    if bytes[j] == b'<' {
        let angle_start = j + 1;
        j += 1;
        while j < len && bytes[j] != b'>' && bytes[j] != b'\n' {
            if bytes[j] == b'\\' && j + 1 < len {
                j += 2;
                continue;
            }
            j += 1;
        }
        if j >= len || bytes[j] != b'>' {
            return None;
        }
        url_raw = &src[angle_start..j];
        j += 1;
    } else {
        let u_start = j;
        let mut paren_depth = 0usize;
        while j < len {
            match bytes[j] {
                b'\\' if j + 1 < len => {
                    j += 2;
                    continue;
                }
                b'(' => paren_depth += 1,
                b')' => {
                    if paren_depth == 0 {
                        break;
                    }
                    paren_depth -= 1;
                }
                b' ' | b'\t' | b'\n' => break,
                _ => {}
            }
            j += 1;
        }
        url_raw = &src[u_start..j];
    }

    while j < len && matches!(bytes[j], b' ' | b'\t') {
        j += 1;
    }

    let mut title_opt = None;
    if j < len && (bytes[j] == b'"' || bytes[j] == b'\'') {
        let quote = bytes[j];
        let t_start = j + 1;
        j += 1;
        while j < len && bytes[j] != quote {
            if bytes[j] == b'\\' && j + 1 < len {
                j += 2;
                continue;
            }
            j += 1;
        }
        if j >= len || bytes[j] != quote {
            return None;
        }
        title_opt = Some(&src[t_start..j]);
        j += 1;
        while j < len && matches!(bytes[j], b' ' | b'\t') {
            j += 1;
        }
    }

    if j >= len || bytes[j] != b')' {
        return None;
    }

    Some((label, url_raw, title_opt, j + 1))
}

// ---------------------------------------------------------------------------
// Security: URL sanitization & HTML escaping
// ---------------------------------------------------------------------------

fn sanitize_url(raw: &str, is_image: bool, audits: &mut Vec<String>) -> String {
    let trimmed = raw.trim();
    let normalized = normalize_url_for_scheme_check(trimmed);

    if let Some(colon_idx) = normalized.find(':') {
        let before_colon = &normalized[..colon_idx];
        // A URI scheme contains only ASCII alphanumeric, '+', '-', '.' (no '/', '?', '#').
        let is_scheme = !before_colon.is_empty()
            && before_colon
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        if is_scheme {
            // Allowlist: file:, blob:, ms-msdt: and other schemes can reach local files or launch apps.
            match before_colon {
                "http" | "https" | "mailto" | "tel" => {}
                "data" => {
                    let allowed_image = is_image
                        && (normalized.starts_with("data:image/png;")
                            || normalized.starts_with("data:image/jpeg;")
                            || normalized.starts_with("data:image/jpg;")
                            || normalized.starts_with("data:image/gif;")
                            || normalized.starts_with("data:image/webp;"));
                    if !allowed_image {
                        audits.push("Blocked unsafe data: URL (replaced with #)".to_string());
                        return "#".to_string();
                    }
                }
                other => {
                    audits.push(format!("Blocked unsafe {other}: URL (replaced with #)"));
                    return "#".to_string();
                }
            }
        }
    }

    // Strip ASCII control chars from kept URLs.
    trimmed
        .chars()
        .filter(|&c| !(c as u32 <= 0x1f || c as u32 == 0x7f))
        .collect()
}

fn normalize_url_for_scheme_check(raw: &str) -> String {
    let decoded = decode_basic_entities(raw);
    let mut out = String::with_capacity(decoded.len());
    for c in decoded.chars() {
        let code = c as u32;
        if code <= 0x20 || code == 0x7f {
            continue;
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

fn decode_basic_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi_rel) = bytes[i + 1..].iter().take(12).position(|&b| b == b';') {
                let entity = &s[i + 1..i + 1 + semi_rel];
                if let Some(ch) = decode_entity(entity) {
                    out.push(ch);
                    i += semi_rel + 2;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_entity(entity: &str) -> Option<char> {
    if let Some(num) = entity.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        return char::from_u32(code);
    }
    match entity.to_ascii_lowercase().as_str() {
        "colon" => Some(':'),
        "tab" => Some('\t'),
        "newline" => Some('\n'),
        _ => None,
    }
}

fn escape_html(s: &str, out: &mut String) {
    for ch in s.chars() {
        escape_html_char(ch, out);
    }
}

fn escape_html_char(ch: char, out: &mut String) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '"' => out.push_str("&quot;"),
        '\'' => out.push_str("&#39;"),
        _ => out.push(ch),
    }
}

// ---------------------------------------------------------------------------
// Slugs, numbers & JSON serialization
// ---------------------------------------------------------------------------

fn slugify(plain: &str) -> String {
    let mut out = String::with_capacity(plain.len());
    let mut prev_dash = false;
    for ch in plain.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "section".to_string()
    } else {
        out
    }
}

fn unique_slug(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}-{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn plural(n: usize, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("{} {singular}", fmt_num(n))
    } else {
        format!("{} {plural}", fmt_num(n))
    }
}

fn fmt_num(n: usize) -> String {
    let s = n.to_string();
    let len = s.len();
    if len <= 3 {
        return s;
    }
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (len - idx) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn ok_json(title: &str, description: &str, output: &str, notes: &[String]) -> String {
    let mut buf = String::with_capacity(output.len() + 256);
    buf.push_str("{\"ok\":true,\"item\":{\"title\":\"");
    escape_json(title, &mut buf);
    buf.push_str("\",\"description\":\"");
    escape_json(description, &mut buf);
    buf.push_str("\",\"output\":\"");
    escape_json(output, &mut buf);
    buf.push_str("\",\"notes\":[");
    for (idx, note) in notes.iter().enumerate() {
        if idx > 0 {
            buf.push(',');
        }
        buf.push('"');
        escape_json(note, &mut buf);
        buf.push('"');
    }
    buf.push_str("]}}");
    buf
}

fn error_json(code: &str, message: &str) -> String {
    let mut buf = String::with_capacity(code.len() + message.len() + 64);
    buf.push_str("{\"ok\":false,\"error\":{\"code\":\"");
    escape_json(code, &mut buf);
    buf.push_str("\",\"message\":\"");
    escape_json(message, &mut buf);
    buf.push_str("\"}}");
    buf
}

fn escape_json(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_and_duplicate_slugs() {
        let md = "# Intro\n## Setup\n## Setup\n## Setup ###\n### Deep Dive!";
        let res = compile_markdown(md);
        assert_eq!(res.headings.len(), 5);
        assert_eq!(res.headings[0].slug, "intro");
        assert_eq!(res.headings[1].slug, "setup");
        assert_eq!(res.headings[2].slug, "setup-2");
        assert_eq!(res.headings[3].slug, "setup-3");
        assert_eq!(res.headings[4].slug, "deep-dive");
        assert!(res.html.contains("<h1 id=\"intro\">Intro</h1>"));
        assert!(res.html.contains("<h2 id=\"setup-2\">Setup</h2>"));
        assert!(res.html.contains("<h2 id=\"setup-3\">Setup</h2>"));
        assert!(res.html.contains("<h3 id=\"deep-dive\">Deep Dive!</h3>"));
        assert!(res.audit_notes.is_empty());
    }

    #[test]
    fn heading_skip_audit_and_toc_mode() {
        let md = "# Main Title\n\n### Skipped Sub\n\nBody text here.";
        let res = compile_markdown(md);
        assert_eq!(res.audit_notes.len(), 1);
        assert!(res.audit_notes[0].contains("H1 → H3"));

        assert!(res.toc.contains("<nav class=\"toc\">"));
        assert!(res.toc.contains("<a href=\"#main-title\">Main Title</a>"));
        assert!(res.toc.contains("<a href=\"#skipped-sub\">Skipped Sub</a>"));

        let json = run_markdown(md, "toc");
        assert!(json.contains("\"ok\":true"));
        assert!(json.contains("H1 #main-title — Main Title"));
        assert!(json.contains("H3 #skipped-sub — Skipped Sub"));
        assert!(json.contains("H1 → H3"));
    }

    #[test]
    fn gfm_table_with_alignment_and_escaped_pipe() {
        let md = "\
| Name | Role | Score |
| :--- | :---: | ---: |
| Alice | **Admin** | 99 |
| Bob | `a|b` | 42 |
| Carol | A\\|B | 10 |";
        let res = compile_markdown(md);
        assert!(res.html.contains("<table>"));
        assert!(res
            .html
            .contains("<th style=\"text-align:left\">Name</th>"));
        assert!(res
            .html
            .contains("<th style=\"text-align:center\">Role</th>"));
        assert!(res
            .html
            .contains("<th style=\"text-align:right\">Score</th>"));
        assert!(res
            .html
            .contains("<td style=\"text-align:center\"><strong>Admin</strong></td>"));
        assert!(res
            .html
            .contains("<td style=\"text-align:center\"><code>a|b</code></td>"));
        assert!(res
            .html
            .contains("<td style=\"text-align:center\">A|B</td>"));
    }

    #[test]
    fn fenced_code_blocks_escape_script_and_support_tildes() {
        let md = "```html\n<script>alert(\"xss\")</script>\n```\n\n~~~rust\nfn main() { println!(\"hi\"); }\n~~~";
        let res = compile_markdown(md);
        assert_eq!(res.stats.code_blocks, 2);
        assert!(res.html.contains(
            "<pre><code class=\"language-html\">&lt;script&gt;alert(&quot;xss&quot;)&lt;/script&gt;</code></pre>"
        ));
        assert!(res.html.contains("<pre><code class=\"language-rust\">"));
        assert!(!res.html.contains("<script>"));
    }

    #[test]
    fn task_lists_nested_lists_and_ordered_start() {
        let md = "\
- [x] Done task
- [ ] Pending task
  - Nested bullet
  - Second nested

3. Third item
4. Fourth item";
        let res = compile_markdown(md);
        assert!(res.html.contains(
            "<li class=\"task-list-item\"><input type=\"checkbox\" checked disabled> Done task</li>"
        ));
        assert!(res.html.contains(
            "<li class=\"task-list-item\"><input type=\"checkbox\" disabled> Pending task\n<ul>\n<li>Nested bullet</li>\n<li>Second nested</li>\n</ul>\n</li>"
        ));
        assert!(res.html.contains("<ol start=\"3\">"));
        assert!(res.html.contains("<li>Third item</li>"));
    }

    #[test]
    fn xss_url_blocking_and_raw_html_escaping() {
        let md = "\
Raw <script>evil()</script> and <img src=x onerror=alert(1)>.

[Click](javascript:alert(1))
[Obfuscated](&#106;avascript:alert(2))
[VB](vbscript:msgbox(1))
[DataLink](data:text/html,<script>alert(3)</script>)
![](data:image/svg+xml;utf8,<svg/onload=alert(4)>)
![Safe](data:image/png;base64,iVBORw0KGgo=)
[Good](https://dee.ink/tools)";
        let res = compile_markdown(md);
        assert!(!res.html.contains("<script>"));
        assert!(!res.html.contains("<img src=x"));
        assert!(res
            .html
            .contains("&lt;script&gt;evil()&lt;/script&gt; and &lt;img src=x onerror=alert(1)&gt;"));
        assert!(!res.html.contains("javascript:"));
        assert!(!res.html.contains("vbscript:"));
        assert!(!res.html.contains("data:text/html"));
        assert!(!res.html.contains("data:image/svg+xml"));
        assert!(res.html.contains("<a href=\"#\">Click</a>"));
        assert!(res.html.contains("<a href=\"#\">Obfuscated</a>"));
        assert!(res.html.contains("<a href=\"#\">VB</a>"));
        assert!(res.html.contains("<a href=\"#\">DataLink</a>"));
        assert!(res.html.contains("<img src=\"#\" alt=\"\">"));
        assert!(res
            .html
            .contains("<img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"Safe\">"));
        assert!(res
            .html
            .contains("<a href=\"https://dee.ink/tools\">Good</a>"));
        assert!(res
            .audit_notes
            .iter()
            .any(|n| n.contains("javascript:")));
        assert!(res.audit_notes.iter().any(|n| n.contains("vbscript:")));
        assert!(res.audit_notes.iter().any(|n| n.contains("data:")));
        assert!(res
            .audit_notes
            .iter()
            .any(|n| n.contains("Image missing alt text")));
    }

    #[test]
    fn nested_inline_formatting_and_underscores() {
        let md = "Use **bold *and italic* with `code`** plus ~~**gone**~~ and snake_case_id plus ***both*** and **bold *tail*** and *italic **tail***.";
        let res = compile_markdown(md);
        assert_eq!(
            res.html,
            "<p>Use <strong>bold <em>and italic</em> with <code>code</code></strong> plus <del><strong>gone</strong></del> and snake_case_id plus <strong><em>both</em></strong> and <strong>bold <em>tail</em></strong> and <em>italic <strong>tail</strong></em>.</p>"
        );
    }

    #[test]
    fn blockquotes_and_horizontal_rules() {
        let md = "> Outer quote\n> > Nested **quote**\n\n---\n\n***\n\n___";
        let res = compile_markdown(md);
        assert!(res.html.contains("<blockquote>\n<p>Outer quote</p>\n<blockquote>\n<p>Nested <strong>quote</strong></p>\n</blockquote>\n</blockquote>"));
        assert_eq!(res.html.matches("<hr>").count(), 3);
    }

    #[test]
    fn analytics_word_count_and_reading_time() {
        let body = vec!["word"; 250].join(" ");
        let md = format!("# Heading\n\n{body}\n\n[Link](https://example.com)");
        let res = compile_markdown(&md);
        assert_eq!(res.stats.words, 252); // "Heading" + 250 + "Link"
        assert_eq!(res.stats.reading_minutes, 2); // ceil(252 / 220) == 2
        assert_eq!(res.stats.headings, 1);
        assert_eq!(res.stats.links, 1);
        assert_eq!(res.stats.chars, md.chars().count());
    }

    #[test]
    fn invalid_mode_returns_error_json() {
        let json = run_markdown("# Hi", "xml");
        assert!(json.contains("\"ok\":false"));
        assert!(json.contains("\"code\":\"invalid_mode\""));
    }

    #[test]
    fn lone_colon_delimiter_is_not_a_table() {
        for delim in ["| : |", "| :: |", "|:|"] {
            let html = compile_markdown(&format!("| a |\n{delim}")).html;
            assert!(!html.contains("<table"), "{delim}");
        }
        assert!(compile_markdown("| a |\n| :-: |").html.contains("<table"));
    }

    #[test]
    fn unclosed_inline_markers_stay_linear() {
        for unit in ["[", "__a ", "![", "a *b", "[a](b"] {
            let input = unit.repeat(250_000 / unit.len());
            let t0 = std::time::Instant::now();
            let res = compile_markdown(&input);
            assert!(t0.elapsed().as_millis() < 2000, "{unit:?} took {:?}", t0.elapsed());
            assert!(!res.html.is_empty());
        }
        // A large normal document keeps its formatting.
        let doc = "Some **bold**, _em_ and [a link](https://dee.ink) with `code`.\n\n".repeat(3000);
        let html = compile_markdown(&doc).html;
        assert_eq!(html.matches("<strong>bold</strong>").count(), 3000);
        assert_eq!(html.matches("<a href=\"https://dee.ink\">").count(), 3000);
    }

    #[test]
    fn only_web_url_schemes_are_kept() {
        let res = compile_markdown(
            "[f](file:///etc/passwd) [b](blob:https://dee.ink/1) ![i](filesystem:x) [m](ms-msdt:x) \
             [h](HTTPS://dee.ink) [r](/docs#a) [q](?a:b) [e](mailto:a@b.c) [t](tel:+1)",
        );
        for bad in ["file:", "blob:", "filesystem:", "ms-msdt:"] {
            assert!(!res.html.contains(bad), "{bad} kept: {}", res.html);
        }
        for good in ["HTTPS://dee.ink", "/docs#a", "?a:b", "mailto:a@b.c", "tel:+1"] {
            assert!(res.html.contains(&format!("href=\"{good}\"")), "{good} lost: {}", res.html);
        }
    }
}
