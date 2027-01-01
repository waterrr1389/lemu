//! Where the results of an instruction come from, found by executing it with
//! values that know their origin instead of numbers.

use super::{
    inst::{Alu, Exception, Inst, Jump, Op, Update, Width},
    machine::{FIRST_VECTOR, REGISTERS, SP},
    semantics::{Elements, Hart, Made, Way, execute_any},
    sysreg::{
        CURRENT_EL, ELR, FPCR, FPSR, ICC_HPPIR0, ICC_HPPIR1, ICC_IAR0, ICC_IAR1, ICC_RPR, NZCV,
        PAR, SP_EL0, SP_EL1, SPSEL, SPSR,
    },
};
use crate::{Access, AccessKind, Derivation, Explanation, Flow, Location, Step};

pub(super) fn flow(raw: u32) -> Flow {
    match Inst::decode(raw).map(|inst| inst.op) {
        Some(Op::Branch { link: true } | Op::BranchRegister(Jump::Call)) => Flow::Call,
        Some(Op::BranchRegister(Jump::Return)) => Flow::Return,
        Some(Op::BranchRegister(Jump::Jump)) => Flow::Jump { indirect: true },
        Some(Op::Branch { link: false }) => Flow::Jump { indirect: false },
        Some(Op::ExceptionReturn) => Flow::TrapReturn,
        _ => Flow::Next,
    }
}

/// See [`Computer::explain`](crate::Computer::explain).
pub(super) fn explain(step: &Step, maker: &dyn Fn(u8) -> Option<u32>) -> Explanation {
    let inst = step.inst.and_then(|(raw, _)| Inst::decode(raw));
    let Some(inst) = inst.filter(|_| step.trap.is_none()) else {
        return Explanation::default();
    };
    let accesses = step.accesses.iter().copied();
    let accesses: Vec<_> = accesses.filter(|a| a.kind.by_instruction()).collect();
    let mut tracker = Tracker {
        step,
        accesses: &accesses,
        maker,
        found: Explanation::default(),
    };
    // One that completed does not stop here either.
    let _ = execute_any(&mut tracker, &inst);
    tracker.found
}

struct Tracker<'a> {
    step: &'a Step,
    /// Those that no operation has claimed yet.
    accesses: &'a [Access],
    maker: &'a dyn Fn(u8) -> Option<u32>,
    found: Explanation,
}

/// An origin, with the number if it is part of the instruction.
#[derive(Clone)]
struct Value {
    origin: Derivation,
    number: Option<u64>,
}

impl From<Derivation> for Value {
    fn from(origin: Derivation) -> Self {
        Self {
            origin,
            number: None,
        }
    }
}

fn place(access: &Access) -> Location {
    Location::Memory {
        addr: access.addr,
        size: access.size,
    }
}

/// The locations that values were made from.
fn sources<'a>(values: impl IntoIterator<Item = &'a Value>) -> Vec<Location> {
    let mut all = vec![];
    for value in values {
        let from = match &value.origin {
            Derivation::Copy(from) => std::slice::from_ref(from),
            Derivation::Computed(from) => from,
            _ => &[],
        };
        for source in from {
            if !all.contains(source) {
                all.push(*source);
            }
        }
    }
    all
}

/// What instructions cannot do that completed.
struct Stopped;

