//! Expressions over the state of a computer, for conditions and for looking
//! around: `a0 + 4`, `*counter`, `u8[sp + 3] == 0x7f && mcause == 7`,
//! `p64[0x80001000]` for a physical address.
//!
//! Values are unsigned and as wide as a register. The name of a symbol is its
//! address, as in assembly; `*` reads the word there. `init:main` is a symbol of
//! the user program `init`.

use super::memory;
use lemu::{Computer, OnHart, Symbols, UserProgram};
use std::sync::Arc;

/// The program that an address belongs to.
#[derive(Clone, Debug)]
pub struct Owner(pub Arc<UserProgram>);

impl PartialEq for Owner {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Owner {}

impl Owner {
    /// Whether the program is what the present address space has at `addr`. An
    /// instruction that is not in memory yet will be reached once more.
    pub fn is_at<C: Computer>(&self, computer: OnHart<C>, addr: u64) -> bool {
        computer.page(addr).is_some() && self.0.is_in(&*computer, computer.hart())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    Number(u64),
    /// A symbol of a user program. The address is something else in other
    /// processes.
    Local(u64, Owner),
    Register(u8),
    Control(u16),
    Pc,
    /// The position, a step count.
    Step,
    /// Memory at an address of the program, and how many bytes.
    Load(Box<Expr>, u8),
    /// The same at a physical address.
    LoadPhysical(Box<Expr>, u8),
    Not(Box<Expr>),
    Invert(Box<Expr>),
    Negate(Box<Expr>),
    Binary(Op, Box<Expr>, Box<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Or,
    And,
    BitOr,
    BitXor,
    BitAnd,
    Equal,
    Unequal,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    ShiftLeft,
    ShiftRight,
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
}

/// Operators as written, from the loosest to the tightest, as in Rust. Longer
/// ones come before those they begin with.
const LEVELS: &[&[(&str, Op)]] = &[
    &[("||", Op::Or)],
    &[("&&", Op::And)],
    &[
        ("==", Op::Equal),
        ("!=", Op::Unequal),
        ("<=", Op::LessEqual),
        (">=", Op::GreaterEqual),
        ("<", Op::Less),
        (">", Op::Greater),
    ],
    &[("|", Op::BitOr)],
    &[("^", Op::BitXor)],
    &[("&", Op::BitAnd)],
    &[("<<", Op::ShiftLeft), (">>", Op::ShiftRight)],
    &[("+", Op::Add), ("-", Op::Subtract)],
    &[("*", Op::Multiply), ("/", Op::Divide), ("%", Op::Remainder)],
];

/// What an expression has to be asked about again after.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reads {
    /// A bit for each register.
    pub registers: u64,
    pub memory: bool,
    /// Control registers that may decide what an address of the program means.
    pub mapping: bool,
    /// Anything that may change without a report: control registers, the
    /// program counter, the step count.
    pub other: bool,
}

impl Reads {
    /// Everything that is reported.
    pub const REPORTED: Self = Self {
        registers: u64::MAX,
        memory: true,
        mapping: true,
        other: false,
    };

    /// These and others.
    pub fn and(self, others: Self) -> Self {
        Self {
            registers: self.registers | others.registers,
            memory: self.memory | others.memory,
            mapping: self.mapping | others.mapping,
            other: self.other | others.other,
        }
    }

    /// Whether a step that did `done` may have changed any of these.
    #[inline]
    pub fn concern(&self, done: &Self) -> bool {
        self.registers & done.registers != 0
            || self.memory & done.memory
            || self.mapping & done.mapping
            || self.other
    }
}

/// What names mean.
pub struct Names<'a> {
    pub symbols: &'a Symbols,
    pub registers: &'static [&'static str],
    /// How many of them are not for floating point: those that also have the
    /// names x0, x1 and so on.
    numbered: usize,
    pub controls: Vec<(u16, String)>,
    /// Bytes of a register.
    pub word: u8,
    /// Programs that the present address space holds.
    here: Vec<Owner>,
    /// The program that a name alone means first.
    preferred: Option<Owner>,
    /// Whether symbols of other programs have a meaning, too.
    anywhere: bool,
}

impl<'a> Names<'a> {
    pub fn new<C: Computer>(computer: OnHart<C>, symbols: &'a Symbols) -> Self {
        let isa = computer.isa();
        Self {
            symbols,
            registers: isa.registers,
            numbered: (0..)
                .zip(isa.registers)
                .take_while(|(i, _)| !isa.is_float(*i))
                .count(),
            controls: computer.controls(),
            word: isa.word,
            here: computer
                .scope(symbols)
                .programs()
                .map(|program| Owner(Arc::clone(program)))
                .collect(),
            preferred: None,
            anywhere: false,
        }
    }

