//! Static ReDoS Complexity Analyzer + Witness Synthesizer.
//! Combines AST structural rules (nested quantifiers, polynomial chains, overlapping negated scans)
//! with exact NFA Product-Graph EDA (Exponential Degree of Ambiguity) verification.

use alloc::string::String;
use alloc::vec::Vec;

use crate::ast::{AssertKind, Charset, Expr, Node, ParsedRegex, QuantMode, Span};
use crate::json::{find_bytes2, push_u32_str, safe_slice};
use crate::nfa::{Inst, Program};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Safe,
    Polynomial,
    Exponential,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Safe => "SAFE",
            Severity::Polynomial => "POLYNOMIAL",
            Severity::Exponential => "EXPONENTIAL",
        }
    }

    pub fn lowercase(self) -> &'static str {
        match self {
            Severity::Safe => "safe",
            Severity::Polynomial => "polynomial",
            Severity::Exponential => "exponential",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    NestedQuantifier,
    NfaEdaCycle,
    AdjacentOverlap,
    OverlappingNegScan,
    UnanchoredPrefix,
    BackrefNonRegular,
}

const RULE_META: [(&str, &str, &str, &str); 6] = [
    (
        "NESTED_QUANTIFIER",
        "Nested quantifier without a disjoint delimiter creates 2^n partitions.",
        "Outer and inner loops share chars with no delimiter.",
        "Flatten nested loop with a disjoint delimiter or use Thompson NFA.",
    ),
    (
        "NFA_EDA_CYCLE",
        "NFA product graph proved two distinct cycles accept the same pump.",
        "Ambiguous loop splits and rejoins on the pump.",
        "Merge overlapping branches or use Thompson NFA.",
    ),
    (
        "ADJACENT_OVERLAPPING_QUANTIFIERS",
        "Overlapping quantifiers slide boundaries across shared chars (O(n^k)).",
        "Adjacent loops slide split points across shared chars.",
        "Merge adjacent overlapping quantifiers or tighten wildcards.",
    ),
    (
        "OVERLAPPING_NEGATED_SCAN",
        "Unanchored scan accepts its own opener and rescans superlinearly.",
        "Repeated openers force scan class across later triggers.",
        "Exclude trigger opener inside the negated scan class.",
    ),
    (
        "UNANCHORED_PREFIX_QUANTIFIER",
        "Unanchored leading quantifier retries from every offset on mismatch.",
        "Engine restarts at each offset and rescans.",
        "Anchor with ^ or \\b, or run on Thompson NFA.",
    ),
    (
        "BACKREFERENCE_NON_REGULAR",
        "Backreference leaves regular languages and disables Thompson NFA.",
        "Backtracker re-matches captured text dynamically.",
        "Replace backreference with a two-pass check or alternation.",
    ),
];

impl RuleKind {
    pub fn code(self) -> &'static str {
        RULE_META[self as usize].0
    }
    pub fn explanation(self) -> &'static str {
        RULE_META[self as usize].1
    }
    pub fn path_hint(self) -> &'static str {
        RULE_META[self as usize].2
    }
    pub fn fallback_rewrite(self) -> &'static str {
        RULE_META[self as usize].3
    }
}

#[derive(Debug, Clone)]
pub struct RedosFinding {
    pub kind: RuleKind,
    pub rule: &'static str,
    pub severity: Severity,
    pub degree: u8,
    pub bound: u16,
    pub span: Span,
    pub witness_prefix: String,
    pub witness_pump: String,
    pub witness_suffix: char,
    pub rewrite_pattern: String,
}

impl RedosFinding {
    pub fn complexity_str(&self) -> String {
        if self.bound >= 100 {
            let mut s = String::from("O(n*");
            push_u32_str(&mut s, self.bound as u32);
            s.push(')');
            s
        } else {
            fmt_complexity(self.severity, self.degree as u32)
        }
    }

