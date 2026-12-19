//! Unified Linear-Time O(N * M) Thompson-NFA / PikeVM execution engine.
//!
//! Single compact VM loop serving both full capture-group matching (`slot_count > 0`)
//! and zero-allocation boolean stress runs (`slot_count == 0`).

use alloc::vec;
use alloc::vec::Vec;

use crate::ast::{ascii_fold_eq, is_word_char, AssertKind};
use crate::json::{safe_slice, utf8_char_count};
use crate::nfa::{Inst, Program};

#[derive(Debug, Clone)]
pub struct MatchItem {
    pub start: usize,
    pub end: usize,
    /// Per-capture group `(start, end)` with `(-1, -1)` for unmatched groups.
    pub groups: Vec<(i32, i32)>,
}

#[derive(Debug, Clone)]
pub struct MatchOutput {
    pub matches: Vec<MatchItem>,
    pub nfa_states: usize,
    pub nfa_steps: u64,
    pub max_active_threads: usize,
    pub input_chars: usize,
}

#[derive(Debug, Clone)]
pub struct StressOutput {
    pub matched: bool,
    pub input_bytes: usize,
    pub input_chars: usize,
    pub nfa_states: usize,
    pub nfa_steps: u64,
    pub max_active_threads: usize,
}

struct ThreadList {
    pcs: Vec<u32>,
    slots: Vec<i32>,
    visited: Vec<u32>,
    gen: u32,
}

impl ThreadList {
    fn new(num_states: usize, slot_count: usize) -> Self {
        let cap = num_states.min(64);
        Self {
            pcs: Vec::with_capacity(cap),
            slots: Vec::with_capacity(cap * slot_count),
            visited: vec![0u32; num_states],
            gen: 0,
        }
    }

    #[inline]
    fn clear(&mut self) {
        self.pcs.clear();
        self.slots.clear();
        self.gen += 1;
    }
}

struct EpsilonFrame {
    /// If high bit (`RESTORE_FLAG`) is set, low bits are `slot_idx` and `val` is saved slot value.
    /// Otherwise this is an instruction `pc`.
    tag: u32,
    val: i32,
}

const RESTORE_FLAG: u32 = 0x8000_0000;

#[inline]
fn inst_matches(prog: &Program, inst: &Inst, c: char) -> bool {
    match *inst {
        Inst::Char { ch, ignore_case } => {
            if ignore_case {
                ascii_fold_eq(c, ch)
            } else {
                c == ch
            }
        }
        Inst::Any { dot_all } => dot_all || c != '\n',
        Inst::Class(cid) => prog.classes[cid as usize].matches(c),
        _ => false,
    }
}

/// Stream all non-overlapping leftmost-first matches into a callback (zero MatchItem Vec overhead in WASM).
pub fn find_all_with<F: FnMut(usize, usize, &[i32])>(
    prog: &Program,
    text: &str,
    max_matches: usize,
    mut on_match: F,
) -> (usize, usize, u64, usize, usize) {
    let total_chars = utf8_char_count(text);
    if !prog.linear_eligible || prog.insts.is_empty() {
        return (0, prog.insts.len(), 0, 0, total_chars);
    }

    let slot_count = ((prog.num_groups as usize) + 1) * 2;
    let mut curr = ThreadList::new(prog.insts.len(), slot_count);
    let mut next = ThreadList::new(prog.insts.len(), slot_count);
    let mut stack: Vec<EpsilonFrame> = Vec::with_capacity(64);
    let mut scratch = vec![-1i32; slot_count];
    let mut count = 0usize;
    let mut total_steps = 0u64;
    let mut max_threads = 0usize;

    let mut search_from = 0usize;
    let bytes_len = text.len();

    while search_from <= bytes_len && count < max_matches {
        let (matched, best, steps, peak) = run_once(
            prog,
            text,
            search_from,
            slot_count,
            &mut curr,
            &mut next,
            &mut stack,
            &mut scratch,
        );
        total_steps += steps;
        if peak > max_threads {
            max_threads = peak;
        }
        if !matched {
            break;
        }
        let m_start = best[0].max(0) as usize;
        let m_end = best[1].max(0) as usize;
        on_match(m_start, m_end, &best);
        count += 1;
        if prog.anchored_start {
            break;
        }
        if m_end > search_from {
            search_from = m_end;
        } else if m_end < bytes_len {
            let ch = safe_slice(text, m_end, bytes_len).chars().next().unwrap_or('\0');
            search_from = m_end + ch.len_utf8().max(1);
        } else {
            break;
        }
    }

    (count, prog.insts.len(), total_steps, max_threads, total_chars)
}