    /// The same for places in code, which a program may reach later.
    pub fn anywhere(self) -> Self {
        Self {
            anywhere: true,
            ..self
        }
    }

    /// The same for something that is asked in a program.
    pub fn inside(self, owner: Option<&Owner>) -> Self {
        Self {
            preferred: owner.cloned(),
            ..self
        }
    }

    /// The user program that `text` begins with, as in `init:main`, and the
    /// rest.
    fn program<'t>(&self, text: &'t str) -> Option<(Owner, &'t str)> {
        self.symbols.programs().iter().find_map(|program| {
            let rest = text.strip_prefix(program.name())?.strip_prefix(':')?;
            Some((Owner(Arc::clone(program)), rest))
        })
    }

    fn local(&self, name: &str, owner: Owner) -> Result<Expr, String> {
        let program = owner.0.name();
        if !self.anywhere && !self.here.contains(&owner) {
            return Err(format!(
                "{name} is in the program {program}, which this process does not run"
            ));
        }
        let symbol = owner.0.symbols().find(name);
        let symbol = symbol.ok_or_else(|| format!("{program} has no symbol called {name}"))?;
        Ok(Expr::Local(symbol.addr, owner))
    }

    /// The user program meant by a name alone: the preferred one, the one here,
    /// or else the only one that has it.
    fn owner(&self, name: &str) -> Result<Option<Owner>, String> {
        let has = |owner: &&Owner| owner.0.symbols().find(name).is_some();
        if let Some(owner) = self.preferred.iter().chain(&self.here).find(has) {
            return Ok(Some(owner.clone()));
        }
        let all = self.symbols.programs().iter().cloned().map(Owner);
        let mut all: Vec<_> = all.filter(|owner| has(&owner)).collect();
        if all.len() > 1 {
            let all = all.iter().take(5);
            let all: Vec<_> = all.map(|o| format!("{}:{name}", o.0.name())).collect();
            return Err(format!("several programs have it: {}", all.join(", ")));
        }
        Ok(all.pop())
    }

    pub fn register(&self, name: &str) -> Option<u8> {
        let numbered = || {
            let index = name.strip_prefix('x')?.parse::<usize>().ok();
            index.filter(|&index| index < self.numbered)
        };
        let index = self
            .registers
            .iter()
            .position(|register| *register == name)
            .or_else(numbered)
            .or_else(|| {
                (name == "fp")
                    .then(|| self.register("s0"))?
                    .map(usize::from)
            })?;
        u8::try_from(index).ok()
    }

    pub fn control(&self, name: &str) -> Option<u16> {
        let found = self.controls.iter().find(|control| control.1 == name)?;
        Some(found.0)
    }

    /// With a `$` a name is a register for sure; without, a symbol comes after
    /// the registers.
    fn resolve(&self, name: &str) -> Result<Expr, String> {
        let plain = name.strip_prefix('$').unwrap_or(name);
        let special = match plain {
            "pc" => Some(Expr::Pc),
            "step" => Some(Expr::Step),
            // The zero register, in NEMU's notation.
            "0" => Some(Expr::Register(0)),
            _ => None,
        };
        let known = special
            .or_else(|| self.register(plain).map(Expr::Register))
            .or_else(|| self.control(plain).map(Expr::Control))
            .or_else(|| {
                let symbol = self.symbols.find(name)?;
                Some(Expr::Number(symbol.addr))
            });
        if let Some(known) = known {
            return Ok(known);
        }
        match self.owner(name)? {
            Some(owner) => self.local(name, owner),
            None => Err(self.unknown(name)),
        }
    }

    fn unknown(&self, name: &str) -> String {
        let programs = self.symbols.programs().iter();
        let all = std::iter::once(self.symbols).chain(programs.map(|program| program.symbols()));
        let similar: Vec<_> = all
            .flat_map(|symbols| symbols.functions().chain(symbols.objects()))
            .map(|symbol| symbol.name.as_str())
            .filter(|known| name.len() > 2 && known.contains(name))
            .take(3)
            .collect();
        if similar.is_empty() {
            format!("there is no register or symbol called {name}")
        } else {
            let similar = similar.join(", ");
            format!("there is no register or symbol called {name}; similar: {similar}")
        }
    }
}