    pub fn explanation(&self) -> &'static str {
        self.kind.explanation()
    }

    pub fn ambiguity_path(&self) -> &'static str {
        self.kind.path_hint()
    }

    pub fn rewrite_advice(&self, _pat: &str) -> String {
        if !self.rewrite_pattern.is_empty() {
            let mut s = String::from("Linear rewrite: ");
            s.push_str(&self.rewrite_pattern);
            s
        } else {
            String::from(self.kind.fallback_rewrite())
        }
    }
}

#[derive(Debug, Clone)]
pub struct RedosReport {
    pub severity: Severity,
    pub degree: u32,
    pub safe_in_thompson_nfa: bool,
    pub findings: Vec<RedosFinding>,
    pub nfa_eda_confirmed: bool,
    pub nfa_ida_confirmed: bool,
}

impl RedosReport {
    pub fn complexity(&self) -> String {
        fmt_complexity(self.severity, self.degree)
    }

    pub fn witness_prefix(&self) -> &str {
        self.findings.first().map(|f| f.witness_prefix.as_str()).unwrap_or("")
    }

    pub fn witness_pump(&self) -> &str {
        self.findings.first().map(|f| f.witness_pump.as_str()).unwrap_or("")
    }

    pub fn witness_suffix_str(&self) -> String {
        self.findings.first().map(|f| ch_str(f.witness_suffix)).unwrap_or_default()
    }

    pub fn safe_rewrite(&self, pat: &str) -> String {
        self.findings
            .first()
            .map(|f| f.rewrite_advice(pat))
            .unwrap_or_else(|| String::from("Pattern is linear-time safe; no rewrite needed."))
    }

    pub fn rewrite_pattern(&self) -> &str {
        self.findings.first().map(|f| f.rewrite_pattern.as_str()).unwrap_or("")
    }

    pub fn witness_preview(&self) -> String {
        let pump = self.witness_pump();
        if pump.is_empty() {
            return String::new();
        }
        let pre = self.witness_prefix();
        let rep = if self.severity == Severity::Exponential { 24 } else { 16 };
        let mut s = String::with_capacity(pre.len() + pump.len() * rep + 1);
        s.push_str(pre);
        for _ in 0..rep {
            s.push_str(pump);
        }
        if let Some(f) = self.findings.first() {
            s.push(f.witness_suffix);
        }
        s
    }
}

pub fn fmt_complexity(sev: Severity, deg: u32) -> String {
    match sev {
        Severity::Exponential => String::from("O(2^n)"),
        Severity::Safe => String::from("O(n)"),
        Severity::Polynomial => {
            let mut s = String::from("O(n^");
            push_u32_str(&mut s, deg.max(2));
            s.push(')');
            s
        }
    }
}

pub fn analyze(parsed: &ParsedRegex, prog: Option<&Program>) -> RedosReport {
    let mut ctx = Analyzer {
        src: &parsed.pattern,
        findings: Vec::new(),
        max_poly_degree: 1,
        anchored_start: is_anchored_start(&parsed.root),
    };

    let mut prefix_buf = String::new();
    ctx.walk(&parsed.root, 0, &mut prefix_buf, Charset::EMPTY);

    let (nfa_eda, nfa_witness) = match prog {
        Some(p) if !parsed.has_possessive && p.linear_eligible && p.insts.len() <= 256 => {
            check_nfa_eda(p)
        }
        _ => (false, None),
    };

    if nfa_eda && !ctx.findings.iter().any(|f| f.severity == Severity::Exponential) {
        let pump = nfa_witness.unwrap_or_else(|| String::from("a"));
        ctx.push(RuleKind::NfaEdaCycle, Severity::Exponential, 0, 0, parsed.root.span, String::new(), pump, '!', String::new());
    }

    for i in 1..ctx.findings.len() {
        let mut j = i;
        while j > 0 {
            let swap = (ctx.findings[j].severity > ctx.findings[j - 1].severity)
                || (ctx.findings[j].severity == ctx.findings[j - 1].severity
                    && ctx.findings[j].span.start < ctx.findings[j - 1].span.start);
            if swap {
                ctx.findings.swap(j, j - 1);
                j -= 1;
            } else {
                break;
            }
        }
    }

    let worst = ctx.findings.first().map(|f| f.severity).unwrap_or(Severity::Safe);
    let degree = match worst {
        Severity::Exponential => 0,
        Severity::Polynomial => ctx.max_poly_degree.max(2),
        Severity::Safe => 1,
    };

    RedosReport {
        severity: worst,
        degree,
        safe_in_thompson_nfa: !parsed.has_lookaround && !parsed.has_backref,
        nfa_eda_confirmed: nfa_eda,
        nfa_ida_confirmed: worst >= Severity::Polynomial,
        findings: ctx.findings,
    }
}

