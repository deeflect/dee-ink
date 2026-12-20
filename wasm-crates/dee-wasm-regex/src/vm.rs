use crate::ast::{
    eq_char, is_word_char, AssertKind, Ast, CharClass, ParsedPattern, Shorthand,
};
use crate::parser::{ParseError, MAX_GROUPS};

pub const MAX_NFA_STATES: usize = 4096;
/// Compile steps, counting class items. Repeats of empty bodies emit no states, so the state cap alone never trips.
const MAX_COMPILE_WORK: usize = 1 << 20;
pub const MAX_MATCHES: usize = 200;

const MAX_SLOTS: usize = (MAX_GROUPS + 1) * 2;
const UNSET: u32 = u32::MAX;
type Slots = [u32; MAX_SLOTS];
const EMPTY_SLOTS: Slots = [UNSET; MAX_SLOTS];

#[derive(Clone, Debug)]
pub enum Inst {
    Char { ch: char, ci: bool },
    Any,
    Shorthand(Shorthand),
    Class(CharClass),
    Assert(AssertKind),
    Jmp(usize),
    Split(usize, usize),
    Save(usize),
    Match,
}

#[derive(Clone, Debug)]
pub struct Program {
    pub insts: Vec<Inst>,
    pub group_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub groups: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SearchResult {
    pub matches: Vec<Match>,
    pub truncated: bool,
}

impl Program {
    pub fn compile(parsed: &ParsedPattern) -> Result<Self, ParseError> {
        let mut compiler = Compiler {
            insts: Vec::with_capacity(64),
            work: 0,
        };
        compiler.emit(Inst::Save(0))?;
        compiler.compile_ast(&parsed.ast)?;
        compiler.emit(Inst::Save(1))?;
        compiler.emit(Inst::Match)?;
        Ok(Self {
            insts: compiler.insts,
            group_count: parsed.group_count,
        })
    }

    pub fn state_count(&self) -> usize {
        self.insts.len()
    }

    pub fn find_all(&self, text: &str) -> SearchResult {
        let chars: Vec<char> = text.chars().collect();
        let mut vm = PikeVm::new(self.insts.len());
        let mut matches = Vec::new();
        let mut truncated = false;
        let mut search_start = 0usize;

        while search_start <= chars.len() {
            let Some(slots) = vm.find_from(&self.insts, &chars, search_start) else {
                break;
            };

            if matches.len() >= MAX_MATCHES {
                truncated = true;
                break;
            }

            let start = slots[0] as usize;
            let end = slots[1] as usize;
            let matched_text: String = chars[start..end].iter().collect();

            let mut groups = Vec::with_capacity(self.group_count);
            for g in 1..=self.group_count {
                let gs = slots[2 * g];
                let ge = slots[2 * g + 1];
                if gs != UNSET && ge != UNSET && gs <= ge && (ge as usize) <= chars.len() {
                    groups.push(chars[gs as usize..ge as usize].iter().collect());
                } else {
                    groups.push(String::new());
                }
            }

            matches.push(Match {
                start,
                end,
                text: matched_text,
                groups,
            });

            if end > start {
                search_start = end;
            } else {
                search_start = end + 1;
            }
        }

        SearchResult { matches, truncated }
    }
}

struct Compiler {
    insts: Vec<Inst>,
    work: usize,
}

impl Compiler {
    fn emit(&mut self, inst: Inst) -> Result<usize, ParseError> {
        if self.insts.len() >= MAX_NFA_STATES {
            return Err(ParseError::new(
                0,
                format!("pattern expands to more than {MAX_NFA_STATES} NFA states"),
            ));
        }
        let pc = self.insts.len();
        self.insts.push(inst);
        Ok(pc)
    }

