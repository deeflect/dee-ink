//! Ultra-compact SVG Railroad Diagram & Layered Thompson-NFA Graph Coordinate Emitter.
//! Emits exact pixel coordinates directly to JsonBuf with zero SVG-string formatting overhead.

use alloc::string::String;

use crate::ast::{AssertKind, Expr, GroupKind, LookKind, Node, ParsedRegex, QuantMode, Span};
use crate::json::{push_u32_str, safe_slice, utf8_char_count, JsonBuf};
use crate::nfa::{push_readable_char, Inst, Program};
use crate::redos::{RedosFinding, Severity};

const PAD: i32 = 16;
const NODE_H: i32 = 28;
const GAP_X: i32 = 14;
const GAP_Y: i32 = 12;
const ARC: i32 = 10;
const MAX_VIS_STATES: usize = 80;

#[derive(Clone, Copy)]
struct Metrics {
    w: i32,
    up: i32,
    down: i32,
}

impl Metrics {
    #[inline]
    fn h(self) -> i32 {
        self.up + self.down
    }
}

struct RrEmit<'a> {
    j: &'a mut JsonBuf,
    pat: &'a str,
    findings: &'a [RedosFinding],
    n: usize,
}

impl<'a> RrEmit<'a> {
    #[inline(never)]
    fn open(&mut self, t: &str, risk: &str) {
        if self.n > 0 {
            self.j.ch(',');
        }
        self.n += 1;
        self.j.ch('{');
        self.j.kv_str(false, "t", t);
        self.j.kv_str(true, "risk", risk);
    }

    #[inline(never)]
    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.j.kv_i32(true, "x", x);
        self.j.kv_i32(true, "y", y);
        self.j.kv_i32(true, "w", w);
        self.j.kv_i32(true, "h", h);
    }

    fn node(&mut self, x: i32, y: i32, w: i32, h: i32, kind: &str, label: &str, risk: &str, sp: Span) {
        self.open("n", risk);
        self.rect(x, y, w, h);
        self.j.kv_str(true, "kind", kind);
        self.j.kv_str(true, "label", label);
        self.j.ckey("span");
        self.j.ch('[');
        self.j.usize_val(sp.start);
        self.j.ch(',');
        self.j.usize_val(sp.end);
        self.j.raw("]}");
    }

    fn rbox(&mut self, x: i32, y: i32, w: i32, h: i32, label: &str, risk: &str, dashed: bool) {
        self.open("b", risk);
        self.rect(x, y, w, h);
        self.j.kv_str(true, "label", label);
        self.j.kv_bool(true, "dashed", dashed);
        self.j.ch('}');
    }

    #[inline(never)]
    fn seg(&mut self, t: &str, x1: i32, y1: i32, x2: i32, y2: i32, risk: &str) {
        self.open(t, risk);
        self.j.kv_i32(true, "x1", x1);
        self.j.kv_i32(true, "y1", y1);
        self.j.kv_i32(true, "x2", x2);
        self.j.kv_i32(true, "y2", y2);
        self.j.ch('}');
    }

    fn badge(&mut self, x: i32, y: i32, label: &str, risk: &str) {
        self.open("q", risk);
        self.j.kv_i32(true, "x", x);
        self.j.kv_i32(true, "y", y);
        self.j.kv_str(true, "label", label);
        self.j.ch('}');
    }

    fn risk(&self, span: Span) -> &'static str {
        let mut best = Severity::Safe;
        for f in self.findings {
            if span.start >= f.span.start && span.end <= f.span.end && f.severity > best {
                best = f.severity;
            }
        }
        best.lowercase()
    }
}