struct Analyzer<'a> {
    src: &'a str,
    findings: Vec<RedosFinding>,
    max_poly_degree: u32,
    anchored_start: bool,
}

impl<'a> Analyzer<'a> {
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        kind: RuleKind,
        severity: Severity,
        degree: u8,
        bound: u16,
        span: Span,
        witness_prefix: String,
        witness_pump: String,
        witness_suffix: char,
        rewrite_pattern: String,
    ) {
        if self.findings.iter().any(|f| f.span == span && f.kind == kind) {
            return;
        }
        self.findings.push(RedosFinding {
            kind,
            rule: kind.code(),
            severity,
            degree,
            bound,
            span,
            witness_prefix,
            witness_pump,
            witness_suffix,
            rewrite_pattern,
        });
    }

    fn walk(&mut self, node: &Node, depth: usize, prefix: &mut String, follow: Charset) {
        match &node.kind {
            Expr::Repeat { inner, max, mode, .. } => {
                if !matches!(mode, QuantMode::Possessive) && max.map(|m| m >= 10).unwrap_or(true) {
                    let (first_q, q_chars, _) = exposed_quant(inner);
                    if let Some(q_node) = first_q {
                        if !has_mandatory_disjoint_delimiter(inner) {
                            let wch = q_chars.pick_witness().unwrap_or('a');
                            let suffix = q_chars.union(follow).pick_non_member();
                            let rw_pat = suggest_nested_rewrite_pat(self.src, node, inner, q_node);
                            self.push(
                                RuleKind::NestedQuantifier,
                                Severity::Exponential,
                                0,
                                0,
                                node.span,
                                prefix.clone(),
                                ch_str(wch),
                                suffix,
                                rw_pat,
                            );
                        }
                    }
                }
                self.walk(inner, depth + 1, prefix, follow.union(node_chars(inner, 0)));
            }
            Expr::Seq(items) => {
                self.check_sequence_polynomials(items, prefix, follow, depth == 0);
                let saved_len = prefix.len();
                for (i, item) in items.iter().enumerate() {
                    let nf = if i + 1 < items.len() { seq_first(&items[i + 1..], follow) } else { follow };
                    self.walk(item, depth + 1, prefix, nf);
                    if prefix.len() < 48 {
                        sample_into(item, prefix);
                    }
                }
                prefix.truncate(saved_len);
            }
            Expr::Alt(branches) => {
                for b in branches {
                    self.walk(b, depth + 1, prefix, follow);
                }
            }
            Expr::Group { inner, .. } => self.walk(inner, depth, prefix, follow),
            Expr::Lookaround { inner, .. } => self.walk(inner, depth + 1, prefix, Charset::EMPTY),
            Expr::Backref(_) => {
                self.max_poly_degree = self.max_poly_degree.max(2);
                self.push(RuleKind::BackrefNonRegular, Severity::Polynomial, 2, 0, node.span, prefix.clone(), String::from("a"), '!', String::new());
            }
            _ => {}
        }
    }

    fn check_sequence_polynomials(&mut self, items: &[Node], prefix: &str, follow: Charset, is_top: bool) {
        let mut loops = [(0usize, Charset::EMPTY); 64];
        let mut n_loops = 0usize;
        for (i, item) in items.iter().enumerate() {
            if n_loops < 64 {
                if let Some((cs, true, _)) = extract_scan_loop(item) {
                    loops[n_loops] = (i, cs);
                    n_loops += 1;
                }
            }
        }

        let mut cs_idx = 0usize;
        while cs_idx + 1 < n_loops {
            let mut ce_idx = cs_idx;
            let mut shared = loops[cs_idx].1;
            let mut pump_mid = String::new();
            while ce_idx + 1 < n_loops {
                let (ia, ca) = loops[ce_idx];
                let (ib, cb) = loops[ce_idx + 1];
                let between = &items[(ia + 1)..ib];
                if ca.intersect(cb).is_empty()
                    || between.iter().any(|b| matches!(b.kind, Expr::Assert(AssertKind::StartText | AssertKind::EndText)))
                {
                    break;
                }
                let ok = if between.is_empty() {
                    node_chars(&items[ia], 1).overlaps(node_chars(&items[ib], 0))
                } else {
                    between.iter().all(|b| {
                        is_nullable(b) || (!node_chars(b, 2).is_empty() && node_chars(b, 2).is_subset_of(ca) && node_chars(b, 2).is_subset_of(cb))
                    })
                };
                if !ok {
                    break;
                }
                if !between.is_empty() && pump_mid.is_empty() {
                    for b in between {
                        sample_into(b, &mut pump_mid);
                    }
                }
                shared = shared.intersect(cb);
                ce_idx += 1;
            }

            let chain_len = ce_idx - cs_idx + 1;
            if chain_len >= 2 {
                let (first_idx, last_idx) = (loops[cs_idx].0, loops[ce_idx].0);
                let deg = chain_len as u32;
                self.max_poly_degree = self.max_poly_degree.max(deg);
                let span = Span::new(items[first_idx].span.start, items[last_idx].span.end);
                let pump = if !pump_mid.is_empty() { pump_mid } else { ch_str(shared.pick_witness().unwrap_or('a')) };
                let tail_cs = if last_idx + 1 < items.len() { seq_first(&items[last_idx + 1..], follow) } else { follow };
                let suffix = shared.union(tail_cs).pick_non_member();
                self.push(RuleKind::AdjacentOverlap, Severity::Polynomial, deg.min(255) as u8, 0, span, String::from(prefix), pump, suffix, String::new());
                cs_idx = ce_idx + 1;
            } else {
                cs_idx += 1;
            }
        }

        if !is_top || self.anchored_start {
            return;
        }

        // Unanchored prefix trigger / overlapping scan check
        for i in 0..items.len() {
            let Some((scan_cs, scan_unbounded, scan_bound)) = extract_scan_loop(&items[i]) else {
                continue;
            };
            if i + 1 >= items.len() || !items[i + 1..].iter().any(|n| !is_nullable(n) && !is_zero_width(n)) {
                continue;
            }
            let leading_unanchored = items[..i].iter().all(|n| {
                is_empty_expr(n)
                    || (scan_cs.contains_char('\n') && is_empty_or_start_line(n))
            });
            if leading_unanchored {
                if scan_unbounded && scan_cs.has_ascii() {
                    let span = Span::new(items[i].span.start, items[items.len() - 1].span.end);
                    if !self.findings.iter().any(|f| f.span.start <= span.start && f.span.end >= span.end) {
                        let pump = ch_str(scan_cs.pick_witness().unwrap_or('a'));
                        let suffix = scan_cs.union(seq_first(&items[i + 1..], follow)).pick_non_member();
                        self.max_poly_degree = self.max_poly_degree.max(2);
                        let rw_pat = if i == 0 {
                            let mut s = String::from("^");
                            s.push_str(self.src);
                            s
                        } else {
                            String::new()
                        };
                        self.push(RuleKind::UnanchoredPrefix, Severity::Polynomial, 2, 0, span, String::new(), pump, suffix, rw_pat);
                    }
                }
                continue;
            }

            let starts_with_line_anchor = items[..i]
                .iter()
                .find(|n| !is_empty_expr(n))
                .map(is_start_line_anchored)
                .unwrap_or(false);
            if starts_with_line_anchor && !scan_cs.contains_char('\n') {
                continue;
            }

            let mut trig = String::new();
            let mut trig_first = Charset::EMPTY;
            let mut fixed_ok = true;
            for p in &items[..i] {
                if is_zero_width(p) {
                    continue;
                }
                if matches!(extract_scan_loop(p), Some((_, true, _))) {
                    fixed_ok = false;
                    break;
                }
                if trig_first.is_empty() {
                    trig_first = node_chars(p, 0);
                }
                sample_into(p, &mut trig);
            }
            if !fixed_ok || trig.is_empty() || !scan_cs.overlaps(trig_first) || (!scan_unbounded && scan_bound < 100) {
                continue;
            }
            if !trig.chars().all(|c| scan_cs.contains_char(c)) {
                continue;
            }

            let span = Span::new(items[0].span.start, items[i].span.end);
            self.max_poly_degree = self.max_poly_degree.max(2);
            let opener = trig.chars().next().unwrap_or('<');
            let scan_text = safe_slice(self.src, items[i].span.start, items[i].span.end);
            let mut rw_pat = String::new();
            if let Some(neg_pos) = find_bytes2(scan_text.as_bytes(), b'[', b'^') {
                let ins = items[i].span.start + neg_pos + 2;
                rw_pat.push_str(safe_slice(self.src, 0, ins));
                if matches!(opener, '[' | ']' | '\\') {
                    rw_pat.push('\\');
                }
                rw_pat.push(opener);
                rw_pat.push_str(safe_slice(self.src, ins, self.src.len()));
            }
            self.push(
                RuleKind::OverlappingNegScan,
                Severity::Polynomial,
                2,
                if scan_unbounded { 0 } else { scan_bound.min(u16::MAX as u32) as u16 },
                span,
                String::new(),
                trig,
                '!',
                rw_pat,
            );
            break;
        }
    }
}