impl Tracker<'_> {
    fn register_at(&self, index: u8) -> Location {
        Location::Register {
            hart: self.step.hart,
            index,
        }
    }

    fn control_at(&self, index: u16) -> Location {
        Location::Control {
            hart: self.step.hart,
            index,
        }
    }

    /// The value of a location before the instruction.
    fn read(&mut self, location: Location) -> Value {
        if !self.found.reads.contains(&location) {
            self.found.reads.push(location);
        }
        Derivation::Copy(location).into()
    }

    fn write(&mut self, location: Location, value: Value) {
        self.found.results.push((location, value.origin));
    }

    /// The accesses that make up the next `size` bytes loaded or stored. There
    /// are several if they cross a page.
    fn claim(&mut self, writes: bool, size: u8) -> &[Access] {
        let mut left = size;
        let mut count = 0;
        while let Some(access) = self.accesses.get(count)
            && left > 0
            && access.kind.writes() == writes
        {
            left = left.saturating_sub(access.size);
            count += 1;
        }
        let (claimed, rest) = self.accesses.split_at(count);
        self.accesses = rest;
        claimed
    }

    /// What the instruction does that made a register, if this is known and the
    /// value is that of the register.
    fn made(&self, value: &Value) -> Option<Op> {
        let Derivation::Copy(Location::Register { index, .. }) = value.origin else {
            return None;
        };
        Some(Inst::decode((self.maker)(index)?)?.op)
    }

    fn load_number(&mut self, size: u8) -> Value {
        let accesses = self.claim(false, size).to_vec();
        for access in accesses.iter().filter(|a| a.kind == AccessKind::Load) {
            self.read(place(access));
        }
        match &accesses[..] {
            [one] => match one.kind {
                AccessKind::Input => Derivation::Input,
                AccessKind::DeviceLoad => Derivation::Device,
                _ => Derivation::Copy(place(one)),
            },
            parts => Derivation::Computed(parts.iter().map(place).collect()),
        }
        .into()
    }

    fn store_number(&mut self, size: u8, value: &Value) {
        let places: Vec<_> = self.claim(true, size).iter().map(place).collect();
        for (i, place) in places.into_iter().enumerate() {
            // Only the first one gets the low bytes of the value.
            let origin = match (&value.origin, i) {
                (Derivation::Constant, _) | (_, 0) => value.origin.clone(),
                _ => Derivation::Computed(sources([value])),
            };
            self.found.results.push((place, origin));
        }
    }

    fn load_numbers(&mut self, size: u8, pair: bool) -> [Value; 2] {
        let first = self.load_number(size);
        let second = match pair {
            true => self.load_number(size),
            false => self.constant(0),
        };
        [first, second]
    }

    /// Those that were stored, which may be none.
    fn store_numbers(&mut self, size: u8, pair: bool, values: &[Value; 2]) {
        for value in &values[..=usize::from(pair)] {
            self.store_number(size, value);
        }
    }

    /// The registers that an access of another one has changed. These are only ones that
    /// show the state of the interrupt controller.
    fn others_changed(&mut self, accessed: u16) {
        for &(number, _) in &self.step.controls {
            if number != accessed {
                self.write(self.control_at(number), Derivation::Device.into());
            }
        }
    }

    /// Reads `FPSR`, whose flags stay, and writes it if the step has changed it, which depends
    /// on these locations too.
    fn add_status(&mut self, mut from: Vec<Location>) {
        let status = self.control_at(FPSR);
        self.read(status);
        if self.step.controls.iter().any(|control| control.0 == FPSR) {
            from.push(status);
            self.write(status, Derivation::Computed(from).into());
        }
    }

    /// The stack pointer, if another one has come into use.
    fn stack_pointer_changed(&mut self) {
        let sp = |r: &(u8, u64)| r.0 == SP;
        let selected = self.step.controls.iter().rfind(|c| c.0 == SPSEL);
        if let Some(&(_, spsel)) = selected
            && self.step.registers.iter().any(sp)
        {
            let number = if spsel & 1 == 1 { SP_EL1 } else { SP_EL0 };
            let value = self.read(self.control_at(number));
            self.write(self.register_at(SP), value);
        }
    }
}