    fn compile_ast(&mut self, ast: &Ast) -> Result<(), ParseError> {
        self.work += 1 + if let Ast::Class(cls) = ast { cls.items.len() } else { 0 };
        if self.work > MAX_COMPILE_WORK {
            return Err(ParseError::new(0, "pattern repeats too much to compile"));
        }
        match ast {
            Ast::Empty | Ast::FlagChange { .. } => Ok(()),
            Ast::Literal { ch, ci } => {
                self.emit(Inst::Char { ch: *ch, ci: *ci })?;
                Ok(())
            }
            Ast::Any => {
                self.emit(Inst::Any)?;
                Ok(())
            }
            Ast::Shorthand(sh) => {
                self.emit(Inst::Shorthand(*sh))?;
                Ok(())
            }
            Ast::Class(cls) => {
                self.emit(Inst::Class(cls.clone()))?;
                Ok(())
            }
            Ast::Assert(kind) => {
                self.emit(Inst::Assert(*kind))?;
                Ok(())
            }
            Ast::Concat(items) => {
                for item in items {
                    self.compile_ast(item)?;
                }
                Ok(())
            }
            Ast::Alt(branches) => {
                if branches.is_empty() {
                    return Ok(());
                }
                let mut end_jmps = Vec::with_capacity(branches.len().saturating_sub(1));
                for branch in &branches[..branches.len() - 1] {
                    let split_pc = self.emit(Inst::Split(0, 0))?;
                    let lhs_pc = self.insts.len();
                    self.compile_ast(branch)?;
                    let jmp_pc = self.emit(Inst::Jmp(0))?;
                    end_jmps.push(jmp_pc);
                    let rhs_pc = self.insts.len();
                    self.insts[split_pc] = Inst::Split(lhs_pc, rhs_pc);
                }
                self.compile_ast(&branches[branches.len() - 1])?;
                let after = self.insts.len();
                for jmp_pc in end_jmps {
                    self.insts[jmp_pc] = Inst::Jmp(after);
                }
                Ok(())
            }
            Ast::Group { index, body } => {
                if let Some(g) = index {
                    self.emit(Inst::Save(2 * g))?;
                    self.compile_ast(body)?;
                    self.emit(Inst::Save(2 * g + 1))?;
                } else {
                    self.compile_ast(body)?;
                }
                Ok(())
            }
            Ast::Repeat {
                body,
                min,
                max,
                lazy,
            } => match max {
                None => {
                    if *min == 0 {
                        let split_pc = self.emit(Inst::Split(0, 0))?;
                        let body_pc = self.insts.len();
                        self.compile_ast(body)?;
                        self.emit(Inst::Jmp(split_pc))?;
                        let after = self.insts.len();
                        self.insts[split_pc] = if *lazy {
                            Inst::Split(after, body_pc)
                        } else {
                            Inst::Split(body_pc, after)
                        };
                    } else {
                        for _ in 0..(*min - 1) {
                            self.compile_ast(body)?;
                        }
                        let body_pc = self.insts.len();
                        self.compile_ast(body)?;
                        let split_pc = self.emit(Inst::Split(0, 0))?;
                        let after = self.insts.len();
                        self.insts[split_pc] = if *lazy {
                            Inst::Split(after, body_pc)
                        } else {
                            Inst::Split(body_pc, after)
                        };
                    }
                    Ok(())
                }
                Some(hi) => {
                    for _ in 0..*min {
                        self.compile_ast(body)?;
                    }
                    for _ in *min..*hi {
                        let split_pc = self.emit(Inst::Split(0, 0))?;
                        let body_pc = self.insts.len();
                        self.compile_ast(body)?;
                        let after = self.insts.len();
                        self.insts[split_pc] = if *lazy {
                            Inst::Split(after, body_pc)
                        } else {
                            Inst::Split(body_pc, after)
                        };
                    }
                    Ok(())
                }
            },
        }
    }
}

#[derive(Clone)]
struct Thread {
    pc: usize,
    slots: Slots,
}

struct PikeVm {
    clist: Vec<Thread>,
    nlist: Vec<Thread>,
    visited: Vec<u32>,
    stack: Vec<(usize, Slots)>,
}

impl PikeVm {
    fn new(num_insts: usize) -> Self {
        Self {
            clist: Vec::with_capacity(num_insts.min(64)),
            nlist: Vec::with_capacity(num_insts.min(64)),
            visited: vec![0; num_insts],
            stack: Vec::with_capacity(num_insts.min(64)),
        }
    }