/// Compact stack-allocated NFA Product-Graph EDA Verifier (m <= 64 via u64 bitsets).
#[inline(never)]
fn check_nfa_eda(prog: &Program) -> (bool, Option<String>) {
    let n = prog.insts.len();
    if n == 0 || n > 256 {
        return (false, None);
    }

    let mut sym_pcs = [0u16; 64];
    let mut sym_cs = [Charset::EMPTY; 64];
    let mut m = 0usize;
    for (pc, inst) in prog.insts.iter().enumerate() {
        let cs = match inst {
            Inst::Char { ch, ignore_case } => Charset::from_char(*ch, *ignore_case),
            Inst::Any { dot_all } => Charset::dot(*dot_all),
            Inst::Class(cid) => prog.classes[*cid as usize].to_charset(),
            _ => continue,
        };
        if m >= 64 {
            return (false, None);
        }
        sym_pcs[m] = pc as u16;
        sym_cs[m] = cs;
        m += 1;
    }

    let mut adj = [0u64; 64];
    let mut cnt = [0u8; 256];
    for u in 0..m {
        for c in &mut cnt[..n] {
            *c = 0;
        }
        eps_dfs(prog, (sym_pcs[u] as usize) + 1, &mut cnt, 0);
        for v in 0..m {
            let c = cnt[sym_pcs[v] as usize];
            if c >= 1 {
                adj[u] |= 1u64 << v;
                if v == u && c >= 2 {
                    return (true, Some(ch_str(sym_cs[u].pick_witness().unwrap_or('a'))));
                }
            }
        }
    }

    let mut queue = [0u32; 512];
    for q in 0..m {
        let outs = adj[q];
        if outs.count_ones() < 2 {
            continue;
        }
        let mut vis = [0u64; 64];
        let mut qlen = 0usize;
        for p1 in 0..m {
            if (outs & (1u64 << p1)) == 0 {
                continue;
            }
            for p2 in (p1 + 1)..m {
                if (outs & (1u64 << p2)) == 0 {
                    continue;
                }
                let ov = sym_cs[p1].intersect(sym_cs[p2]);
                if !ov.is_empty() && qlen < 512 {
                    vis[p1] |= 1u64 << p2;
                    let ch = ov.pick_witness().unwrap_or('a') as u32;
                    queue[qlen] = (p1 as u32) | ((p2 as u32) << 6) | (ch << 12);
                    qlen += 1;
                }
            }
        }
        let mut hd = 0usize;
        while hd < qlen {
            let pk = queue[hd];
            hd += 1;
            let (a, b, seed) = ((pk & 63) as usize, ((pk >> 6) & 63) as usize, ((pk >> 12) & 0x7f) as u8 as char);
            let mut oa = adj[a];
            while oa != 0 {
                let na = oa.trailing_zeros() as usize;
                oa &= oa - 1;
                let mut ob = adj[b];
                while ob != 0 {
                    let nb = ob.trailing_zeros() as usize;
                    ob &= ob - 1;
                    if !sym_cs[na].overlaps(sym_cs[nb]) {
                        continue;
                    }
                    if na == q && nb == q {
                        let mut w = ch_str(seed);
                        let c2 = sym_cs[na].pick_witness().unwrap_or('a');
                        if c2 != seed {
                            w.push(c2);
                        }
                        return (true, Some(w));
                    }
                    if na != nb && (vis[na] & (1u64 << nb)) == 0 && qlen < 512 {
                        vis[na] |= 1u64 << nb;
                        queue[qlen] = (na as u32) | ((nb as u32) << 6) | ((seed as u32) << 12);
                        qlen += 1;
                    }
                }
            }
        }
    }

    (false, None)
}