/// Find all non-overlapping leftmost-first matches with capture groups (native CLI & tests).
pub fn find_all(prog: &Program, text: &str, max_matches: usize) -> MatchOutput {
    let mut matches = Vec::new();
    let (_, nfa_states, nfa_steps, max_active_threads, input_chars) =
        find_all_with(prog, text, max_matches, |start, end, slots| {
            let mut groups = Vec::with_capacity(slots.len() / 2);
            for g in 0..(slots.len() / 2) {
                let s = slots[g * 2];
                let e = slots[g * 2 + 1];
                groups.push(if s >= 0 && e >= s { (s, e) } else { (-1, -1) });
            }
            matches.push(MatchItem { start, end, groups });
        });
    MatchOutput {
        matches,
        nfa_states,
        nfa_steps,
        max_active_threads,
        input_chars,
    }
}

/// Fast zero-slot linear-time boolean match / stress execution (reuses unified PikeVM core).
pub fn stress_is_match(prog: &Program, text: &str) -> StressOutput {
    if !prog.linear_eligible || prog.insts.is_empty() {
        return StressOutput {
            matched: false,
            input_bytes: text.len(),
            input_chars: utf8_char_count(text),
            nfa_states: prog.insts.len(),
            nfa_steps: 0,
            max_active_threads: 0,
        };
    }

    let mut curr = ThreadList::new(prog.insts.len(), 0);
    let mut next = ThreadList::new(prog.insts.len(), 0);
    let mut stack: Vec<EpsilonFrame> = Vec::with_capacity(64);
    let mut scratch = Vec::new();
    let (matched, _, steps, peak) = run_once(
        prog,
        text,
        0,
        0,
        &mut curr,
        &mut next,
        &mut stack,
        &mut scratch,
    );

    StressOutput {
        matched,
        input_bytes: text.len(),
        input_chars: utf8_char_count(text),
        nfa_states: prog.insts.len(),
        nfa_steps: steps,
        max_active_threads: peak,
    }
}