    fn find_from(&mut self, insts: &[Inst], chars: &[char], search_start: usize) -> Option<Slots> {
        self.clist.clear();
        self.nlist.clear();
        self.visited.fill(0);

        let mut cur_gen: u32 = 1;
        let mut best: Option<Slots> = None;

        for sp in search_start..=chars.len() {
            if best.is_none() {
                add_thread(
                    insts,
                    &mut self.clist,
                    0,
                    EMPTY_SLOTS,
                    sp,
                    chars,
                    &mut self.visited,
                    cur_gen,
                    &mut self.stack,
                );
            }

            if self.clist.is_empty() {
                if best.is_some() || sp == chars.len() {
                    break;
                }
                cur_gen = cur_gen.wrapping_add(1);
                if cur_gen == 0 {
                    self.visited.fill(0);
                    cur_gen = 1;
                }
                continue;
            }

            let mut next_gen = cur_gen.wrapping_add(1);
            if next_gen == 0 {
                self.visited.fill(0);
                next_gen = 1;
            }

            let ch_opt = chars.get(sp).copied();

            for i in 0..self.clist.len() {
                let pc = self.clist[i].pc;
                let slots = self.clist[i].slots;
                match &insts[pc] {
                    Inst::Match => {
                        best = Some(slots);
                        break;
                    }
                    Inst::Char { ch, ci } => {
                        if let Some(c) = ch_opt {
                            if eq_char(c, *ch, *ci) {
                                add_thread(
                                    insts,
                                    &mut self.nlist,
                                    pc + 1,
                                    slots,
                                    sp + 1,
                                    chars,
                                    &mut self.visited,
                                    next_gen,
                                    &mut self.stack,
                                );
                            }
                        }
                    }
                    Inst::Any => {
                        if let Some(c) = ch_opt {
                            if c != '\n' {
                                add_thread(
                                    insts,
                                    &mut self.nlist,
                                    pc + 1,
                                    slots,
                                    sp + 1,
                                    chars,
                                    &mut self.visited,
                                    next_gen,
                                    &mut self.stack,
                                );
                            }
                        }
                    }
                    Inst::Shorthand(sh) => {
                        if let Some(c) = ch_opt {
                            if sh.matches(c) {
                                add_thread(
                                    insts,
                                    &mut self.nlist,
                                    pc + 1,
                                    slots,
                                    sp + 1,
                                    chars,
                                    &mut self.visited,
                                    next_gen,
                                    &mut self.stack,
                                );
                            }
                        }
                    }
                    Inst::Class(cls) => {
                        if let Some(c) = ch_opt {
                            if cls.matches(c) {
                                add_thread(
                                    insts,
                                    &mut self.nlist,
                                    pc + 1,
                                    slots,
                                    sp + 1,
                                    chars,
                                    &mut self.visited,
                                    next_gen,
                                    &mut self.stack,
                                );
                            }
                        }
                    }
                    Inst::Assert(_) | Inst::Jmp(_) | Inst::Split(_, _) | Inst::Save(_) => {}
                }
            }

            self.clist.clear();
            core::mem::swap(&mut self.clist, &mut self.nlist);
            cur_gen = next_gen;

            if best.is_some() && self.clist.is_empty() {
                break;
            }
        }

        best
    }
}

#[allow(clippy::too_many_arguments)]
fn add_thread(
    insts: &[Inst],
    list: &mut Vec<Thread>,
    start_pc: usize,
    start_slots: Slots,
    sp: usize,
    chars: &[char],
    visited: &mut [u32],
    gen: u32,
    stack: &mut Vec<(usize, Slots)>,
) {
    stack.clear();
    stack.push((start_pc, start_slots));

    while let Some((pc, slots)) = stack.pop() {
        if visited[pc] == gen {
            continue;
        }
        visited[pc] = gen;

        match insts[pc] {
            Inst::Jmp(target) => {
                stack.push((target, slots));
            }
            Inst::Split(a, b) => {
                // Push lower-priority branch first so higher-priority `a` pops first.
                stack.push((b, slots));
                stack.push((a, slots));
            }
            Inst::Save(slot) => {
                let mut next = slots;
                if slot < MAX_SLOTS {
                    next[slot] = sp as u32;
                }
                stack.push((pc + 1, next));
            }
            Inst::Assert(kind) => {
                if check_assert(kind, sp, chars) {
                    stack.push((pc + 1, slots));
                }
            }
            Inst::Char { .. }
            | Inst::Any
            | Inst::Shorthand(_)
            | Inst::Class(_)
            | Inst::Match => {
                list.push(Thread { pc, slots });
            }
        }
    }
}

#[inline]
fn check_assert(kind: AssertKind, sp: usize, chars: &[char]) -> bool {
    match kind {
        AssertKind::StartText => sp == 0,
        AssertKind::EndText => sp == chars.len(),
        AssertKind::StartLine => sp == 0 || chars[sp - 1] == '\n',
        AssertKind::EndLine => sp == chars.len() || chars[sp] == '\n',
        AssertKind::WordBoundary => {
            let before = sp > 0 && is_word_char(chars[sp - 1]);
            let after = sp < chars.len() && is_word_char(chars[sp]);
            before != after
        }
        AssertKind::NonWordBoundary => {
            let before = sp > 0 && is_word_char(chars[sp - 1]);
            let after = sp < chars.len() && is_word_char(chars[sp]);
            before == after
        }
    }
}