fn eps_dfs(prog: &Program, pc: usize, count: &mut [u8], depth: usize) {
    if pc >= prog.insts.len() || depth > 32 || count[pc] >= 2 {
        return;
    }
    count[pc] += 1;
    match prog.insts[pc] {
        Inst::Jmp(to) => eps_dfs(prog, to as usize, count, depth + 1),
        Inst::Split(x, y) => {
            eps_dfs(prog, x as usize, count, depth + 1);
            eps_dfs(prog, y as usize, count, depth + 1);
        }
        Inst::Save(_) | Inst::Assert(_) => eps_dfs(prog, pc + 1, count, depth + 1),
        _ => {}
    }
}

// --- Zero-Alloc AST Algebra Helpers ---

fn is_empty_expr(node: &Node) -> bool {
    match &node.kind {
        Expr::Empty => true,
        Expr::Group { inner, .. } => is_empty_expr(inner),
        Expr::Seq(items) => items.iter().all(is_empty_expr),
        _ => false,
    }
}

fn is_empty_or_start_line(node: &Node) -> bool {
    match &node.kind {
        Expr::Empty | Expr::Assert(AssertKind::StartLine) => true,
        Expr::Group { inner, .. } => is_empty_or_start_line(inner),
        Expr::Seq(items) => items.iter().all(is_empty_or_start_line),
        _ => false,
    }
}

