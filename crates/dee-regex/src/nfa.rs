//! Thompson NFA bytecode compiler (AST -> linear-size instruction array).

use alloc::string::String;
use alloc::vec::Vec;

use crate::ast::{AssertKind, CharClass, Expr, GroupKind, Node, ParsedRegex, QuantMode};

pub const MAX_NFA_STATES: usize = 4_096;
pub const MAX_UNROLL_COPIES: u32 = 1_000;
pub const MAX_CAPTURE_GROUPS: u16 = 32;

#[derive(Debug, Clone)]
pub enum Inst {
    Char { ch: char, ignore_case: bool },
    Any { dot_all: bool },
    Class(u16),
    Assert(AssertKind),
    Split(u32, u32),
    Jmp(u32),
    Save(u16),
    Match,
}

#[derive(Debug, Clone)]
pub struct Program {
    pub insts: Vec<Inst>,
    pub classes: Vec<CharClass>,
    pub num_groups: u16,
    pub anchored_start: bool,
    pub multiline: bool,
    pub linear_eligible: bool,
    pub ineligible_reason: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError {
    pub message: &'static str,
}

pub fn compile(parsed: &ParsedRegex) -> Result<Program, CompileError> {
    if parsed.has_lookaround {
        return Ok(Program {
            insts: Vec::new(),
            classes: Vec::new(),
            num_groups: parsed.num_groups.min(MAX_CAPTURE_GROUPS),
            anchored_start: false,
            multiline: parsed.flags.multiline,
            linear_eligible: false,
            ineligible_reason: Some("lookarounds (?=...) require non-regular lookahead simulation"),
        });
    }
    if parsed.has_backref {
        return Ok(Program {
            insts: Vec::new(),
            classes: Vec::new(),
            num_groups: parsed.num_groups.min(MAX_CAPTURE_GROUPS),
            anchored_start: false,
            multiline: parsed.flags.multiline,
            linear_eligible: false,
            ineligible_reason: Some("backreferences (\\1) are NP-complete and outside linear regular languages"),
        });
    }

    let mut c = Compiler {
        insts: Vec::with_capacity(parsed.ast_nodes * 2 + 8),
        classes: Vec::new(),
    };
    c.emit(Inst::Save(0))?;
    c.compile_node(&parsed.root)?;
    c.emit(Inst::Save(1))?;
    c.emit(Inst::Match)?;

    let anchored_start = !parsed.flags.multiline && crate::redos::is_anchored_start(&parsed.root);
    Ok(Program {
        insts: c.insts,
        classes: c.classes,
        num_groups: parsed.num_groups.min(MAX_CAPTURE_GROUPS),
        anchored_start,
        multiline: parsed.flags.multiline,
        linear_eligible: true,
        ineligible_reason: None,
    })
}

struct Compiler {
    insts: Vec<Inst>,
    classes: Vec<CharClass>,
}

impl Compiler {
    fn emit(&mut self, inst: Inst) -> Result<u32, CompileError> {
        if self.insts.len() >= MAX_NFA_STATES {
            return Err(CompileError {
                message: "NFA state limit (4096) exceeded",
            });
        }
        let pc = self.insts.len() as u32;
        self.insts.push(inst);
        Ok(pc)
    }

    #[inline(never)]
    fn patch_split(&mut self, split_pc: u32, body_pc: u32, after: u32, lazy: bool) {
        self.insts[split_pc as usize] = if lazy {
            Inst::Split(after, body_pc)
        } else {
            Inst::Split(body_pc, after)
        };
    }