pub fn write_railroad_json(out: &mut JsonBuf, parsed: &ParsedRegex, findings: &[RedosFinding]) {
    let pat = parsed.pattern.as_str();
    let m = measure(&parsed.root, pat);
    let start_x = PAD + 24;
    let entry_y = PAD + m.up;
    let total_w = start_x + m.w + 24 + PAD;
    let total_h = (PAD * 2 + m.h()).max(68);

    out.ch('{');
    out.kv_i32(false, "width", total_w);
    out.kv_i32(true, "height", total_h);
    out.kv_i32(true, "entry_y", entry_y);
    out.ckey("items");
    out.ch('[');

    let mut em = RrEmit { j: out, pat, findings, n: 0 };
    em.node(PAD, entry_y - 6, 12, 12, "terminal", "START", "safe", Span::new(0, 0));
    em.seg("h", PAD + 12, entry_y, start_x, entry_y, "safe");
    let placed_w = em.place(&parsed.root, start_x, entry_y);
    let end_rail = start_x + placed_w;
    em.seg("h", end_rail, entry_y, end_rail + 12, entry_y, "safe");
    em.node(end_rail + 12, entry_y - 6, 12, 12, "terminal", "END", "safe", Span::new(pat.len(), pat.len()));

    out.raw("]}");
}

#[inline]
fn pill_w(chars: usize) -> i32 {
    ((chars.min(28) as i32) * 7 + 18).max(32)
}

fn format_quant(min: u32, max: Option<u32>, mode: QuantMode) -> String {
    let mut s = String::new();
    push_u32_str(&mut s, min);
    match max {
        None => s.push('+'),
        Some(n) if n == min => s.push('x'),
        Some(n) => {
            s.push_str("..");
            push_u32_str(&mut s, n);
        }
    }
    if matches!(mode, QuantMode::Lazy) {
        s.push('?');
    } else if matches!(mode, QuantMode::Possessive) {
        s.push('+');
    }
    s
}

fn assert_str(k: AssertKind) -> &'static str {
    match k {
        AssertKind::StartLine | AssertKind::StartText => "^",
        AssertKind::EndLine | AssertKind::EndText => "$",
        AssertKind::WordBoundary => "\\b",
        AssertKind::NonWordBoundary => "\\B",
    }
}

fn emit_atom_kv<'a>(node: &Node, pat: &'a str, scratch: &'a mut String) -> (&'static str, &'a str) {
    match &node.kind {
        Expr::Empty => ("meta", "eps"),
        Expr::Literal { ch, ignore_case } => {
            push_readable_char(scratch, *ch);
            if *ignore_case {
                scratch.push_str(" /i");
            }
            ("literal", scratch.as_str())
        }
        Expr::Any { dot_all } => ("any", if *dot_all { "any (s)" } else { "any (.)" }),
        Expr::Class(cls) => {
            let raw = safe_slice(pat, cls.span.start, cls.span.end);
            if raw.len() <= 22 {
                ("class", raw)
            } else {
                let mut n = 0;
                for ch in raw.chars() {
                    if n >= 22 {
                        scratch.push_str("..");
                        break;
                    }
                    scratch.push(ch);
                    n += 1;
                }
                ("class", scratch.as_str())
            }
        }
        Expr::Assert(k) => ("anchor", assert_str(*k)),
        Expr::Backref(n) => {
            scratch.push('\\');
            push_u32_str(scratch, *n as u32);
            ("meta", scratch.as_str())
        }
        _ => ("meta", "node"),
    }
}

/// Zero-alloc check for adjacent plain unescaped ASCII literals (`>= 2` items).
fn lit_run_end(items: &[Node], i: usize) -> Option<(usize, Span)> {
    let is_plain = |n: &Node, ic: bool| {
        matches!(n.kind, Expr::Literal { ch, ignore_case } if ignore_case == ic && ch >= '!' && ch <= '~' && n.span.end == n.span.start + 1)
    };
    let Expr::Literal { ignore_case, .. } = items[i].kind else {
        return None;
    };
    if !is_plain(&items[i], ignore_case) {
        return None;
    }
    let mut j = i + 1;
    while j < items.len() && j - i < 18 && is_plain(&items[j], ignore_case) && items[j].span.start == items[j - 1].span.end {
        j += 1;
    }
    (j > i + 1).then_some((j, Span::new(items[i].span.start, items[j - 1].span.end)))
}

