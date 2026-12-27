//! What the instructions mean, stated once.
//!
//! [`execute`] is written against [`Hart`], which does not say what a value
//! is. With numbers it is the interpreter; with text it describes an
//! instruction; with sets of locations it tells what a result depends on. So
//! analyses cannot disagree with execution about what an instruction does.

use super::inst::{Alu, CsrOp, Inst, Op, ROWS, System, Test, Width};

/// What instructions act on.
pub trait Hart {
    /// The contents of a register.
    type Value: Clone;
    /// Why an instruction did not complete.
    type Stop;

    /// A number that is part of the instruction, sign-extended.
    fn constant(&mut self, value: i64) -> Self::Value;
    /// `x0` reads as zero.
    fn register(&mut self, index: u8) -> Self::Value;
    /// A write to `x0` has no effect.
    fn set_register(&mut self, index: u8, value: Self::Value);
    /// Address of the instruction plus `offset`.
    fn relative(&mut self, offset: i64) -> Self::Value;
    /// The result of `f` for the low bits of `a` and `b` that `width` names.
    fn compute(&mut self, f: Alu, width: Width, a: Self::Value, b: Self::Value) -> Self::Value;

    /// Continues at `offset` from this instruction if the condition holds.
    fn branch(
        &mut self,
        test: Test,
        a: Self::Value,
        b: Self::Value,
        offset: i64,
    ) -> Result<(), Self::Stop>;
    /// Continues at `target`, ignoring its lowest bit.
    fn jump(&mut self, target: Self::Value) -> Result<(), Self::Stop>;

    /// Loads `size` bytes, filled up with their sign or with zeros.
    fn load(
        &mut self,
        addr: Self::Value,
        size: u8,
        signed: bool,
    ) -> Result<Self::Value, Self::Stop>;
    /// Stores the low `size` bytes of `value`.
    fn store(&mut self, addr: Self::Value, size: u8, value: Self::Value) -> Result<(), Self::Stop>;
    /// A sign-extended load that also reserves the address.
    fn load_reserved(&mut self, addr: Self::Value, size: u8) -> Result<Self::Value, Self::Stop>;
    /// Stores if the reservation still holds. Gives 0 on success, else 1.
    fn store_conditional(
        &mut self,
        addr: Self::Value,
        size: u8,
        value: Self::Value,
    ) -> Result<Self::Value, Self::Stop>;
    /// Replaces memory by `f(memory, value)` and gives the old contents.
    fn amo(
        &mut self,
        f: Alu,
        addr: Self::Value,
        size: u8,
        value: Self::Value,
    ) -> Result<Self::Value, Self::Stop>;

    /// Reads a control register and then changes it. Without a `change` it is
    /// only read, which is also allowed for read-only registers.
    fn csr(
        &mut self,
        csr: u16,
        change: Option<(CsrOp, Self::Value)>,
    ) -> Result<Self::Value, Self::Stop>;
    /// Something about the hart itself. Without an error, it goes on with the
    /// next instruction unless this has said otherwise.
    fn system(&mut self, system: System) -> Result<(), Self::Stop>;
}

/// Executes one instruction. When it stops, no register has been written.
#[inline(always)]
pub fn execute<H: Hart>(hart: &mut H, inst: &Inst) -> Result<(), H::Stop> {
    /// Compiles [`perform`] for each row, with its operation as a constant.
    macro_rules! rows {
        ($($row:literal)*) => {{
            const COUNT: usize = [$($row),*].len();
            const { assert!(COUNT == ROWS.len()) };
            match inst.row {
                $($row => perform(hart, inst, const { ROWS[$row].op }),)*
                _ => perform(hart, inst, inst.op),
            }
        }};
    }
    rows!(
        0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33
        34 35 36 37 38 39 40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63 64
        65 66 67 68 69 70 71 72 73 74 75 76 77 78 79 80 81 82 83 84 85 86 87 88 89 90 91 92 93 94 95
        96 97 98 99 100
    )
}

// Without optimization every copy would have its own place on the stack, which
// takes more than a megabyte.
#[cfg_attr(not(debug_assertions), inline(always))]
fn perform<H: Hart>(hart: &mut H, inst: &Inst, op: Op) -> Result<(), H::Stop> {
    let imm = i64::from(inst.imm);
    let link = i64::from(inst.len);
    match op {
        Op::Lui => {
            let value = hart.constant(imm);
            hart.set_register(inst.rd, value);
        }
        Op::Auipc => {
            let value = hart.relative(imm);
            hart.set_register(inst.rd, value);
        }
        Op::Jal => {
            let target = hart.relative(imm);
            hart.jump(target)?;
            let link = hart.relative(link);
            hart.set_register(inst.rd, link);
        }
        Op::Jalr => {
            let target = address(hart, inst);
            hart.jump(target)?;
            let link = hart.relative(link);
            hart.set_register(inst.rd, link);
        }
        Op::Branch(test) => {
            let (a, b) = (hart.register(inst.rs1), hart.register(inst.rs2));
            hart.branch(test, a, b, imm)?;
        }
        Op::Load { size, signed } => {
            let addr = address(hart, inst);
            let value = hart.load(addr, size, signed)?;
            hart.set_register(inst.rd, value);
        }
        Op::Store { size } => {
            let addr = address(hart, inst);
            let value = hart.register(inst.rs2);
            hart.store(addr, size, value)?;
        }
        Op::Imm(f, width) => {
            let (a, b) = (hart.register(inst.rs1), hart.constant(imm));
            let value = hart.compute(f, width, a, b);
            hart.set_register(inst.rd, value);
        }
        Op::Reg(f, width) => {
            let (a, b) = (hart.register(inst.rs1), hart.register(inst.rs2));
            let value = hart.compute(f, width, a, b);
            hart.set_register(inst.rd, value);
        }
        Op::LoadReserved { size } => {
            let addr = hart.register(inst.rs1);
            let value = hart.load_reserved(addr, size)?;
            hart.set_register(inst.rd, value);
        }
        Op::StoreConditional { size } => {
            let (addr, value) = (hart.register(inst.rs1), hart.register(inst.rs2));
            let failed = hart.store_conditional(addr, size, value)?;
            hart.set_register(inst.rd, failed);
        }
        Op::Amo(f, size) => {
            let (addr, value) = (hart.register(inst.rs1), hart.register(inst.rs2));
            let old = hart.amo(f, addr, size, value)?;
            hart.set_register(inst.rd, old);
        }
        Op::Csr(op) => {
            // Setting or clearing the bits of x0 does not count as a write.
            let writes = op == CsrOp::Write || inst.rs1 != 0;
            let change = writes.then(|| (op, hart.register(inst.rs1)));
            let old = hart.csr(inst.imm as u16, change)?;
            hart.set_register(inst.rd, old);
        }
        Op::CsrImm(op) => {
            let writes = op == CsrOp::Write || inst.rs1 != 0;
            let change = writes.then(|| (op, hart.constant(inst.rs1.into())));
            let old = hart.csr(inst.imm as u16, change)?;
            hart.set_register(inst.rd, old);
        }
        Op::System(system) => hart.system(system)?,
    }
    Ok(())
}