    fn compile_node(&mut self, node: &Node) -> Result<(), CompileError> {
        match &node.kind {
            Expr::Empty => Ok(()),
            Expr::Literal { ch, ignore_case } => {
                self.emit(Inst::Char {
                    ch: *ch,
                    ignore_case: *ignore_case,
                })?;
                Ok(())
            }
            Expr::Any { dot_all } => {
                self.emit(Inst::Any { dot_all: *dot_all })?;
                Ok(())
            }
            Expr::Class(cls) => {
                if self.classes.len() >= u16::MAX as usize {
                    return Err(CompileError {
                        message: "character class table overflow",
                    });
                }
                let id = self.classes.len() as u16;
                self.classes.push(cls.clone());
                self.emit(Inst::Class(id))?;
                Ok(())
            }
            Expr::Assert(kind) => {
                self.emit(Inst::Assert(*kind))?;
                Ok(())
            }
            Expr::Seq(items) => {
                for item in items {
                    self.compile_node(item)?;
                }
                Ok(())
            }
            Expr::Group { kind, inner } => match kind {
                GroupKind::Capturing(idx) | GroupKind::Named(idx, _)
                    if *idx <= MAX_CAPTURE_GROUPS =>
                {
                    let slot = *idx * 2;
                    self.emit(Inst::Save(slot))?;
                    self.compile_node(inner)?;
                    self.emit(Inst::Save(slot + 1))?;
                    Ok(())
                }
                _ => self.compile_node(inner),
            },
            Expr::Alt(branches) => {
                if branches.is_empty() {
                    return Ok(());
                }
                if branches.len() == 1 {
                    return self.compile_node(&branches[0]);
                }
                let mut end_jmps = Vec::with_capacity(branches.len());
                for (i, branch) in branches.iter().enumerate() {
                    let is_last = i + 1 == branches.len();
                    if is_last {
                        self.compile_node(branch)?;
                    } else {
                        let split_pc = self.emit(Inst::Split(0, 0))?;
                        let left_pc = self.insts.len() as u32;
                        self.compile_node(branch)?;
                        let jmp_pc = self.emit(Inst::Jmp(0))?;
                        end_jmps.push(jmp_pc);
                        let right_pc = self.insts.len() as u32;
                        self.insts[split_pc as usize] = Inst::Split(left_pc, right_pc);
                    }
                }
                let after = self.insts.len() as u32;
                for jmp_pc in end_jmps {
                    self.insts[jmp_pc as usize] = Inst::Jmp(after);
                }
                Ok(())
            }
            Expr::Repeat {
                inner,
                min,
                max,
                mode,
            } => {
                let lazy = matches!(mode, QuantMode::Lazy);
                if *min > MAX_UNROLL_COPIES || max.map(|n| n > MAX_UNROLL_COPIES).unwrap_or(false) {
                    return Err(CompileError {
                        message: "quantifier exceeds 1000-copy unroll cap",
                    });
                }
                if *min == 1 && max.is_none() {
                    let body_pc = self.insts.len() as u32;
                    self.compile_node(inner)?;
                    let sp = self.emit(Inst::Split(0, 0))?;
                    self.patch_split(sp, body_pc, self.insts.len() as u32, lazy);
                    return Ok(());
                }
                for _ in 0..*min {
                    self.compile_node(inner)?;
                }
                match *max {
                    None => {
                        let sp = self.emit(Inst::Split(0, 0))?;
                        let body_pc = self.insts.len() as u32;
                        self.compile_node(inner)?;
                        self.emit(Inst::Jmp(sp))?;
                        self.patch_split(sp, body_pc, self.insts.len() as u32, lazy);
                    }
                    Some(n) => {
                        for _ in *min..n {
                            let sp = self.emit(Inst::Split(0, 0))?;
                            let body_pc = self.insts.len() as u32;
                            self.compile_node(inner)?;
                            self.patch_split(sp, body_pc, self.insts.len() as u32, lazy);
                        }
                    }
                }
                Ok(())
            }
            Expr::Lookaround { .. } | Expr::Backref(_) => Err(CompileError {
                message: "non-regular construct cannot compile to linear NFA",
            }),
        }
    }
}

pub fn push_readable_char(out: &mut String, ch: char) {
    match ch {
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\0' => out.push_str("\\0"),
        ' ' => out.push_str("SP"),
        c if (c as u32) < 0x20 => out.push('.'),
        c => out.push(c),
    }
}