fn measure(node: &Node, pat: &str) -> Metrics {
    match &node.kind {
        Expr::Seq(items) => {
            if items.is_empty() {
                return Metrics { w: 36, up: NODE_H / 2, down: NODE_H / 2 };
            }
            let (mut total_w, mut max_up, mut max_down, mut i, mut idx) = (0, NODE_H / 2, NODE_H / 2, 0, 0);
            while i < items.len() {
                let m = if let Some((ni, sp)) = lit_run_end(items, i) {
                    i = ni;
                    Metrics { w: pill_w(sp.end - sp.start), up: NODE_H / 2, down: NODE_H / 2 }
                } else {
                    let m = measure(&items[i], pat);
                    i += 1;
                    m
                };
                if idx > 0 {
                    total_w += GAP_X;
                }
                idx += 1;
                total_w += m.w;
                max_up = max_up.max(m.up);
                max_down = max_down.max(m.down);
            }
            Metrics { w: total_w, up: max_up, down: max_down }
        }
        Expr::Alt(branches) => {
            if branches.is_empty() {
                return Metrics { w: 36, up: NODE_H / 2, down: NODE_H / 2 };
            }
            let m0 = measure(&branches[0], pat);
            let (mut max_w, mut down) = (m0.w, m0.down);
            for b in &branches[1..] {
                let m = measure(b, pat);
                max_w = max_w.max(m.w);
                down += GAP_Y + m.h();
            }
            Metrics { w: max_w + ARC * 4, up: m0.up, down }
        }
        Expr::Repeat { inner, min, max, .. } => {
            let m = measure(inner, pat);
            Metrics {
                w: m.w + ARC * 4,
                up: m.up + if *min == 0 { 22 } else { 0 },
                down: m.down + if max.map(|v| v != 1).unwrap_or(true) { 26 } else { 14 },
            }
        }
        Expr::Group { inner, .. } | Expr::Lookaround { inner, .. } => {
            let m = measure(inner, pat);
            Metrics { w: m.w + 24, up: m.up + 22, down: m.down + 12 }
        }
        _ => {
            let chars = match &node.kind {
                Expr::Class(cls) => utf8_char_count(safe_slice(pat, cls.span.start, cls.span.end)).min(24),
                Expr::Literal { ignore_case, .. } => if *ignore_case { 4 } else { 2 },
                Expr::Assert(_) => 2,
                _ => 7,
            };
            Metrics { w: pill_w(chars), up: NODE_H / 2, down: NODE_H / 2 }
        }
    }
}