fn is_start_line_anchored(node: &Node) -> bool {
    match &node.kind {
        Expr::Assert(AssertKind::StartLine) => true,
        Expr::Seq(items) => items
            .iter()
            .find(|n| !is_empty_expr(n))
            .map(is_start_line_anchored)
            .unwrap_or(false),
        Expr::Group { inner, .. } => is_start_line_anchored(inner),
        Expr::Alt(branches) => !branches.is_empty() && branches.iter().all(is_start_line_anchored),
        _ => false,
    }
}

pub fn is_anchored_start(node: &Node) -> bool {
    match &node.kind {
        Expr::Assert(AssertKind::StartText) => true,
        Expr::Seq(items) => items
            .iter()
            .find(|n| !is_empty_expr(n))
            .map(is_anchored_start)
            .unwrap_or(false),
        Expr::Group { inner, .. } => is_anchored_start(inner),
        Expr::Alt(branches) => !branches.is_empty() && branches.iter().all(is_anchored_start),
        _ => false,
    }
}

fn unwrap_group(node: &Node) -> &Node {
    match &node.kind {
        Expr::Group { inner, .. } => unwrap_group(inner),
        _ => node,
    }
}

#[inline]
fn is_zero_width(node: &Node) -> bool {
    is_nullable(node) && node_chars(node, 2).is_empty()
}

