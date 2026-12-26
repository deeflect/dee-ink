//! `dee-regex` — Zero-dependency pure-Rust linear-time Thompson-NFA/PikeVM regex engine,
//! static ReDoS catastrophic-backtracking analyzer, and pure-SVG Railroad / NFA visualizer.

#![cfg_attr(target_arch = "wasm32", no_std)]
#![cfg_attr(not(target_arch = "wasm32"), forbid(unsafe_code))]

extern crate alloc;

pub mod ast;
pub mod json;
pub mod nfa;
pub mod parser;
pub mod pikevm;
pub mod railroad;
pub mod redos;

#[cfg(not(target_arch = "wasm32"))]
pub mod scanner;

#[cfg(target_arch = "wasm32")]
mod wasm;

use alloc::string::String;

use crate::ast::{Flags, ParsedRegex};
use crate::json::{safe_slice, JsonBuf};
use crate::nfa::{compile, Program};
use crate::parser::parse_regex;
use crate::pikevm::{find_all_with, stress_is_match, UNMATCHED_SLOT};
use crate::railroad::{write_nfa_graph_json, write_railroad_json};
use crate::redos::{analyze, RedosReport};

pub const VERSION: &str = "0.1.0";

#[inline(never)]
fn parse_only(pattern: &str, flags_str: &str) -> Result<ParsedRegex, String> {
    let flags = Flags::parse(flags_str).map_err(|m| error_json("INVALID_FLAGS", m, 0))?;
    parse_regex(pattern, flags).map_err(|e| error_json("PARSE_ERROR", e.message, e.pos))
}

#[inline(never)]
fn prepare_linear(pattern: &str, flags_str: &str) -> Result<(ParsedRegex, Program), String> {
    let parsed = parse_only(pattern, flags_str)?;
    let prog = compile(&parsed).map_err(|e| error_json("COMPILE_ERROR", e.message, 0))?;
    if !prog.linear_eligible {
        return Err(error_json(
            "NON_REGULAR",
            prog.ineligible_reason.unwrap_or("non-regular feature"),
            0,
        ));
    }
    Ok((parsed, prog))
}

/// Parse, compile NFA, run static ReDoS audit, and build Railroad + NFA layouts as compact JSON.
/// Byte-identical between native CLI (`dee-regex graph --json`) and WASM (`wasm_analyze`).
pub fn analyze_json(pattern: &str, flags_str: &str) -> String {
    let parsed = match parse_only(pattern, flags_str) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let (prog_opt, compile_err) = match compile(&parsed) {
        Ok(p) => (Some(p), None),
        Err(e) => (None, Some(e.message)),
    };
    let report = analyze(&parsed, prog_opt.as_ref());

    let mut j = JsonBuf::with_capacity(2048);
    j.ch('{');
    j.kv_bool(false, "ok", true);
    j.kv_str(true, "pattern", pattern);
    j.kv_str(true, "flags", flags_str);
    j.kv_u32(true, "ast_nodes", parsed.ast_nodes as u32);
    j.kv_u32(true, "num_groups", parsed.num_groups as u32);
    j.kv_bool(true, "has_lookaround", parsed.has_lookaround);
    j.kv_bool(true, "has_backref", parsed.has_backref);
    j.kv_bool(true, "linear_eligible", prog_opt.as_ref().map(|p| p.linear_eligible).unwrap_or(false));
    j.kv_u32(true, "nfa_states", prog_opt.as_ref().map(|p| p.insts.len()).unwrap_or(0) as u32);
    if let Some(reason) = compile_err.or_else(|| prog_opt.as_ref().and_then(|p| p.ineligible_reason)) {
        j.kv_str(true, "engine_note", reason);
    }

    j.ckey("redos");
    write_redos_json(&mut j, pattern, &report);
    j.ckey("railroad");
    write_railroad_json(&mut j, &parsed, &report.findings);
    j.ckey("nfa");
    write_nfa_graph_json(&mut j, prog_opt.as_ref(), pattern);
    j.ch('}');
    j.into_string()
}

/// Run static ReDoS check only (compact JSON for `dee-regex check --json`).
pub fn check_json(pattern: &str, flags_str: &str) -> String {
    let flags = match Flags::parse(flags_str) {
        Ok(f) => f,
        Err(msg) => return error_json("INVALID_FLAGS", msg, 0),
    };
    let parsed = match parse_regex(pattern, flags) {
        Ok(p) => p,
        Err(e) => return error_json("PARSE_ERROR", e.message, e.pos),
    };
    let prog = compile(&parsed).ok();
    let report = analyze(&parsed, prog.as_ref());

    let mut j = JsonBuf::with_capacity(512);
    j.ch('{');
    j.kv_bool(false, "ok", true);
    j.kv_str(true, "pattern", pattern);
    j.kv_str(true, "flags", flags_str);
    j.kv_u32(true, "nfa_states", prog.as_ref().map(|p| p.insts.len()).unwrap_or(0) as u32);
    j.ckey("redos");
    write_redos_json(&mut j, pattern, &report);
    j.ch('}');
    j.into_string()
}