/// Operators, parentheses and brackets around a value at most. Each takes room
/// on the stack.
const DEEPEST: usize = 100;
/// Values in an expression at most, for the same reason: `1+1+1` is as deep a
/// tree as `1+(1+1)`.
const LONGEST: usize = 1000;

struct Parser<'a> {
    text: &'a str,
    depth: usize,
    values: usize,
    rest: &'a str,
    names: &'a Names<'a>,
}

/// Reads a whole text as one expression.
pub fn parse(text: &str, names: &Names) -> Result<Expr, String> {
    let (expr, rest) = parse_prefix(text, names)?;
    if rest.is_empty() {
        Ok(expr)
    } else {
        Err(format!("`{rest}` was not expected in `{text}`"))
    }
}

/// Reads an expression at the start of a text and returns what follows it.
pub fn parse_prefix<'a>(text: &'a str, names: &'a Names<'a>) -> Result<(Expr, &'a str), String> {
    let mut parser = Parser {
        text,
        depth: 0,
        values: 0,
        rest: text.trim_start(),
        names,
    };
    let expr = parser.level(0)?;
    Ok((expr, parser.rest))
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '$')
}

impl Parser<'_> {
    fn take(&mut self, token: &str) -> bool {
        match self.rest.strip_prefix(token) {
            Some(rest) => {
                self.rest = rest.trim_start();
                true
            }
            None => false,
        }
    }

    fn level(&mut self, level: usize) -> Result<Expr, String> {
        let Some(operators) = LEVELS.get(level) else {
            return self.unary();
        };
        let mut left = self.level(level + 1)?;
        loop {
            let found = operators.iter().find(|(token, _)| {
                // `&` must not take half of `&&`, and `<` not half of `<<`.
                let doubles = matches!(*token, "&" | "|" | "<" | ">");
                let after = self.rest.strip_prefix(token);
                after.is_some_and(|after| !(doubles && after.starts_with(token)))
            });
            let Some((token, op)) = found else {
                return Ok(left);
            };
            self.take(token);
            let right = self.level(level + 1)?;
            left = Expr::Binary(*op, left.into(), right.into());
        }
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.depth == DEEPEST || self.values == LONGEST {
            return Err("this expression is too long or nested too deeply".into());
        }
        self.values += 1;
        self.depth += 1;
        let value = self.value();
        self.depth -= 1;
        value
    }

    fn value(&mut self) -> Result<Expr, String> {
        if self.take("*") {
            return Ok(Expr::Load(self.unary()?.into(), self.names.word));
        }
        if self.take("-") {
            return Ok(Expr::Negate(self.unary()?.into()));
        }
        if self.take("~") {
            return Ok(Expr::Invert(self.unary()?.into()));
        }
        if self.take("!") {
            return Ok(Expr::Not(self.unary()?.into()));
        }
        // The address of a symbol is what its name means already.
        if self.take("&") {
            return self.unary();
        }
        if self.take("(") {
            let inner = self.level(0)?;
            return self.close(")", inner);
        }
        let program = self.names.program(self.rest).map(|(owner, rest)| {
            self.rest = rest;
            owner
        });
        let end = self.rest.find(|c| !is_name(c)).unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        if word.is_empty() {
            return Err(if self.rest.is_empty() {
                format!("`{}` ends where a value is expected", self.text)
            } else {
                format!("a value is expected at `{}`", self.rest)
            });
        }
        self.rest = rest.trim_start();
        if let Some(owner) = program {
            return self.names.local(word, owner);
        }
        let physical = word.starts_with('p');
        let size = match word {
            "u8" | "p8" => 1,
            "u16" | "p16" => 2,
            "u32" | "p32" => 4,
            "u64" | "p64" => 8,
            _ => 0,
        };
        if size > 0 && self.take("[") {
            let addr = self.level(0)?;
            let load = if physical {
                Expr::LoadPhysical
            } else {
                Expr::Load
            };
            return self.close("]", load(addr.into(), size));
        }
        if word.starts_with(|c: char| c.is_ascii_digit()) {
            return number(word).map(Expr::Number);
        }
        self.names.resolve(word)
    }

    fn close(&mut self, token: &str, inner: Expr) -> Result<Expr, String> {
        if self.take(token) {
            Ok(inner)
        } else {
            Err(format!("`{}` lacks a `{token}`", self.text))
        }
    }
}