pub fn is_nullable(node: &Node) -> bool {
    match &node.kind {
        Expr::Empty | Expr::Assert(_) | Expr::Lookaround { .. } => true,
        Expr::Group { inner, .. } => is_nullable(inner),
        Expr::Seq(items) => items.iter().all(is_nullable),
        Expr::Alt(branches) => branches.iter().any(is_nullable),
        Expr::Repeat { min, inner, .. } => *min == 0 || is_nullable(inner),
        _ => false,
    }
}

pub fn node_chars(node: &Node, mode: u8) -> Charset {
    match &node.kind {
        Expr::Empty | Expr::Assert(_) | Expr::Lookaround { .. } => Charset::EMPTY,
        Expr::Literal { ch, ignore_case } => Charset::from_char(*ch, *ignore_case),
        Expr::Any { dot_all } => Charset::dot(*dot_all),
        Expr::Class(cls) => cls.to_charset(),
        Expr::Backref(_) => Charset::ALL,
        Expr::Group { inner, .. } => node_chars(inner, mode),
        Expr::Repeat { inner, max, .. } => {
            if mode != 2 && *max == Some(0) { Charset::EMPTY } else { node_chars(inner, mode) }
        }
        Expr::Alt(branches) => {
            let mut cs = Charset::EMPTY;
            for b in branches {
                cs = cs.union(node_chars(b, mode));
            }
            cs
        }
        Expr::Seq(items) => {
            let mut cs = Charset::EMPTY;
            if mode == 1 {
                for item in items.iter().rev() {
                    cs = cs.union(node_chars(item, 1));
                    if !is_nullable(item) {
                        return cs;
                    }
                }
            } else {
                for item in items {
                    cs = cs.union(node_chars(item, mode));
                    if mode == 0 && !is_nullable(item) {
                        return cs;
                    }
                }
            }
            cs
        }
    }
}

fn seq_first(items: &[Node], tail: Charset) -> Charset {
    let mut cs = Charset::EMPTY;
    for item in items {
        cs = cs.union(node_chars(item, 0));
        if !is_nullable(item) {
            return cs;
        }
    }
    cs.union(tail)
}

fn exposed_quant(node: &Node) -> (Option<&Node>, Charset, u32) {
    match &node.kind {
        Expr::Repeat { inner, min, max, mode } if !matches!(mode, QuantMode::Possessive) => {
            let (sub_n, mut cs, mut cnt) = exposed_quant(inner);
            if max.map(|m| m > *min && m >= 2).unwrap_or(true) {
                let c = node_chars(inner, 2);
                if !c.is_empty() {
                    cs = cs.union(c);
                    cnt += 1;
                    return (Some(node), cs, cnt);
                }
            }
            (sub_n, cs, cnt)
        }
        Expr::Group { inner, .. } => exposed_quant(inner),
        Expr::Seq(items) | Expr::Alt(items) => {
            let (mut first, mut cs, mut cnt) = (None, Charset::EMPTY, 0);
            for item in items {
                let (n, c, k) = exposed_quant(item);
                if first.is_none() {
                    first = n;
                }
                cs = cs.union(c);
                cnt += k;
            }
            (first, cs, cnt)
        }
        _ => (None, Charset::EMPTY, 0),
    }
}