/// Run linear-time Thompson-NFA / PikeVM match against `text` and return JSON.
pub fn match_json(pattern: &str, flags_str: &str, text: &str) -> String {
    let (parsed, prog) = match prepare_linear(pattern, flags_str) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let mut mj = JsonBuf::with_capacity(512);
    let mut mn = 0usize;
    let (count, nfa_states, nfa_steps, max_threads, input_chars) =
        find_all_with(&prog, text, 500, |start, end, slots| {
            if mn > 0 {
                mj.ch(',');
            }
            mn += 1;
            mj.ch('{');
            mj.kv_u64(false, "start", start as u64);
            mj.kv_u64(true, "end", end as u64);
            mj.kv_str(true, "text", safe_slice(text, start, end));
            mj.ckey("groups");
            mj.ch('[');
            for gi in 0..(slots.len() / 2) {
                if gi > 0 {
                    mj.ch(',');
                }
                let s = slots[gi * 2];
                let e = slots[gi * 2 + 1];
                mj.ch('{');
                mj.kv_u32(false, "index", gi as u32);
                if let Some((_, name)) = parsed.group_names.iter().find(|(id, _)| *id as usize == gi) {
                    mj.kv_str(true, "name", name);
                }
                let hit = s != UNMATCHED_SLOT && e != UNMATCHED_SLOT && e >= s;
                mj.kv_bool(true, "matched", hit);
                if hit {
                    mj.kv_u64(true, "start", s as u64);
                    mj.kv_u64(true, "end", e as u64);
                    mj.kv_str(true, "text", safe_slice(text, s, e));
                } else {
                    mj.kv_i32(true, "start", -1);
                    mj.kv_i32(true, "end", -1);
                    mj.kv_str(true, "text", "");
                }
                mj.ch('}');
            }
            mj.raw("]}");
        });

    let body = mj.into_string();
    let mut j = JsonBuf::with_capacity(body.len() + 128);
    j.ch('{');
    j.kv_bool(false, "ok", true);
    j.kv_u32(true, "count", count as u32);
    j.kv_u32(true, "nfa_states", nfa_states as u32);
    j.kv_u64(true, "nfa_steps", nfa_steps);
    j.kv_u32(true, "max_active_threads", max_threads as u32);
    j.kv_u64(true, "input_chars", input_chars as u64);
    j.ckey("matches");
    j.ch('[');
    j.raw(&body);
    j.raw("]}");
    j.into_string()
}

/// Execute linear-time Thompson-NFA stress test on `pump.repeat(repeat) + suffix`.
pub fn stress_json(pattern: &str, flags_str: &str, pump: &str, repeat: u32, suffix: &str) -> String {
    let (_, prog) = match prepare_linear(pattern, flags_str) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let capped_rep = (repeat as usize).min(250_000);
    let unit = if pump.is_empty() { "a" } else { pump };
    let mut payload = String::with_capacity(unit.len().saturating_mul(capped_rep).saturating_add(suffix.len()).min(512_016));
    for _ in 0..capped_rep {
        if payload.len() + unit.len() > 512_000 {
            break;
        }
        payload.push_str(unit);
    }
    payload.push_str(suffix);

    let out = stress_is_match(&prog, &payload);
    let mut j = JsonBuf::with_capacity(256);
    j.ch('{');
    j.kv_bool(false, "ok", true);
    j.kv_bool(true, "matched", out.matched);
    j.kv_u32(true, "input_bytes", out.input_bytes as u32);
    j.kv_u32(true, "input_chars", out.input_chars as u32);
    j.kv_u32(true, "nfa_states", out.nfa_states as u32);
    j.kv_u64(true, "nfa_steps", out.nfa_steps);
    j.kv_u32(true, "max_active_threads", out.max_active_threads as u32);
    j.kv_u64(true, "linear_bound", (out.input_chars as u64).saturating_mul(out.nfa_states as u64));
    j.ch('}');
    j.into_string()
}

#[inline(never)]
pub fn write_redos_json(j: &mut JsonBuf, pattern: &str, r: &RedosReport) {
    let comp = r.complexity();
    let suf = r.witness_suffix_str();
    let prev = r.witness_preview();
    let rw = r.safe_rewrite(pattern);
    j.ch('{');
    j.kv_str(false, "severity", r.severity.as_str());
    j.kv_str(true, "complexity", &comp);
    j.kv_u32(true, "degree", r.degree);
    j.kv_bool(true, "safe_in_thompson_nfa", r.safe_in_thompson_nfa);
    j.kv_bool(true, "nfa_eda_confirmed", r.nfa_eda_confirmed);
    j.kv_bool(true, "nfa_ida_confirmed", r.nfa_ida_confirmed);
    j.kv_u32(true, "finding_count", r.findings.len() as u32);
    j.kv_str(true, "witness_prefix", r.witness_prefix());
    j.kv_str(true, "witness_pump", r.witness_pump());
    j.kv_str(true, "witness_suffix", &suf);
    j.kv_str(true, "witness_preview", &prev);
    j.kv_str(true, "safe_rewrite", &rw);
    j.kv_str(true, "rewrite_pattern", r.rewrite_pattern());
    j.ckey("findings");
    j.ch('[');
    for (i, f) in r.findings.iter().enumerate() {
        if i > 0 {
            j.ch(',');
        }
        let fc = f.complexity_str();
        let frw = f.rewrite_advice(pattern);
        j.ch('{');
        j.kv_str(false, "rule", f.rule);
        j.kv_str(true, "severity", f.severity.as_str());
        j.kv_str(true, "complexity", &fc);
        j.kv_u32(true, "span_start", f.span.start as u32);
        j.kv_u32(true, "span_end", f.span.end as u32);
        j.kv_str(true, "subpattern", safe_slice(pattern, f.span.start, f.span.end));
        j.kv_str(true, "explanation", f.explanation());
        j.kv_str(true, "ambiguity_path", f.ambiguity_path());
        j.kv_str(true, "rewrite", &frw);
        j.ch('}');
    }
    j.raw("]}");
}

#[inline(never)]
pub fn error_json(code: &str, msg: &str, pos: usize) -> String {
    let mut j = JsonBuf::with_capacity(128);
    j.ch('{');
    j.kv_bool(false, "ok", false);
    j.kv_str(true, "code", code);
    j.kv_str(true, "error", msg);
    j.kv_u32(true, "pos", pos as u32);
    j.ch('}');
    j.into_string()
}