#[inline]
fn next_char_fast(text: &str, pos: usize) -> Option<(char, usize)> {
    let b = *text.as_bytes().get(pos)?;
    if b < 0x80 {
        Some((b as char, pos + 1))
    } else {
        let ch = safe_slice(text, pos, text.len()).chars().next()?;
        Some((ch, pos + ch.len_utf8()))
    }
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn run_once(
    prog: &Program,
    text: &str,
    search_from: usize,
    slot_count: usize,
    curr: &mut ThreadList,
    next: &mut ThreadList,
    stack: &mut Vec<EpsilonFrame>,
    scratch: &mut [i32],
) -> (bool, Vec<i32>, u64, usize) {
    curr.clear();
    next.clear();
    let mut matched = false;
    let mut best: Vec<i32> = Vec::new();
    let mut steps = 0u64;
    let mut peak = 0usize;

    let mut entry_pc = 0u32;
    if slot_count == 0 {
        while let Some(Inst::Save(_)) = prog.insts.get(entry_pc as usize) {
            entry_pc += 1;
        }
    }

    let bytes_len = text.len();
    let mut prev_ch = if search_from > 0 {
        safe_slice(text, 0, search_from).chars().next_back()
    } else {
        None
    };
    let mut byte_pos = search_from;
    let mut look = next_char_fast(text, byte_pos);

    loop {
        let (cur_ch, next_pos) = match look {
            Some((c, np)) => (Some(c), np),
            None => (None, bytes_len),
        };
        let next_look = if cur_ch.is_some() {
            next_char_fast(text, next_pos)
        } else {
            None
        };
        let next_ch = next_look.map(|(c, _)| c);

        if !matched
            && (!prog.anchored_start || byte_pos == 0)
            && curr.visited.get(entry_pc as usize).copied() != Some(curr.gen)
        {
            for s in scratch.iter_mut() {
                *s = -1;
            }
            add_thread(
                prog,
                curr,
                entry_pc,
                byte_pos,
                prev_ch,
                cur_ch,
                bytes_len,
                slot_count,
                scratch,
                stack,
                &mut steps,
            );
        }

        if curr.pcs.len() > peak {
            peak = curr.pcs.len();
        }
        if curr.pcs.is_empty() && (matched || (prog.anchored_start && byte_pos > 0)) {
            break;
        }

        next.clear();

        let num_curr = curr.pcs.len();
        for ti in 0..num_curr {
            let pc = curr.pcs[ti];
            steps += 1;
            let Some(inst) = prog.insts.get(pc as usize) else {
                continue;
            };
            if matches!(inst, Inst::Match) {
                matched = true;
                if slot_count == 0 {
                    return (true, best, steps, peak);
                }
                let base = ti * slot_count;
                best.clear();
                for k in 0..slot_count {
                    best.push(curr.slots[base + k]);
                }
                break;
            }
            if let Some(c) = cur_ch {
                if inst_matches(prog, inst, c) {
                    if slot_count > 0 {
                        let base = ti * slot_count;
                        for k in 0..slot_count {
                            scratch[k] = curr.slots[base + k];
                        }
                    }
                    add_thread(
                        prog,
                        next,
                        pc + 1,
                        next_pos,
                        cur_ch,
                        next_ch,
                        bytes_len,
                        slot_count,
                        scratch,
                        stack,
                        &mut steps,
                    );
                }
            }
        }

        core::mem::swap(curr, next);
        prev_ch = cur_ch;
        byte_pos = next_pos;
        look = next_look;

        if cur_ch.is_none() {
            break;
        }
    }

    (matched, best, steps, peak)
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn add_thread(
    prog: &Program,
    list: &mut ThreadList,
    start_pc: u32,
    byte_pos: usize,
    prev_ch: Option<char>,
    cur_ch: Option<char>,
    bytes_len: usize,
    slot_count: usize,
    slots: &mut [i32],
    stack: &mut Vec<EpsilonFrame>,
    steps: &mut u64,
) {
    stack.clear();
    let mut pc = start_pc;
    let gen = list.gen;
    loop {
        let idx = pc as usize;
        if let (Some(vis), Some(inst)) = (list.visited.get_mut(idx), prog.insts.get(idx)) {
            if *vis != gen {
                *vis = gen;
                *steps += 1;
                match *inst {
                    Inst::Jmp(to) => {
                        pc = to;
                        continue;
                    }
                    Inst::Split(x, y) => {
                        stack.push(EpsilonFrame { tag: y, val: 0 });
                        pc = x;
                        continue;
                    }
                    Inst::Save(s) => {
                        let si = s as usize;
                        if si < slot_count {
                            if let Some(slot) = slots.get_mut(si) {
                                let old = *slot;
                                *slot = byte_pos as i32;
                                stack.push(EpsilonFrame {
                                    tag: RESTORE_FLAG | (s as u32),
                                    val: old,
                                });
                            }
                        }
                        pc += 1;
                        continue;
                    }
                    Inst::Assert(kind) => {
                        if eval_assert(kind, byte_pos, prev_ch, cur_ch, bytes_len) {
                            pc += 1;
                            continue;
                        }
                    }
                    _ => {
                        list.pcs.push(pc);
                        if slot_count > 0 {
                            list.slots.extend_from_slice(&slots[..slot_count]);
                        }
                    }
                }
            }
        }
        loop {
            match stack.pop() {
                None => return,
                Some(frame) if (frame.tag & RESTORE_FLAG) != 0 => {
                    let si = (frame.tag & !RESTORE_FLAG) as usize;
                    if let Some(slot) = slots.get_mut(si) {
                        *slot = frame.val;
                    }
                }
                Some(frame) => {
                    pc = frame.tag;
                    break;
                }
            }
        }
    }
}

#[inline]
fn eval_assert(
    kind: AssertKind,
    byte_pos: usize,
    prev_ch: Option<char>,
    cur_ch: Option<char>,
    bytes_len: usize,
) -> bool {
    match kind {
        AssertKind::StartText => byte_pos == 0,
        AssertKind::EndText => byte_pos == bytes_len,
        AssertKind::StartLine => byte_pos == 0 || prev_ch == Some('\n'),
        AssertKind::EndLine => byte_pos == bytes_len || cur_ch == Some('\n'),
        AssertKind::WordBoundary => {
            let l = prev_ch.map(is_word_char).unwrap_or(false);
            let r = cur_ch.map(is_word_char).unwrap_or(false);
            l != r
        }
        AssertKind::NonWordBoundary => {
            let l = prev_ch.map(is_word_char).unwrap_or(false);
            let r = cur_ch.map(is_word_char).unwrap_or(false);
            l == r
        }
    }
}