impl<'a> RrEmit<'a> {
    fn place(&mut self, node: &Node, x: i32, y: i32) -> i32 {
        let risk = self.risk(node.span);
        let pat = self.pat;
        match &node.kind {
            Expr::Seq(items) => {
                let (mut cx, mut i, mut idx) = (x, 0, 0);
                while i < items.len() {
                    if idx > 0 {
                        self.seg("h", cx, y, cx + GAP_X, y, risk);
                        cx += GAP_X;
                    }
                    idx += 1;
                    if let Some((ni, sp)) = lit_run_end(items, i) {
                        let lbl = safe_slice(pat, sp.start, sp.end);
                        let w = pill_w(lbl.len());
                        let r = self.risk(sp);
                        self.node(cx, y - NODE_H / 2, w, NODE_H, "literal", lbl, r, sp);
                        cx += w;
                        i = ni;
                    } else {
                        cx += self.place(&items[i], cx, y);
                        i += 1;
                    }
                }
                cx - x
            }
            Expr::Alt(branches) => {
                if branches.is_empty() {
                    return 0;
                }
                let mut max_w = 32;
                for b in branches {
                    max_w = max_w.max(measure(b, pat).w);
                }
                let total_w = max_w + ARC * 4;
                let (inner_x, right_x) = (x + ARC * 2, x + total_w);
                let mut cur_y = y;
                for (i, b) in branches.iter().enumerate() {
                    let m = measure(b, pat);
                    if i == 0 {
                        self.seg("h", x, y, inner_x, y, risk);
                        let bw = self.place(b, inner_x, cur_y);
                        self.seg("h", inner_x + bw, cur_y, right_x, cur_y, risk);
                        cur_y += m.down + GAP_Y;
                    } else {
                        let by = cur_y + m.up;
                        self.seg("c", x, y, inner_x, by, risk);
                        let bw = self.place(b, inner_x, by);
                        if bw < max_w {
                            self.seg("h", inner_x + bw, by, inner_x + max_w, by, risk);
                        }
                        self.seg("c", inner_x + max_w, by, right_x, y, risk);
                        cur_y = by + m.down + GAP_Y;
                    }
                }
                total_w
            }
            Expr::Repeat { inner, min, max, mode } => {
                let m = measure(inner, pat);
                let total_w = m.w + ARC * 4;
                let (inner_x, right_x) = (x + ARC * 2, x + total_w);
                self.seg("h", x, y, inner_x, y, risk);
                let bw = self.place(inner, inner_x, y);
                self.seg("h", inner_x + bw, y, right_x, y, risk);
                if *min == 0 {
                    self.seg("a", x + 4, y, right_x - 4, y - m.up - 12, risk);
                }
                let q_lbl = format_quant(*min, *max, *mode);
                if max.map(|v| v != 1).unwrap_or(true) {
                    let bot_y = y + m.down + 14;
                    self.seg("a", inner_x + bw + 6, y, inner_x - 6, bot_y, risk);
                    self.badge(inner_x + bw / 2, bot_y + 10, &q_lbl, risk);
                } else {
                    self.badge(inner_x + bw / 2, y + m.down + 12, &q_lbl, risk);
                }
                total_w
            }
            Expr::Group { kind, inner } => {
                let mut lbl = String::new();
                let label = match kind {
                    GroupKind::Capturing(idx) => {
                        lbl.push('#');
                        push_u32_str(&mut lbl, *idx as u32);
                        lbl.as_str()
                    }
                    GroupKind::Named(idx, name) => {
                        lbl.push('#');
                        push_u32_str(&mut lbl, *idx as u32);
                        lbl.push(' ');
                        lbl.push_str(name);
                        lbl.as_str()
                    }
                    GroupKind::NonCapturing => "(?:)",
                };
                self.place_framed(inner, x, y, label, risk, matches!(kind, GroupKind::NonCapturing))
            }
            Expr::Lookaround { kind, inner } => {
                let label = match kind {
                    LookKind::PosAhead => "(?=)",
                    LookKind::NegAhead => "(?!)",
                    LookKind::PosBehind => "(?<=)",
                    LookKind::NegBehind => "(?<!)",
                };
                self.place_framed(inner, x, y, label, risk, true)
            }
            _ => {
                let mut tmp = String::new();
                let (kind, lbl) = emit_atom_kv(node, pat, &mut tmp);
                let w = pill_w(utf8_char_count(lbl));
                self.node(x, y - NODE_H / 2, w, NODE_H, kind, lbl, risk, node.span);
                w
            }
        }
    }

    #[inline(never)]
    fn place_framed(&mut self, inner: &Node, x: i32, y: i32, label: &str, risk: &str, dashed: bool) -> i32 {
        let m = measure(inner, self.pat);
        let total_w = m.w + 24;
        let inner_x = x + 12;
        self.rbox(x + 2, y - m.up - 18, total_w - 4, m.h() + 26, label, risk, dashed);
        self.seg("h", x, y, inner_x, y, risk);
        let bw = self.place(inner, inner_x, y);
        self.seg("h", inner_x + bw, y, x + total_w, y, risk);
        total_w
    }
}

// --- Ultra-Compact Topological Thompson NFA Graph Layout ---

#[inline]
fn inst_targets(inst: &Inst, pc: usize, cap: usize) -> [u16; 2] {
    let fit = |t: usize| if t < cap { t as u16 } else { u16::MAX };
    match *inst {
        Inst::Match => [u16::MAX, u16::MAX],
        Inst::Jmp(to) => [fit(to as usize), u16::MAX],
        Inst::Split(a, b) => [fit(a as usize), fit(b as usize)],
        _ => [fit(pc + 1), u16::MAX],
    }
}