#[inline(always)]
fn address<H: Hart>(hart: &mut H, inst: &Inst) -> H::Value {
    let base = hart.register(inst.rs1);
    let offset = hart.constant(inst.imm.into());
    hart.compute(Alu::Add, Width::Full, base, offset)
}

impl Alu {
    /// The result for numbers of 32 bits, in the low half; the rest is zero.
    #[inline(always)]
    pub fn on_u32(self, a: u32, b: u32) -> u32 {
        let (sa, sb) = (a as i32, b as i32);
        match self {
            Self::Add => a.wrapping_add(b),
            Self::Sub => a.wrapping_sub(b),
            Self::Sll => a.wrapping_shl(b),
            Self::Slt => u32::from(sa < sb),
            Self::Sltu => u32::from(a < b),
            Self::Xor => a ^ b,
            Self::Srl => a.wrapping_shr(b),
            Self::Sra => sa.wrapping_shr(b) as u32,
            Self::Or => a | b,
            Self::And => a & b,
            Self::Mul => a.wrapping_mul(b),
            Self::Mulh => ((i64::from(sa) * i64::from(sb)) >> 32) as u32,
            Self::Mulhsu => ((i64::from(sa) * i64::from(b)) >> 32) as u32,
            Self::Mulhu => ((u64::from(a) * u64::from(b)) >> 32) as u32,
            Self::Div if b == 0 => u32::MAX,
            Self::Div => sa.wrapping_div(sb) as u32,
            Self::Divu => a.checked_div(b).unwrap_or(u32::MAX),
            Self::Rem if b == 0 => a,
            Self::Rem => sa.wrapping_rem(sb) as u32,
            Self::Remu => a.checked_rem(b).unwrap_or(a),
            Self::Second => b,
            Self::Min => sa.min(sb) as u32,
            Self::Max => sa.max(sb) as u32,
            Self::Minu => a.min(b),
            Self::Maxu => a.max(b),
        }
    }

    /// The result for numbers of 64 bits.
    #[inline(always)]
    pub fn on_u64(self, a: u64, b: u64) -> u64 {
        let (sa, sb) = (a as i64, b as i64);
        match self {
            Self::Add => a.wrapping_add(b),
            Self::Sub => a.wrapping_sub(b),
            Self::Sll => a.wrapping_shl(b as u32),
            Self::Slt => u64::from(sa < sb),
            Self::Sltu => u64::from(a < b),
            Self::Xor => a ^ b,
            Self::Srl => a.wrapping_shr(b as u32),
            Self::Sra => sa.wrapping_shr(b as u32) as u64,
            Self::Or => a | b,
            Self::And => a & b,
            Self::Mul => a.wrapping_mul(b),
            Self::Mulh => ((i128::from(sa) * i128::from(sb)) >> 64) as u64,
            Self::Mulhsu => ((i128::from(sa) * i128::from(b)) >> 64) as u64,
            Self::Mulhu => ((u128::from(a) * u128::from(b)) >> 64) as u64,
            Self::Div if b == 0 => u64::MAX,
            Self::Div => sa.wrapping_div(sb) as u64,
            Self::Divu => a.checked_div(b).unwrap_or(u64::MAX),
            Self::Rem if b == 0 => a,
            Self::Rem => sa.wrapping_rem(sb) as u64,
            Self::Remu => a.checked_rem(b).unwrap_or(a),
            Self::Second => b,
            Self::Min => sa.min(sb) as u64,
            Self::Max => sa.max(sb) as u64,
            Self::Minu => a.min(b),
            Self::Maxu => a.max(b),
        }
    }
}

impl Test {
    /// For 64-bit numbers. Narrower ones must be sign-extended, which keeps
    /// their unsigned order too.
    #[inline(always)]
    pub fn holds(self, a: u64, b: u64) -> bool {
        match self {
            Self::Eq => a == b,
            Self::Ne => a != b,
            Self::Lt => (a as i64) < b as i64,
            Self::Ge => a as i64 >= b as i64,
            Self::Ltu => a < b,
            Self::Geu => a >= b,
        }
    }
}