impl Hart for Tracker<'_> {
    type Value = Value;
    type Stop = Stopped;

    fn constant(&mut self, value: u64) -> Value {
        Value {
            origin: Derivation::Constant,
            number: Some(value),
        }
    }
    fn register(&mut self, index: u8) -> Value {
        match index {
            31 => self.constant(0),
            _ => self.read(self.register_at(index)),
        }
    }
    fn set_register(&mut self, index: u8, value: Value) {
        if index != 31 {
            self.write(self.register_at(index), value);
        }
    }
    fn vector(&mut self, half: u8) -> Value {
        self.read(self.register_at(FIRST_VECTOR + half))
    }
    fn set_vector(&mut self, half: u8, value: Value) {
        self.write(self.register_at(FIRST_VECTOR + half), value);
    }
    fn need_vectors(&mut self) -> Result<(), Stopped> {
        Ok(())
    }
    fn stack_pointer(&mut self) -> Value {
        self.read(self.register_at(SP))
    }
    fn set_stack_pointer(&mut self, value: Value) {
        self.write(self.register_at(SP), value);
    }
    fn stack_base(&mut self) -> Result<Value, Stopped> {
        Ok(self.stack_pointer())
    }
    fn flags(&mut self) -> Value {
        self.read(self.control_at(NZCV))
    }
    fn set_flags(&mut self, value: Value) {
        self.write(self.control_at(NZCV), value);
    }
    fn relative(&mut self, _: bool, _: u64) -> Value {
        Derivation::Constant.into()
    }

    fn alu(&mut self, f: Alu, width: Width, a: Value, b: Value) -> Value {
        // A value in disguise, perhaps cut to its low bytes.
        match (f, a.number, b.number) {
            (_, Some(a), Some(b)) => return self.constant(f.on(width, a, b)),
            (Alu::Add | Alu::Or | Alu::Xor, Some(0), _) => return b,
            (Alu::Add | Alu::Sub | Alu::Or | Alu::Xor | Alu::AndNot, _, Some(0)) => return a,
            (Alu::And, _, Some(0xff | 0xffff | 0xffff_ffff)) => return a,
            // The two halves of an address.
            (Alu::Add, _, Some(_)) if matches!(self.made(&a), Some(Op::Adr { page: true })) => {
                return Derivation::Constant.into();
            }
            _ => {}
        }
        Derivation::Computed(sources([&a, &b])).into()
    }
    fn compute<const N: usize>(
        &mut self,
        made: Made,
        operands: [Value; N],
        f: impl FnOnce([u64; N]) -> u64,
    ) -> Value {
        let numbers = operands.each_ref().map(|value| value.number);
        if numbers.iter().all(Option::is_some) {
            return self.constant(f(numbers.map(Option::unwrap_or_default)));
        }
        match made {
            Made::Copied => operands[0].origin.clone().into(),
            Made::Completed if matches!(self.made(&operands[0]), Some(Op::Move(_))) => {
                Derivation::Constant.into()
            }
            _ => Derivation::Computed(sources(&operands)).into(),
        }
    }
    /// `FPSR` is a result only if the step has changed it. The instruction always depends
    /// on it, as it keeps what is set there.
    fn compute_float<const N: usize>(
        &mut self,
        operands: [Value; N],
        _: impl FnOnce([u64; N], u64) -> (u64, u64),
    ) -> Value {
        let settings = self.read(self.control_at(FPCR));
        let from = sources(operands.iter().chain([&settings]));
        self.add_status(from.clone());
        Derivation::Computed(from).into()
    }
    /// Here too, and it is one result of all operands.
    fn compute_saturated<const N: usize, const M: usize>(
        &mut self,
        operands: [[Value; N]; M],
        _: impl Fn(u8, [u64; N]) -> (u64, bool),
    ) -> [Value; M] {
        self.add_status(sources(operands.iter().flatten()));
        operands.map(|operands| Derivation::Computed(sources(&operands)).into())
    }
    /// The same, and each result also depends on `FPCR`.
    fn compute_float_halves<const N: usize, const M: usize>(
        &mut self,
        operands: [[Value; N]; M],
        _: impl Fn(u8, [u64; N], u64) -> (u64, u64),
    ) -> [Value; M] {
        let settings = self.read(self.control_at(FPCR));
        self.add_status(sources(operands.iter().flatten().chain([&settings])));
        operands.map(|operands| {
            let from = sources(operands.iter().chain([&settings]));
            Derivation::Computed(from).into()
        })
    }
    fn branch(&mut self, _: Value, _: u64) -> Option<Value> {
        None
    }

    fn load(&mut self, _: Value, size: u8, _: Way) -> Result<Value, Stopped> {
        Ok(self.load_number(size))
    }
    fn store(&mut self, _: Value, size: u8, _: Way, value: Value) -> Result<(), Stopped> {
        self.store_number(size, &value);
        Ok(())
    }
    fn load_several<const N: usize>(
        &mut self,
        _: Value,
        size: u8,
        _: u8,
    ) -> Result<[Value; N], Stopped> {
        Ok(std::array::from_fn(|_| self.load_number(size)))
    }
    fn store_several<const N: usize>(
        &mut self,
        _: Value,
        size: u8,
        _: u8,
        values: [Value; N],
    ) -> Result<(), Stopped> {
        for value in &values {
            self.store_number(size, value);
        }
        Ok(())
    }
    fn load_elements(
        &mut self,
        _: Value,
        size: u8,
        count: usize,
    ) -> Result<Elements<Value>, Stopped> {
        Ok(std::array::from_fn(|i| match i < count {
            true => self.load_number(size),
            false => self.constant(0),
        }))
    }
    fn store_elements(
        &mut self,
        _: Value,
        size: u8,
        count: usize,
        elements: Elements<Value>,
    ) -> Result<(), Stopped> {
        for element in &elements[..count] {
            self.store_number(size, element);
        }
        Ok(())
    }
    fn load_exclusive(&mut self, _: Value, size: u8, pair: bool) -> Result<[Value; 2], Stopped> {
        Ok(self.load_numbers(size, pair))
    }
    fn store_exclusive(
        &mut self,
        _: Value,
        size: u8,
        pair: bool,
        values: [Value; 2],
    ) -> Result<Value, Stopped> {
        self.store_numbers(size, pair, &values);
        // Whether it succeeded is up to the mark, which has no name.
        Ok(Derivation::Computed(vec![]).into())
    }
    fn clear_exclusive(&mut self) {}
    fn atomic(&mut self, f: Update, _: Value, size: u8, value: Value) -> Result<Value, Stopped> {
        let old = self.load_number(size);
        let new = match f {
            Update::Swap => value,
            _ => Derivation::Computed(sources([&old, &value])).into(),
        };
        self.store_number(size, &new);
        Ok(old)
    }
    fn compare_swap(
        &mut self,
        _: Value,
        size: u8,
        pair: bool,
        _: [Value; 2],
        new: [Value; 2],
    ) -> Result<[Value; 2], Stopped> {
        let old = self.load_numbers(size, pair);
        self.store_numbers(size, pair, &new);
        Ok(old)
    }

    fn control(&mut self, number: u16) -> Result<Value, Stopped> {
        self.others_changed(number);
        Ok(match number {
            // They have no value of their own, but show what the controller has found.
            ICC_IAR0 | ICC_IAR1 | ICC_HPPIR0 | ICC_HPPIR1 | ICC_RPR => Derivation::Device.into(),
            _ => self.read(self.control_at(number)),
        })
    }
    fn set_control(&mut self, number: u16, value: Value) -> Result<(), Stopped> {
        self.write(self.control_at(number), value);
        self.others_changed(number);
        self.stack_pointer_changed();
        Ok(())
    }
    /// `DC ZVA` stores zeros, and `AT` translates an address, for which the tables
    /// are not named, as they are not for a load.
    fn maintain(&mut self, _: u16, operand: Value) -> Result<(), Stopped> {
        for access in self.accesses {
            let place = place(access);
            self.found.results.push((place, Derivation::Constant));
        }
        if self.step.controls.iter().any(|control| control.0 == PAR) {
            let result = Derivation::Computed(sources([&operand]));
            self.write(self.control_at(PAR), result.into());
        }
        Ok(())
    }
    /// The machine has answered a call. Which arguments it looked at is up to the
    /// function, whose number is the first one.
    fn exception(&mut self, _: Exception, _: u16) -> Result<(), Stopped> {
        let mut used = vec![self.register(0), self.register(1)];
        for access in self.accesses.iter().filter(|a| a.kind == AccessKind::Load) {
            used.push(self.read(place(access)));
        }
        // CPU_ON gives its third argument to the core that it starts, as the first one.
        if let Some((hart, _)) = self.step.started {
            let argument = self.register(3);
            self.write(Location::Register { hart, index: 0 }, argument);
            for index in 1..REGISTERS.len() as u8 {
                let place = Location::Register { hart, index };
                self.write(place, Derivation::Constant.into());
            }
            used.push(self.register(2));
        }
        if !self.step.registers.is_empty() {
            self.set_register(0, Derivation::Computed(sources(&used)).into());
        }
        Ok(())
    }
    fn hint(&mut self, _: u16) -> Result<(), Stopped> {
        Ok(())
    }
    fn undefined(&mut self) -> Stopped {
        Stopped
    }
    fn exception_return(&mut self) -> Result<Value, Stopped> {
        let next = self.read(self.control_at(ELR));
        // Whether the return is legal depends on the present level.
        self.read(self.control_at(CURRENT_EL));
        let state = self.read(self.control_at(SPSR));
        let state = Value::from(Derivation::Computed(sources([&state])));
        for &(number, _) in &self.step.controls {
            self.write(self.control_at(number), state.clone());
        }
        self.stack_pointer_changed();
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A register of the only hart.
    fn register(index: u8) -> Location {
        Location::Register { hart: 0, index }
    }

    fn control(index: u16) -> Location {
        Location::Control { hart: 0, index }
    }

    /// Derivation of the only result of an instruction that accesses no memory.
    fn origin(raw: u32, maker: Option<u32>) -> Derivation {
        let step = Step {
            inst: Some((raw, 4)),
            ..Step::default()
        };
        let mut results = explain(&step, &|_| maker).results;
        assert_eq!(results.len(), 1, "{raw:#x}");
        results.remove(0).1
    }

    #[test]
    fn copies_keep_the_value_and_name_its_source() {
        for raw in [
            0xaa01_03e0, // mov x0, x1
            0x2a01_03e0, // mov w0, w1
            0x9100_0020, // add x0, x1, #0
            0xcb1f_0020, // sub x0, x1, xzr
            0x9240_1c20, // and x0, x1, #0xff
            0x5300_1c20, // uxtb w0, w1
            0x9340_7c20, // sxtw x0, w1
            0x8b21_43e0, // add x0, sp, w1, uxtw: see below
        ] {
            let expected = match raw {
                0x8b21_43e0 => Derivation::Computed(vec![register(31), register(1)]),
                _ => Derivation::Copy(register(1)),
            };
            assert_eq!(origin(raw, None), expected, "{raw:#x}");
        }
        for raw in [
            0xcb01_03e0, // neg x0, x1
            0xaa21_03e0, // mvn x0, x1
            0x9100_0420, // add x0, x1, #1
            0xd344_fc20, // lsr x0, x1, #4
            0xd340_1020, // ubfx x0, x1, #0, #5
        ] {
            let computed = Derivation::Computed(vec![register(1)]);
            assert_eq!(origin(raw, None), computed, "{raw:#x}");
        }
        assert_eq!(origin(0x9100_03fd, None), Derivation::Copy(register(31))); // mov x29, sp
    }

    #[test]
    fn pairs_of_instructions_make_one_value() {
        let adrp = Some(0xb000_0001); // adrp x1, 0x1000
        assert_eq!(origin(0x9112_3420, adrp), Derivation::Constant); // add x0, x1, #0x48d
        let movz = Some(0xd280_0020); // mov x0, #1
        assert_eq!(origin(0xf2a0_0040, movz), Derivation::Constant); // movk x0, #2, lsl #16
        let computed = |from| Derivation::Computed(vec![register(from)]);
        assert_eq!(origin(0x9112_3420, None), computed(1));
        assert_eq!(origin(0xf2a0_0040, Some(0xf2a0_0040)), computed(0));
    }

    #[test]
    fn conditions_and_carries_are_read_from_the_flags() {
        let from = |raw| origin(raw, None);
        let all = |of: &[u8]| {
            let registers = of.iter().map(|&index| register(index));
            Derivation::Computed([control(NZCV)].into_iter().chain(registers).collect())
        };
        assert_eq!(from(0x9a9f_17e0), all(&[])); // cset x0, eq
        assert_eq!(from(0x9a82_1020), all(&[1, 2])); // csel x0, x1, x2, ne
        let sum = Derivation::Computed(vec![register(1), register(2), control(NZCV)]);
        assert_eq!(from(0x9a02_0020), sum); // adc x0, x1, x2
        let compared = Derivation::Computed(vec![register(1), register(2)]);
        assert_eq!(from(0xeb02_003f), compared); // cmp x1, x2
    }

    #[test]
    fn system_registers_carry_values() {
        let exchanged = Derivation::Copy(register(3));
        assert_eq!(origin(0xd518_d083, None), exchanged); // msr tpidr_el1, x3
        let tpidr = Derivation::Copy(control(0xc684));
        assert_eq!(origin(0xd538_d083, None), tpidr); // mrs x3, tpidr_el1
    }

    #[test]
    fn a_change_of_level_brings_another_stack_pointer() {
        let step = Step {
            inst: Some((0xd69f_03e0, 4)), // eret
            controls: vec![(NZCV, 0), (CURRENT_EL, 0), (SPSEL, 0)],
            registers: vec![(31, 0x1000)],
            ..Step::default()
        };
        let results = explain(&step, &|_| None).results;
        let state = Derivation::Computed(vec![control(SPSR)]);
        let expected = [
            (control(NZCV), state.clone()),
            (control(CURRENT_EL), state.clone()),
            (control(SPSEL), state),
            (register(31), Derivation::Copy(control(SP_EL0))),
        ];
        assert_eq!(results, expected);
    }

    #[test]
    fn calls_and_returns_follow_the_architecture() {
        for (raw, expected) in [
            (0x9400_0010, Flow::Call),                    // bl
            (0xd63f_0020, Flow::Call),                    // blr x1
            (0xd65f_03c0, Flow::Return),                  // ret
            (0xd65f_0020, Flow::Return),                  // ret x1
            (0xd61f_0020, Flow::Jump { indirect: true }), // br x1
            (0x1400_0010, Flow::Jump { indirect: false }),
            (0xd69f_03e0, Flow::TrapReturn),
            (0x5400_0040, Flow::Next), // b.eq
            (0xd400_0001, Flow::Next), // svc
        ] {
            assert_eq!(flow(raw), expected, "{raw:#x}");
        }
    }
}