pub fn write_nfa_graph_json(out: &mut JsonBuf, prog_opt: Option<&Program>, pat: &str) {
    let Some(prog) = prog_opt.filter(|p| p.linear_eligible && !p.insts.is_empty()) else {
        out.raw("{\"state_count\":0,\"truncated\":false,\"width\":320,\"height\":80,\"nodes\":[],\"edges\":[]}");
        return;
    };

    let total = prog.insts.len();
    let cap = total.min(MAX_VIS_STATES);
    let mut layer = [u8::MAX; MAX_VIS_STATES];
    layer[0] = 0;
    for pc in 0..cap {
        let cur = if layer[pc] == u8::MAX { pc as u8 } else { layer[pc] };
        layer[pc] = cur;
        for t in inst_targets(&prog.insts[pc], pc, cap) {
            let ti = t as usize;
            if ti > pc && ti < cap && cur + 1 < layer[ti] {
                layer[ti] = cur + 1;
            }
        }
    }

    let mut max_layer = 0usize;
    let mut per_layer = [0u8; MAX_VIS_STATES + 1];
    for &l in &layer[..cap] {
        let li = (l as usize).min(MAX_VIS_STATES);
        max_layer = max_layer.max(li);
        per_layer[li] = per_layer[li].saturating_add(1);
    }
    let mut max_rows = 1i32;
    for &c in &per_layer[..=max_layer] {
        max_rows = max_rows.max(c as i32);
    }

    let (col_step, row_step) = (92, 54);
    let width = ((max_layer + 1) as i32) * col_step + 48;
    let height = (max_rows * row_step + 64).max(120);

    out.ch('{');
    out.kv_u32(false, "state_count", total as u32);
    out.kv_bool(true, "truncated", total > MAX_VIS_STATES);
    out.kv_i32(true, "width", width);
    out.kv_i32(true, "height", height);
    out.ckey("nodes");
    out.ch('[');
    let mut cur_row = [0u8; MAX_VIS_STATES + 1];
    let mut tmp = String::new();
    for pc in 0..cap {
        if pc > 0 {
            out.ch(',');
        }
        let l = (layer[pc] as usize).min(MAX_VIS_STATES);
        let r = cur_row[l] as i32;
        cur_row[l] += 1;
        tmp.clear();
        let (kind, label): (&str, &str) = match prog.insts[pc] {
            Inst::Char { ch, .. } => {
                push_readable_char(&mut tmp, ch);
                ("char", tmp.as_str())
            }
            Inst::Any { dot_all } => ("any", if dot_all { "ANY/s" } else { "." }),
            Inst::Class(id) => (
                "class",
                prog.classes
                    .get(id as usize)
                    .map(|c| safe_slice(pat, c.span.start, c.span.end))
                    .unwrap_or("[..]"),
            ),
            Inst::Assert(k) => ("assert", assert_str(k)),
            Inst::Split(_, _) => ("split", "SPLIT"),
            Inst::Jmp(_) => ("jmp", "JMP"),
            Inst::Save(slot) => {
                tmp.push(if slot & 1 == 0 { 's' } else { 'e' });
                push_u32_str(&mut tmp, (slot >> 1) as u32);
                ("save", tmp.as_str())
            }
            Inst::Match => ("match", "MATCH"),
        };
        out.ch('{');
        out.kv_u32(false, "id", pc as u32);
        out.kv_str(true, "kind", kind);
        out.kv_str(true, "label", label);
        out.kv_i32(true, "x", 44 + (l as i32) * col_step);
        out.kv_i32(true, "y", (height - ((per_layer[l] as i32) - 1) * row_step) / 2 + r * row_step);
        out.ch('}');
    }
    out.ch(']');

    out.ckey("edges");
    out.ch('[');
    let mut en = 0usize;
    for pc in 0..cap {
        let is_consume = matches!(prog.insts[pc], Inst::Char { .. } | Inst::Any { .. } | Inst::Class(_));
        let targets = inst_targets(&prog.insts[pc], pc, cap);
        emit_nfa_edge(out, &mut en, pc as u32, targets[0], is_consume, 0);
        emit_nfa_edge(out, &mut en, pc as u32, targets[1], is_consume, 1);
    }
    out.raw("]}");
}

#[inline(never)]
fn emit_nfa_edge(out: &mut JsonBuf, en: &mut usize, from: u32, target: u16, is_consume: bool, prio: u32) {
    if target == u16::MAX {
        return;
    }
    if *en > 0 {
        out.ch(',');
    }
    *en += 1;
    let ekind = if is_consume {
        "consume"
    } else if (target as u32) <= from {
        "back"
    } else {
        "eps"
    };
    out.ch('{');
    out.kv_u32(false, "from", from);
    out.kv_u32(true, "to", target as u32);
    out.kv_str(true, "kind", ekind);
    out.kv_u32(true, "priority", prio);
    out.ch('}');
}