#[inline(never)]
fn has_mandatory_disjoint_delimiter(inner: &Node) -> bool {
    let Expr::Seq(items) = &unwrap_group(inner).kind else {
        return false;
    };
    let (_, q_chars, q_cnt) = exposed_quant(inner);
    if q_cnt == 0 {
        return true;
    }
    let (mut has_sep, mut prev_cs, mut mand_cnt) = (false, Charset::EMPTY, 0u32);
    for item in items {
        let cs = node_chars(item, 2);
        let mand = !is_nullable(item) && !is_zero_width(item);
        if exposed_quant(item).2 > 0 {
            if prev_cs.overlaps(cs) {
                return false;
            }
            prev_cs = if mand { cs } else { prev_cs.union(cs) };
        } else if mand && !cs.is_empty() && !cs.overlaps(q_chars) {
            has_sep = true;
            prev_cs = Charset::EMPTY;
        }
        if mand && !cs.is_empty() {
            mand_cnt += 1;
        }
    }
    !prev_cs.overlaps(node_chars(inner, 0)) && (has_sep || mand_cnt >= 2)
}

fn extract_scan_loop(node: &Node) -> Option<(Charset, bool, u32)> {
    match &node.kind {
        Expr::Repeat { inner, min, max, mode } if !matches!(mode, QuantMode::Possessive) => {
            let cs = node_chars(inner, 2);
            if cs.is_empty() {
                return None;
            }
            match max {
                None => Some((cs, true, u32::MAX)),
                Some(m) if *m > *min && *m >= 100 => Some((cs, false, *m)),
                _ => None,
            }
        }
        Expr::Group { inner, .. } => extract_scan_loop(inner),
        _ => None,
    }
}

fn sample_into(node: &Node, out: &mut String) {
    match &node.kind {
        Expr::Literal { ch, .. } => out.push(*ch),
        Expr::Any { .. } | Expr::Backref(_) => out.push('a'),
        Expr::Class(cls) => {
            if let Some(c) = cls.to_charset().pick_witness() {
                out.push(c);
            }
        }
        Expr::Group { inner, .. } => sample_into(inner, out),
        Expr::Alt(branches) => {
            if let Some(b) = branches.first() {
                sample_into(b, out);
            }
        }
        Expr::Seq(items) => {
            for item in items {
                sample_into(item, out);
            }
        }
        Expr::Repeat { inner, min, .. } => {
            for _ in 0..(*min).min(4) {
                sample_into(inner, out);
            }
        }
        _ => {}
    }
}

fn suggest_nested_rewrite_pat(src: &str, outer: &Node, inner: &Node, inner_q: &Node) -> String {
    let body = unwrap_group(inner);
    if let Expr::Seq(items) = &body.kind {
        if items.len() == 2 && is_nullable(&items[1]) {
            let a = safe_slice(src, items[0].span.start, items[0].span.end);
            let sep = match &items[1].kind {
                Expr::Repeat { inner, .. } => safe_slice(src, inner.span.start, inner.span.end),
                _ => safe_slice(src, items[1].span.start, items[1].span.end),
            };
            let mut pat = String::from(safe_slice(src, 0, outer.span.start));
            pat.push_str(a);
            pat.push_str("(?:");
            pat.push_str(sep);
            pat.push_str(a);
            pat.push_str(")*");
            pat.push_str(safe_slice(src, outer.span.end, src.len()));
            return pat;
        }
    }
    if body.span == inner_q.span {
        let mut pat = String::from(safe_slice(src, 0, outer.span.start));
        pat.push_str(safe_slice(src, inner_q.span.start, inner_q.span.end));
        pat.push_str(safe_slice(src, outer.span.end, src.len()));
        return pat;
    }
    String::new()
}

fn ch_str(c: char) -> String {
    let mut s = String::new();
    s.push(c);
    s
}