fn number(word: &str) -> Result<u64, String> {
    let digits = word.replace('_', "");
    let value = if let Some(hex) = digits.strip_prefix("0x").or(digits.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else if let Some(binary) = digits.strip_prefix("0b") {
        u64::from_str_radix(binary, 2)
    } else {
        // `10u` is how NEMU's expression generator writes numbers.
        digits.strip_suffix('u').unwrap_or(&digits).parse()
    };
    value.map_err(|_| format!("`{word}` is not a number"))
}

impl Expr {
    pub fn eval<C: Computer>(&self, computer: OnHart<C>) -> Result<u64, String> {
        self.value(computer).map(|(value, _)| value)
    }

    /// The value, and whether it has 64 bits although registers have fewer. What
    /// is computed from it has as many, as in C.
    pub fn value<C: Computer>(&self, computer: OnHart<C>) -> Result<(u64, bool), String> {
        let word = 8 * u32::from(computer.isa().word);
        let bits = |wide| if wide { 64 } else { word };
        let narrow = |value: u64, wide| value & u64::MAX >> (64 - bits(wide));
        let truth = |holds| (u64::from(holds), false);
        Ok(match self {
            Self::Number(value) | Self::Local(value, _) => {
                (*value, narrow(*value, false) != *value)
            }
            Self::Register(index) => (computer.register(*index), computer.isa().is_float(*index)),
            Self::Control(index) => (computer.control(*index).unwrap_or(0), false),
            Self::Pc => (computer.pc(), false),
            Self::Step => (computer.position(), true),
            Self::Load(addr, size) => {
                let addr = addr.eval(computer)?;
                let mut bytes = [0; 8];
                if !memory::read(computer, addr, &mut bytes[..usize::from(*size)]) {
                    return Err(format!("there is no memory at {addr:#x}"));
                }
                (u64::from_le_bytes(bytes), *size == 8)
            }
            Self::LoadPhysical(addr, size) => {
                let addr = addr.eval(computer)?;
                let mut bytes = [0; 8];
                if !computer.read(addr, &mut bytes[..usize::from(*size)]) {
                    return Err(format!("there is no memory at physical {addr:#x}"));
                }
                (u64::from_le_bytes(bytes), *size == 8)
            }
            Self::Not(value) => truth(value.eval(computer)? == 0),
            Self::Invert(value) => {
                let (value, wide) = value.value(computer)?;
                (narrow(!value, wide), wide)
            }
            Self::Negate(value) => {
                let (value, wide) = value.value(computer)?;
                (narrow(value.wrapping_neg(), wide), wide)
            }
            Self::Binary(op, left, right) => {
                let (left, left_wide) = left.value(computer)?;
                // The right side may only make sense if the left one holds:
                // `p != 0 && *p == 3`.
                match op {
                    Op::And if left == 0 => return Ok(truth(false)),
                    Op::Or if left != 0 => return Ok(truth(true)),
                    _ => {}
                }
                let (right, right_wide) = right.value(computer)?;
                let wide = left_wide || right_wide;
                let number = |value| (narrow(value, wide), wide);
                match op {
                    Op::Or | Op::And => truth(right != 0),
                    Op::BitOr => number(left | right),
                    Op::BitXor => number(left ^ right),
                    Op::BitAnd => number(left & right),
                    Op::Equal => truth(left == right),
                    Op::Unequal => truth(left != right),
                    Op::Less => truth(left < right),
                    Op::LessEqual => truth(left <= right),
                    Op::Greater => truth(left > right),
                    Op::GreaterEqual => truth(left >= right),
                    // How far it is shifted does not make the number wider.
                    Op::ShiftLeft | Op::ShiftRight if right >= bits(left_wide).into() => {
                        (0, left_wide)
                    }
                    Op::ShiftLeft => (narrow(left << right, left_wide), left_wide),
                    Op::ShiftRight => (left >> right, left_wide),
                    Op::Add => number(left.wrapping_add(right)),
                    Op::Subtract => number(left.wrapping_sub(right)),
                    Op::Multiply => number(left.wrapping_mul(right)),
                    Op::Divide => number(left.checked_div(right).ok_or("division by zero")?),
                    Op::Remainder => number(left.checked_rem(right).ok_or("division by zero")?),
                }
            }
        })
    }

    /// The same with memory at a fixed address of the program as the place where
    /// it is now, so that it stays the same place when the program runs in
    /// another address space or mode.
    pub fn placed<C: Computer>(self, computer: OnHart<C>) -> Self {
        let placed = |value: Box<Self>| Box::new(value.placed(computer));
        match self {
            Self::Load(addr, size) if addr.reads() == Reads::default() => {
                let place = addr.eval(computer).ok();
                match place.and_then(|at| memory::physical(computer, at, size.into())) {
                    Some(place) => Self::LoadPhysical(Self::Number(place).into(), size),
                    None => Self::Load(addr, size),
                }
            }
            Self::Load(addr, size) => Self::Load(placed(addr), size),
            Self::LoadPhysical(addr, size) => Self::LoadPhysical(placed(addr), size),
            Self::Not(value) => Self::Not(placed(value)),
            Self::Invert(value) => Self::Invert(placed(value)),
            Self::Negate(value) => Self::Negate(placed(value)),
            Self::Binary(op, left, right) => Self::Binary(op, placed(left), placed(right)),
            Self::Number(_)
            | Self::Local(..)
            | Self::Register(_)
            | Self::Control(_)
            | Self::Pc
            | Self::Step => self,
        }
    }

    /// A fixed address of which [`placed`](Self::placed) did not find the place.
    pub fn unplaced<C: Computer>(&self, computer: OnHart<C>) -> Option<u64> {
        match self {
            Self::Load(addr, _) if addr.reads() == Reads::default() => addr.eval(computer).ok(),
            Self::Load(value, _)
            | Self::LoadPhysical(value, _)
            | Self::Not(value)
            | Self::Invert(value)
            | Self::Negate(value) => value.unplaced(computer),
            Self::Binary(_, left, right) => {
                let left = left.unplaced(computer);
                left.or_else(|| right.unplaced(computer))
            }
            _ => None,
        }
    }

    /// The user program whose symbols this uses, one of them if several.
    pub fn owner(&self) -> Option<&Owner> {
        self.other_owner(None)
    }

    /// A user program whose symbols this uses and that is not `known`.
    pub fn other_owner(&self, known: Option<&Owner>) -> Option<&Owner> {
        match self {
            Self::Local(_, owner) => Some(owner).filter(|&owner| Some(owner) != known),
            Self::Load(value, _)
            | Self::LoadPhysical(value, _)
            | Self::Not(value)
            | Self::Invert(value)
            | Self::Negate(value) => value.other_owner(known),
            Self::Binary(_, left, right) => {
                let left = left.other_owner(known);
                left.or_else(|| right.other_owner(known))
            }
            _ => None,
        }
    }

    pub fn reads(&self) -> Reads {
        let mut reads = Reads::default();
        self.collect(&mut reads);
        reads
    }

    fn collect(&self, reads: &mut Reads) {
        match self {
            Self::Number(_) | Self::Local(..) => {}
            Self::Register(index) => reads.registers |= 1 << (index & 63),
            Self::Control(_) | Self::Pc | Self::Step => reads.other = true,
            Self::Load(addr, _) => {
                reads.memory = true;
                reads.mapping = true;
                addr.collect(reads);
            }
            Self::LoadPhysical(addr, _) => {
                reads.memory = true;
                addr.collect(reads);
            }
            Self::Not(value) | Self::Invert(value) | Self::Negate(value) => value.collect(reads),
            Self::Binary(_, left, right) => {
                left.collect(reads);
                right.collect(reads);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemu::{
        Edit, Execution, Program, Symbol, SymbolKind,
        riscv::{Config, Machine},
    };

    fn symbols() -> Symbols {
        let object = |name: &str, addr| Symbol {
            name: name.into(),
            addr,
            size: 4,
            kind: SymbolKind::Object,
        };
        let all = [object("counter", 0x8000_0100), object("a0", 0x8000_0200)];
        Symbols::new(all, vec![])
    }

    fn machine() -> Machine {
        let program = Program::load("test", &[0; 4]).unwrap();
        let mut run = Execution::new(program.machine_with(Config::default()).unwrap());
        for edit in [
            Edit::Register {
                hart: 0,
                index: 10,
                value: 7,
            },
            Edit::Register {
                hart: 0,
                index: 2,
                value: 0x8000_0100,
            },
            Edit::Memory {
                addr: 0x8000_0100,
                bytes: vec![0x44, 0x33, 0x22, 0x11],
            },
        ] {
            run.edit(edit).unwrap();
        }
        run.machine().clone()
    }

    #[test]
    fn values_follow_precedence_and_width() {
        let (machine, symbols) = (machine(), symbols());
        let names = Names::new(OnHart::next(&machine), &symbols);
        for (text, expected) in [
            ("1 + 2 * 3 - 4 / 2", 5),
            ("(1+2)*3 == 9 && 10u % 4 == 2", 1),
            ("1 << 4 | 3 & 2", 18),
            ("a0", 7),
            ("$a0 + x10 + $0", 14),
            ("-1", 0xffff_ffff),
            ("--2", 2),
            ("~0 >> 28", 15),
            ("5 - 6 > 0", 1),
            ("counter", 0x8000_0100),
            ("*counter", 0x1122_3344),
            ("*&counter == *sp", 1),
            ("u8[counter + 1]", 0x33),
            ("u16[sp+2]", 0x1122),
            ("pc", 0x8000_0000),
            ("mscratch | step", 0),
            ("!a0 || a0 != 7 || 0b11 == 3", 1),
            // What the left side excludes is not asked.
            ("0 && *0", 0),
            ("1 || 1 / 0", 1),
            // Some values have 64 bits also here.
            ("u64[counter] >> 24", 0x11),
            ("u64[counter] << 8", 0x11_2233_4400),
            ("~u64[counter] >> 32", 0xffff_ffff),
            ("0x100000000 - 1 + 1", 1 << 32),
            ("*counter << 8", 0x2233_4400),
            ("1 << u64[counter + 4]", 1),
        ] {
            let value = parse(text, &names).and_then(|expr| expr.eval(OnHart::next(&machine)));
            assert_eq!(value, Ok(expected), "{text}");
        }
    }

    #[test]
    fn mistakes_are_explained() {
        let (machine, symbols) = (machine(), symbols());
        let names = Names::new(OnHart::next(&machine), &symbols);
        for (text, expected) in [
            ("", "a value is expected"),
            ("1 +", "a value is expected"),
            ("(1", "lacks a `)`"),
            ("1 2", "`2` was not expected"),
            ("coun", "similar: counter"),
            ("0xzz", "not a number"),
            ("*4", "no memory at 0x4"),
            ("1 / (a0 - 7)", "division by zero"),
        ] {
            let value = parse(text, &names).and_then(|expr| expr.eval(OnHart::next(&machine)));
            let error = value.unwrap_err();
            assert!(error.contains(expected), "{text}: {error}");
        }
    }

    #[test]
    fn whatever_is_typed_gives_an_answer() {
        let (symbols, machine) = (symbols(), machine());
        let names = Names::new(OnHart::next(&machine), &symbols);
        for text in ["a0，1", "é", "1 é", "u8[é]"] {
            assert!(parse(text, &names).is_err(), "{text}");
        }
        for depth in [99, 100, 100_000] {
            let nested = format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
            assert_eq!(parse(&nested, &names).is_ok(), depth < 100, "{depth}");
        }
        for terms in [1000, 1001, 1_000_000] {
            let sum = parse(&vec!["1"; terms].join("+"), &names);
            assert_eq!(
                sum.is_ok_and(|sum| sum.eval(OnHart::next(&machine)).is_ok()),
                terms == 1000
            );
        }
    }

    #[test]
    fn floating_point_registers_are_not_numbered_as_the_others() {
        let config = Config {
            float: true,
            ..Config::default()
        };
        let machine = Machine::new(config).unwrap();
        let symbols = Symbols::default();
        let names = Names::new(OnHart::next(&machine), &symbols);
        assert_eq!(names.register("x31"), Some(31));
        assert_eq!(names.register("x32"), None);
        assert_eq!(names.register("fa0"), Some(42));
    }

    #[test]
    fn a_name_in_a_program_is_that_of_the_program() {
        let machine = Machine::new(Config::default()).unwrap();
        let mut symbols = Symbols::default();
        for name in ["monitor", "race"] {
            let path = format!(
                "{}/../../studio/demo/{name}.elf",
                env!("CARGO_MANIFEST_DIR")
            );
            let file = std::fs::read(path).unwrap();
            symbols.add_program(name, &file, 0).unwrap();
        }
        let names = || Names::new(OnHart::next(&machine), &symbols).anywhere();
        assert!(parse("*main", &names()).is_err(), "both have it");
        for name in ["monitor", "race"] {
            let owner = parse(&format!("{name}:main"), &names()).unwrap();
            let inside = parse("*main", &names().inside(owner.owner())).unwrap();
            assert_eq!(inside.owner().unwrap().0.name(), name);
        }
    }
}
