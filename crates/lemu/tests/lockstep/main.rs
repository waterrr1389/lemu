//! Executes random programs on this machine and on QEMU, and compares the two
//! after every step.
//!
//! `LEMU_ROUNDS` sets how many programs run, `LEMU_SEED` which.
//! Older versions of QEMU differ from the manual where 11.1 does not;
//! `lockstep/build-qemu.sh` builds that one.

#![cfg(unix)]

mod qemu;

use lemu::{
    Access, AccessKind, Computer, Config, Machine, Observer, Stop, Trap,
    riscv::{
        RAM_BASE, Xlen, csr_name, disassemble,
        float::Format,
        inst::{Inst, Op, System, TABLE},
    },
};
use qemu::Qemu;

const MEGABYTES: usize = 16;
const STEPS: usize = 400;

// Where the parts of a program are, from the start of RAM.
const CODE: u64 = 0x1000;
const CODE_SIZE: u64 = 0x2000;
const TABLES: u64 = 0x3000;
const DATA: u64 = 0x4000;
const DATA_SIZE: u64 = 0x2000;
/// Page tables, one page for each level.
const PAGING: u64 = 0x6000;
const SIZE: usize = 0x9000;

/// Registers that usually point into the data. Compressed instructions can use
/// all of them.
const POINTERS: [u8; 3] = [2, 8, 9];

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }

    fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64) as usize]
    }

    /// Numbers near which mistakes live.
    fn value(&mut self) -> u64 {
        let power = 1u64 << self.below(64);
        match self.below(8) {
            0 => 0,
            1 => u64::MAX,
            2 => power,
            3 => power.wrapping_neg(),
            4 => power - 1,
            5 => self.below(64),
            6 => self.next() as i32 as u64,
            _ => self.next(),
        }
    }

    /// The bits of a number, often a special one or close to a limit.
    fn float(&mut self) -> u64 {
        let format = self.pick(&[Format::Single, Format::Double]);
        let (exponent, fraction) = match format {
            Format::Single => (8, 23),
            Format::Double => (11, 52),
        };
        let largest = (1u64 << exponent) - 1;
        let middle = largest / 2;
        let power = match self.below(8) {
            0 => 0,
            1 => 1,
            2 => largest - 1,
            3 => largest,
            // Around the limits of integers.
            4 => middle + self.pick(&[30, 31, 32, 62, 63, 64]),
            5 => self.below(largest + 1),
            _ => middle - 2 + self.below(5),
        };
        let ones = (1u64 << fraction) - 1;
        let digits = match self.below(6) {
            0 | 1 => 0,
            2 => 1,
            3 => ones,
            4 => 1 << (fraction - 1),
            _ => self.next() & ones,
        };
        let sign = self.below(2) << (exponent + fraction);
        let number = sign | power << fraction | digits;
        // Without ones above it, a single is not a number for the hart.
        if self.one_in(16) {
            number
        } else {
            format.boxed(number)
        }
    }

    fn data(&mut self) -> u64 {
        RAM_BASE + DATA + 0x400 + self.below(DATA_SIZE - 0x800)
    }

    fn code(&mut self) -> u64 {
        RAM_BASE + CODE + (self.below(CODE_SIZE - 0x100) & !3)
    }
}

/// What the two harts are.
#[derive(Clone, Copy)]
struct Hart {
    xlen: Xlen,
    compressed: bool,
    float: bool,
    /// Also protected memory.
    supervisor: bool,
}

/// CSRs that a program starts with random values in, and those that it changes.
const CSRS: &[u16] = &[
    0x300, 0x304, 0x305, 0x306, 0x340, 0x341, 0x342, 0x343, 0x344, 0x301,
];
/// As above, for a hart with supervisor mode. The address space comes last but
/// for the registers that must not change after it.
const SUPERVISOR: &[u16] = &[
    0x302, 0x303, 0x304, 0x305, 0x306, 0x340, 0x341, 0x342, 0x343, 0x105, 0x106, 0x10a, 0x140,
    0x141, 0x142, 0x143, 0x3b0, 0x3b1, 0x3b2, 0x3b3, 0x3a0, 0x180, 0x344, 0x300,
];
/// Other names for some of them, which programs use too.
const ALIASES: &[u16] = &[0x100, 0x104, 0x144];
/// Those of floating point.
const FLOAT: &[u16] = &[0x001, 0x002, 0x003];
/// CSRs that are only read, among them some that do not exist.
const READ_ONLY: &[u16] = &[0xf11, 0xf14, 0x7c0, 0x5c0, 0xcff, 0x3ff];

impl Hart {
    fn bits(self) -> usize {
        if self.xlen == Xlen::Rv32 { 32 } else { 64 }
    }

    fn config(self) -> Config {
        Config {
            xlen: self.xlen,
            compressed: self.compressed,
            float: self.float,
            supervisor: self.supervisor,
            pmp: if self.supervisor { 16 } else { 0 },
            ram: vec![(RAM_BASE, (MEGABYTES as u64) << 20)],
            ..Config::default()
        }
    }

    fn qemu(self) -> Qemu {
        let bits = self.bits();
        let compressed = if self.compressed { "on" } else { "off" };
        let supervisor = match (self.supervisor, bits) {
            (false, _) => "s=off,mmu=off,pmp=off",
            (_, 32) => "s=on,mmu=on,pmp=on,sv32=on,sstc=on,svadu=on",
            _ => "s=on,mmu=on,pmp=on,sv39=on,sstc=on,svadu=on",
        };
        let float = if self.float { "on" } else { "off" };
        let cpu = format!(
            "rv{bits}i,m=on,a=on,f={float},d={float},c={compressed},zicsr=on,zifencei=on,zicntr=on,u=on,{supervisor}"
        );
        Qemu::start(bits, &cpu, self.float, MEGABYTES)
    }

    fn csrs(self) -> Vec<u16> {
        if !self.supervisor {
            return CSRS.to_vec();
        }
        // The half of menvcfg that says who marks pages.
        let marks = if self.bits() == 32 { 0x31a } else { 0x30a };
        [&[marks], SUPERVISOR].concat()
    }

    /// The bits of a CSR that both harts have. QEMU keeps many that belong to
    /// extensions the hart does not have.
    fn comparable(self, csr: u16) -> u64 {
        if self.supervisor {
            return match csr {
                0x302 => 0xb3ff,
                0x303 | 0x144 | 0x104 => 0x222,
                0x304 | 0x344 => 0xaaa,
                0x10a => 1,
                0x30a => 1 << 61 | 1,
                0x31a => 1 << 29,
                _ => u64::MAX,
            };
        }
        match csr {
            0x300 => {
                let float = if self.float {
                    1 << (self.bits() - 1) | 3 << 13
                } else {
                    0
                };
                float | 3 << 32 | 1 << 21 | 1 << 17 | 3 << 11 | 1 << 7 | 1 << 3
            }
            0x304 | 0x344 => 0x888,
            _ => u64::MAX,
        }
    }

    /// A value that leads somewhere more often than a random one.
    fn csr_value(self, csr: u16, random: &mut Random) -> u64 {
        let value = self.csr_value_without_float(csr, random);
        if csr == 0x300 && self.float {
            // Mostly on.
            let state = random.pick(&[0, 1, 2, 3, 3, 3, 3, 3]);
            return value & !(3 << 13) | state << 13;
        }
        value
    }

    fn csr_value_without_float(self, csr: u16, random: &mut Random) -> u64 {
        match csr {
            0x30a | 0x31a if random.one_in(3) => 0,
            0x30a => 1 << 61,
            0x31a => 1 << 29,
            0x305 => random.code() | u64::from(random.one_in(4)),
            0x105 => self.virtual_code(random) | u64::from(random.one_in(4)),
            0x341 | 0x141 => self.virtual_code(random) | random.below(4),
            // Most exceptions and interrupts, with a few exceptions.
            0x302 | 0x303 if !random.one_in(4) => !random.value() & self.comparable(csr),
            0x180 => {
                let mode = if self.bits() == 32 { 1 << 31 } else { 8 << 60 };
                let mode = if random.one_in(5) { 0 } else { mode };
                mode | (RAM_BASE + PAGING) >> 12
            }
            // Entries that protect parts of the data and of the page tables,
            // and one after them that allows everything.
            0x3b0..=0x3b2 => {
                let size = random.pick(&[4, 8, 64, 4096, 8192]);
                let at = random.pick(&[CODE, DATA, DATA, DATA, PAGING]) + random.below(0x1000);
                ((RAM_BASE + at) & !(size - 1)) >> 2 | (size / 8).saturating_sub(1)
            }
            0x3b3 => u64::MAX,
            0x3a0 => {
                let entry = |random: &mut Random| {
                    // Off, or some range with some rights. Never locked, since
                    // that would last.
                    let mode = random.pick(&[0, 0, 1, 2, 3]) << 3;
                    let rights = random.pick(&[0, 1, 3, 4, 5, 7]);
                    mode | rights
                };
                (0..3).fold(0x1f, |all, _| all << 8 | entry(random))
            }
            0x300 if self.supervisor => {
                // Mostly to a lower level, and as wide as the hart. Setting up
                // goes on without interrupts and translation.
                let level = random.pick(&[0, 0, 1, 1, 1, 3]) << 11;
                let widths = if self.bits() == 32 { 0 } else { 0xa << 32 };
                random.next() & 0x7c_19a2 & !(3 << 11) | level | widths
            }
            // User mode is as wide as the hart. QEMU could make it narrower.
            0x300 => random.value() & self.comparable(csr) & !(3 << 32) | 2 << 32,
            _ => random.value() & self.comparable(csr),
        }
    }

    /// Where code is for lower levels: most of it is mapped at its physical
    /// address and at others.
    fn virtual_code(self, random: &mut Random) -> u64 {
        random.code()
    }

    /// Page tables that map the program and random pages, with random rights.
    fn page_tables(self, random: &mut Random) -> Vec<u8> {
        let rv32 = self.bits() == 32;
        let size = if rv32 { 4 } else { 8 };
        let mut tables = vec![0; 0x3000];
        let mut put = |table: usize, index: usize, entry: u64| {
            let at = table * 0x1000 + index * size;
            tables[at..at + size].copy_from_slice(&entry.to_le_bytes()[..size]);
        };
        let page = |offset: u64| (RAM_BASE + offset) >> 12 << 10;
        // The lowest table is for the 4 MiB or 2 MiB at the start of RAM. The
        // tables above it also have large pages.
        let levels: &[(usize, usize)] = if rv32 {
            &[(0, 0x200)]
        } else {
            &[(0, 2), (1, 0)]
        };
        for (i, &(table, index)) in levels.iter().enumerate() {
            let next = if i + 1 == levels.len() { 2 } else { 1 };
            put(table, index, page(0x1000 * next + PAGING) | 1);
            let shift = if rv32 || table == 1 { 0 } else { 18 };
            let base = if table == 0 && !rv32 {
                2 << shift
            } else {
                RAM_BASE >> 12
            };
            // The same memory once more as a large page, perhaps not aligned.
            let odd = if random.one_in(4) { 1 << 10 } else { 0 };
            put(table, index + 1, base << 10 | odd | self.rights(random));
        }
        for i in 0..16 {
            // Pages at their own address, or at that of another.
            let to = if random.one_in(4) { random.below(9) } else { i };
            put(2, i as usize, page(to * 0x1000) | self.rights(random));
        }
        tables
    }

    fn rights(self, random: &mut Random) -> u64 {
        match random.below(12) {
            0 => random.next() & 0x3ff,
            // Everything, for one level, not yet used or used.
            1..4 => 0x0f | random.pick(&[0, 0x40, 0xc0]),
            4..7 => 0x1f | random.pick(&[0, 0x40, 0xc0]),
            _ => random.pick(&[0xcf, 0xdf]),
        }
    }

    fn instruction(self, random: &mut Random) -> u32 {
        loop {
            let raw = self.any_instruction(random);
            let inst = Inst::decode(raw, self.xlen);
            // Time passes differently, and a sleeping QEMU does not answer.
            let differs = inst.is_some_and(|inst| match inst.op {
                Op::System(System::Wfi) => true,
                // QEMU has it even without supervisor mode.
                Op::System(System::SfenceVma) => !self.supervisor,
                Op::Csr(_) | Op::CsrImm(_) => {
                    let csr = inst.imm as u16;
                    matches!(csr, 0x7a0..=0x7af | 0xb00..=0xb9f | 0xc00..=0xc9f | 0x320..=0x33f)
                        || !self.supervisor && self.comparable(csr) != u64::MAX
                        || matches!(csr, 0x14d | 0x15d | 0x3a0..=0x3af | 0x30a | 0x31a)
                        || matches!(csr, 0x305 | 0x307 | 0x105 | 0x180) && !random.one_in(8)
                }
                _ => false,
            });
            if !differs {
                return raw;
            }
        }
    }

    fn any_instruction(self, random: &mut Random) -> u32 {
        let noise = random.next() as u32;
        match random.below(16) {
            0 => return noise,
            1..4 => return noise & 0xffff,
            _ => {}
        }
        let row = loop {
            let row = &TABLE[random.below(TABLE.len() as u64) as usize];
            let float = matches!(row.op, Op::Float(..) | Op::FloatLoad(_) | Op::FloatStore(_));
            let exists = row.only.is_none_or(|only| only == self.xlen) && (self.float || !float);
            if exists || random.one_in(16) {
                break row;
            }
        };
        let mut raw = noise & !row.mask | row.bits;
        let mut put = |at: u32, width: u32, value: u32| {
            let field = ((1 << width) - 1) << at;
            raw = raw & !field & !row.mask | value << at & field & !row.mask | row.bits;
        };
        let usually = !random.one_in(16);
        // Pointers are mostly left alone.
        let rd = random.below(32) as u32;
        let writes = !matches!(row.op, Op::Store { .. } | Op::FloatStore(_) | Op::Branch(_));
        if writes && usually && POINTERS.contains(&(rd as u8)) {
            put(7, 5, rd ^ 16);
        }
        let pointer = random.pick(&POINTERS).into();
        match row.op {
            Op::Load { .. } | Op::Store { .. } | Op::FloatLoad(_) | Op::FloatStore(_)
                if usually =>
            {
                put(15, 5, pointer);
                // Small offsets of either sign.
                let high = random.pick(&[0, 1, 0x7e, 0x7f]);
                put(25, 7, high);
            }
            Op::Amo(..) | Op::LoadReserved { .. } | Op::StoreConditional { .. } if usually => {
                put(15, 5, pointer);
            }
            // The mode of the instruction or that of the hart.
            Op::Float(f, _) if f.rounds() && usually => {
                put(12, 3, random.pick(&[0, 1, 2, 3, 4, 7, 7, 7]));
            }
            Op::Branch(_) if usually => put(25, 7, random.pick(&[0, 1, 0x7f])),
            Op::Jal if usually => {
                // From -256 to 254.
                let offset = random.below(256) as i32 * 2 - 256;
                let offset = offset as u32;
                let imm = (offset >> 20 & 1) << 19
                    | (offset >> 1 & 0x3ff) << 9
                    | (offset >> 11 & 1) << 8
                    | offset >> 12 & 0xff;
                put(12, 20, imm);
            }
            Op::Csr(_) | Op::CsrImm(_) if usually => {
                let csr = match random.below(4) {
                    0 => random.pick(READ_ONLY),
                    1 if self.float && random.one_in(2) => random.pick(FLOAT),
                    1 if self.supervisor => random.pick(ALIASES),
                    _ => random.pick(&self.csrs()),
                };
                put(20, 12, csr.into());
                let mask = self.comparable(csr);
                if mask != u64::MAX {
                    // Only small numbers, without the bits that differ.
                    let number = noise >> 15 & 0x1f & mask as u32;
                    return raw & !(0x1f << 15) | number << 15 | 4 << 12;
                }
            }
            _ => {}
        }
        raw
    }

    /// An image of RAM. It starts with instructions that set up all registers
    /// and enter random code, perhaps in a lower privilege.
    /// Also returns how many instructions that takes.
    fn program(self, random: &mut Random) -> (Vec<u8>, usize) {
        let mut image = vec![0; SIZE];
        let mut put = |at: u64, bytes: &[u8]| {
            image[at as usize..at as usize + bytes.len()].copy_from_slice(bytes);
        };
        let load = if self.bits() == 32 { 0x2003 } else { 0x3003 };
        let load = |rd: u32, slot: u32| (slot * 8) << 20 | 5 << 15 | rd << 7 | load;
        let mut start = vec![
            0x3000_1073,                      // csrw mstatus, zero
            0xfff0_0313,                      // li t1, -1
            0x0200_42b7,                      // lui t0, 0x2004
            0x0062_a023,                      // sw t1, 0(t0): the timer is not set
            0x0062_a223,                      // sw t1, 4(t0)
            0x0200_02b7,                      // lui t0, 0x2000
            0x0002_a023,                      // sw zero, 0(t0): no software interrupt
            TABLES as u32 | 5 << 7 | 0x17,    // auipc t0, TABLES
            (-28i32 as u32) << 20 | 0x2_8293, // addi t0, t0, -28
        ];
        let mut slots = 0;
        if self.float {
            start.push(0x0000_6337); // lui t1, 6
            start.push(0x3003_1073); // csrw mstatus, t1: floating point is on
            for register in 0..32 {
                put(TABLES + 8 * slots, &random.float().to_le_bytes());
                // fld register, slot(t0)
                start.push((slots as u32 * 8) << 20 | 5 << 15 | 3 << 12 | register << 7 | 0x07);
                slots += 1;
            }
            // Any flags and a mode, seldom one that does not exist.
            let mode = if random.one_in(12) {
                5 + random.below(3)
            } else {
                random.below(5)
            };
            let state = mode << 5 | random.pick(&[0, 0, 0, 0x1f, 0x10]);
            put(TABLES + 8 * slots, &state.to_le_bytes());
            start.push(load(6, slots as u32));
            start.push(0x0033_1073); // csrw fcsr, t1
            slots += 1;
        }
        for csr in self.csrs() {
            put(
                TABLES + 8 * slots,
                &self.csr_value(csr, random).to_le_bytes(),
            );
            start.push(load(6, slots as u32));
            start.push(u32::from(csr) << 20 | 6 << 15 | 0x1073); // csrw csr, t1
            slots += 1;
        }
        // Forget a reservation of the program before: sc.w zero, zero, (t0)
        start.push(0x1802_a02f);
        for register in (1..32).filter(|&r| r != 5).chain([5]) {
            let value = if POINTERS.contains(&(register as u8)) {
                random.data() & !(if random.one_in(4) { 0 } else { 7 })
            } else {
                match random.below(6) {
                    0 => random.data(),
                    1 => random.code(),
                    _ => random.value(),
                }
            };
            put(TABLES + 8 * slots, &value.to_le_bytes());
            start.push(load(register, slots as u32));
            slots += 1;
        }
        start.push(0x3020_0073); // mret
        let setup = start.len();
        let start: Vec<u8> = start.iter().flat_map(|raw| raw.to_le_bytes()).collect();
        put(0, &start);

        if self.supervisor {
            put(PAGING, &self.page_tables(random));
        }
        let mut at = CODE;
        while at < CODE + CODE_SIZE {
            let raw = self.instruction(random);
            let len = if raw & 3 == 3 && at + 4 <= CODE + CODE_SIZE {
                4
            } else {
                2
            };
            put(at, &raw.to_le_bytes()[..len]);
            at += len as u64;
        }
        for at in (0..DATA_SIZE).step_by(8) {
            let value = if self.float && random.one_in(2) {
                random.float()
            } else {
                random.value()
            };
            put(DATA + at, &value.to_le_bytes());
        }
        (image, setup)
    }
}

/// The last instruction and what became of it, for messages.
#[derive(Default)]
struct Last {
    pc: u64,
    raw: u32,
    trap: Option<Trap>,
    /// The CSR it wrote and the value.
    control: Option<(u16, u64)>,
    /// Whether it reached memory that is not part of the program.
    outside: bool,
    /// Where it loaded and stored, if it did.
    loaded: Option<u64>,
    stored: Option<std::ops::Range<u64>>,
    /// The floating point register it wrote and the value.
    float: Option<(u8, u64)>,
    /// Whether it changed fcsr.
    flags: bool,
}

impl Observer<Machine> for Last {
    fn fetch(&mut self, pc: u64, raw: u32, _: u8) {
        (self.pc, self.raw) = (pc, raw);
    }
    fn access(&mut self, access: Access) {
        self.outside |=
            access.addr.wrapping_sub(RAM_BASE) >= SIZE as u64 && access.addr >= RAM_BASE;
        match access.kind {
            AccessKind::Load => self.loaded = Some(access.addr),
            AccessKind::Store => {
                self.stored = Some(access.addr..access.addr + u64::from(access.size));
            }
            _ => {}
        }
        // QEMU takes only words at the registers for software interrupts.
        self.outside |= access.size == 8 && (0x200_0000..0x200_4000).contains(&access.addr);
    }
    fn control(&mut self, index: u16, value: u64) {
        // Of several, the first is the one that the instruction names.
        self.control.get_or_insert((index, value));
        self.flags |= index == 0x003;
    }
    fn register(&mut self, index: u8, value: u64) {
        if index >= 32 {
            self.float = Some((index - 32, value));
        }
    }
    fn trap(&mut self, trap: Trap, _: u64) {
        self.trap = Some(trap);
    }
}

impl Last {
    /// Whether QEMU went another way than we do for a reason we know. The
    /// program is over then, since the two cannot be compared any more.
    fn differs(&self) -> bool {
        // Other devices are elsewhere, and QEMU has more of them. A fault in RAM
        // is one of protection, which has to agree.
        let foreign = self.trap.is_some_and(|trap| {
            let absent = matches!(trap.cause, 1 | 5 | 7) && !trap.interrupt;
            absent && !(RAM_BASE..0xffff_f000).contains(&trap.value)
        });
        // A reserved vector mode loses its upper bit here. QEMU ignores the
        // whole write. The ISA manual allows both.
        let vector = matches!(self.control, Some((0x305 | 0x105, value)) if value & 2 != 0);
        // QEMU remembers there what earlier programs stored.
        let outside = self.outside;
        // QEMU calls a misaligned store-conditional without a reservation a
        // load, against the manual, and lets one fail where there is no memory.
        let conditional = self.raw & 0xf800_007f == 0x1800_002f;
        let end = RAM_BASE + ((MEGABYTES as u64) << 20);
        foreign
            || vector
            || outside
            || conditional
                && self
                    .trap
                    .is_some_and(|trap| trap.cause == 6 || trap.cause == 7 && trap.value >= end)
    }
}

impl Last {
    /// Whether the marks in page tables may differ after this step. QEMU reads
    /// for an atomic access before it writes. If it may not write, it has marked
    /// the page as accessed already, or not yet as written. The manual allows it.
    fn marks_differ(&self) -> bool {
        let refused = |trap: Trap| matches!(trap.cause, 7 | 15) && !trap.interrupt;
        self.raw & 0x7f == 0x2f && self.trap.is_some_and(refused)
    }
}

/// Whether QEMU has found memory protected where the manual also allows what we
/// did, or demands it. `elsewhere` is whether it goes on at another place.
fn protected_there(last: &Last, elsewhere: bool, qemu: &mut Qemu) -> bool {
    // A page fault for an atomic access to a page that may not be written comes
    // before what is wrong with the memory. QEMU tries to read first.
    let page_fault = last.marks_differ() && last.trap.is_some_and(|trap| trap.cause == 15);
    // The parts of a misaligned access may be checked one by one. We do so if
    // they are in two pages.
    let data = matches!(last.raw & 0x7f, 0x03 | 0x07 | 0x23 | 0x27) || last.raw & 3 != 3;
    let completed = last.trap.is_none() && data && elsewhere;
    if !page_fault && !completed {
        return false;
    }
    let (cause, value) = match qemu.privilege() {
        3 => (0x342, 0x343),
        _ => (0x142, 0x143),
    };
    let refused = matches!(qemu.csr(cause), Some(5 | 7));
    let crossing = qemu.csr(value).is_some_and(|addr| addr % 4096 > 4088);
    refused && (page_fault || crossing)
}

/// Whether we refused an access of 8 bytes that has an entry of 4 bytes in its
/// middle. The manual says so, but QEMU looks only at both ends of an access.
fn protected_inside(machine: &Machine, last: &Last) -> bool {
    let Some(trap) = last.trap.filter(|trap| matches!(trap.cause, 5 | 7)) else {
        return false;
    };
    // Pages keep the lower part of an address.
    let from = trap.value & 0xfff;
    let modes = machine.control(0x3a0).unwrap();
    (0..4u16).any(|entry| {
        let at = machine.control(0x3b0 + entry).unwrap() << 2 & 0xfff;
        let four_bytes = modes >> (8 * entry + 3) & 3 == 2;
        four_bytes && from < at && at + 4 < from + 8
    })
}

/// Runs one program. Returns how many steps were compared.
fn round(hart: Hart, qemu: &mut Qemu, seed: u64) -> Result<usize, String> {
    let mut random = Random(seed);
    let (image, setup) = hart.program(&mut random);
    let mut machine = Machine::new(hart.config()).unwrap();
    assert!(machine.write(RAM_BASE, &image));
    qemu.restart(RAM_BASE);
    qemu.write(RAM_BASE, &image);

    let mut history = vec![];
    let mut steps = 0;
    let mut reserved = None;
    let mut different = vec![];
    while steps < STEPS && different.is_empty() {
        let mut last = Last::default();
        let waiting = machine.control(0x344).unwrap() & machine.control(0x304).unwrap();
        let stop = machine.run_with(1, &mut last);
        let text = match last.raw {
            0 => String::new(),
            raw => disassemble(raw, last.pc, hart.xlen, |_| None).to_string(),
        };
        // A handler that cannot run ends the program: QEMU traps on forever.
        if stop != Stop::Limit {
            break;
        }
        // QEMU stores and yet reports a failure if the sizes differ. It also
        // compares values, and so fails when the hart itself has stored to the
        // place since. The manual allows both, success and failure.
        let size = last.raw >> 12 & 7;
        let mixed = match last.raw & 0xf800_007f {
            0x1000_002f => {
                reserved = last.loaded.map(|addr| (size, addr, false));
                false
            }
            0x1800_002f => reserved
                .take()
                .is_some_and(|(reserved, _, overwritten)| reserved != size || overwritten),
            _ => {
                if let (Some((size, addr, overwritten)), Some(stored)) =
                    (&mut reserved, &last.stored)
                {
                    *overwritten |= stored.start < *addr + (1 << *size) && *addr < stored.end;
                }
                false
            }
        };
        // Without the extension for more interrupts, QEMU takes the one with the
        // lowest number first and not the one that the manual says.
        let interrupted = last.trap.is_some_and(|trap| trap.interrupt);
        let order = interrupted && waiting.count_ones() > 1;
        // Lower levels are as wide as the hart. QEMU can make them narrower, but
        // ignores a width of zero.
        let narrower = |value: u64| matches!(value >> 32 & 3, 1 | 3) && hart.xlen == Xlen::Rv64;
        let width = matches!(last.control, Some((0x100 | 0x300, value)) if narrower(value))
            && last.trap.is_none();
        if last.differs() || mixed || order || width {
            break;
        }
        steps += 1;
        history.push(format!(
            "{:#x}: {:08x} {text:32} {:?}",
            last.pc, last.raw, last.trap
        ));
        qemu.step();
        let theirs = qemu.registers();
        let elsewhere = theirs[32] != machine.pc();
        if hart.supervisor
            && (protected_there(&last, elsewhere, qemu)
                || elsewhere && protected_inside(&machine, &last))
        {
            return Ok(steps - 1);
        }
        for (i, &theirs) in theirs[..32].iter().enumerate() {
            let ours = machine.register(i as u8);
            if ours != theirs {
                different.push(format!("x{i}: {ours:#x}, QEMU {theirs:#x}"));
            }
        }
        if let Some((register, ours)) = last.float {
            let theirs = qemu.float(register.into());
            if ours != theirs {
                different.push(format!("f{register}: {ours:#x}, QEMU {theirs:#x}"));
            }
        }
        if hart.float && last.raw & 0x7f == 0x53 {
            let ours = machine.control(0x003).unwrap();
            // It cannot be read while floating point is off.
            let theirs = qemu.csr(0x003).unwrap_or(ours);
            if ours != theirs {
                different.push(format!("fcsr: {ours:#x}, QEMU {theirs:#x}"));
            }
        }
        if machine.pc() != theirs[32] {
            let ours = machine.pc();
            different.push(format!("pc: {ours:#x}, QEMU {:#x}", theirs[32]));
        }
        // QEMU may take floating point for changed although fcsr is the same,
        // since it tells more kinds of exceptions apart. The manual allows that.
        let same = last.float.is_none() && !last.flags;
        if hart.float && last.raw & 0x7f == 0x53 && same && different.is_empty() {
            let state = |mstatus: Option<u64>| mstatus.unwrap() >> 13 & 3;
            if state(machine.control(0x300)) != 3 && state(qemu.csr(0x300)) == 3 {
                break;
            }
        }
        let interesting = last.trap.is_some() || last.raw & 0x7f == 0x73;
        if steps >= setup && (interesting || steps == STEPS || !different.is_empty()) {
            for csr in hart.csrs() {
                let mask = hart.comparable(csr);
                let ours = machine.control(csr).unwrap();
                let theirs = qemu.csr(csr).unwrap_or(ours);
                let (ours, theirs) = (ours & mask, theirs & mask);
                if ours != theirs {
                    let name = csr_name(csr).unwrap();
                    different.push(format!("{name}: {ours:#x}, QEMU {theirs:#x}"));
                }
            }
            let (ours, theirs) = (u64::from(machine.privilege()), qemu.privilege());
            if ours != theirs {
                different.push(format!("privilege: {ours}, QEMU {theirs}"));
            }
        }
        if different.is_empty() && last.marks_differ() {
            return Ok(steps);
        }
    }
    // A step that QEMU did not make may have changed memory.
    if steps < STEPS && different.is_empty() {
        return Ok(steps);
    }
    if hart.float {
        for i in 0..32 {
            let (ours, theirs) = (machine.register(32 + i), qemu.float(i.into()));
            if ours != theirs {
                different.push(format!("f{i}: {ours:#x}, QEMU {theirs:#x}"));
            }
        }
    }
    let mut ours = vec![0; SIZE];
    assert!(machine.read(RAM_BASE, &mut ours));
    let theirs = qemu.read(RAM_BASE, SIZE);
    for at in (0..SIZE).filter(|&at| ours[at] != theirs[at]).take(8) {
        let addr = RAM_BASE + at as u64;
        different.push(format!(
            "[{addr:#x}]: {:#x}, QEMU {:#x}",
            ours[at], theirs[at]
        ));
    }
    if different.is_empty() {
        return Ok(steps);
    }
    let recent = history.len().saturating_sub(12);
    Err(format!(
        "seed {seed}, step {steps}:\n  {}\n  {}",
        history[recent..].join("\n  "),
        different.join("\n  ")
    ))
}

fn compare(hart: Hart) {
    let number = |name| std::env::var(name).ok()?.parse().ok();
    let rounds = number("LEMU_ROUNDS").unwrap_or(100);
    let first = number("LEMU_SEED").unwrap_or(1);
    let mut qemu = hart.qemu();
    let mut steps = 0;
    let mut failures = vec![];
    for seed in first..first + rounds {
        match round(hart, &mut qemu, seed) {
            Ok(count) => steps += count,
            Err(failure) => failures.push(failure),
        }
    }
    println!("{steps} steps agree");
    // One program may end early for a known difference, but not most of them.
    assert!(
        rounds < 10 || steps >= 100 * rounds as usize,
        "{rounds} programs made only {steps} steps"
    );
    let shown = failures.iter().take(8).cloned().collect::<Vec<_>>();
    assert!(
        failures.is_empty(),
        "{} of {rounds} programs differ\n{}",
        failures.len(),
        shown.join("\n")
    );
}

#[test]
#[ignore = "needs qemu-system-riscv32"]
fn rv32() {
    compare(Hart {
        xlen: Xlen::Rv32,
        compressed: true,
        float: false,
        supervisor: false,
    });
}

#[test]
#[ignore = "needs qemu-system-riscv32"]
fn rv32_without_compressed_instructions() {
    compare(Hart {
        xlen: Xlen::Rv32,
        compressed: false,
        float: false,
        supervisor: false,
    });
}

#[test]
#[ignore = "needs qemu-system-riscv64"]
fn rv64() {
    compare(Hart {
        xlen: Xlen::Rv64,
        compressed: true,
        float: false,
        supervisor: false,
    });
}

#[test]
#[ignore = "needs qemu-system-riscv32"]
fn rv32_with_supervisor_mode() {
    compare(Hart {
        xlen: Xlen::Rv32,
        compressed: true,
        float: false,
        supervisor: true,
    });
}

#[test]
#[ignore = "needs qemu-system-riscv64"]
fn rv64_with_supervisor_mode() {
    compare(Hart {
        xlen: Xlen::Rv64,
        compressed: true,
        float: false,
        supervisor: true,
    });
}

#[test]
#[ignore = "needs qemu-system-riscv32"]
fn rv32_with_floating_point() {
    compare(Hart {
        xlen: Xlen::Rv32,
        compressed: true,
        float: true,
        supervisor: false,
    });
}

#[test]
#[ignore = "needs qemu-system-riscv32"]
fn rv32_with_floating_point_and_supervisor_mode() {
    compare(Hart {
        xlen: Xlen::Rv32,
        compressed: true,
        float: true,
        supervisor: true,
    });
}

#[test]
#[ignore = "needs qemu-system-riscv64"]
fn rv64_with_floating_point() {
    compare(Hart {
        xlen: Xlen::Rv64,
        compressed: true,
        float: true,
        supervisor: false,
    });
}

#[test]
#[ignore = "needs qemu-system-riscv64"]
fn rv64_with_floating_point_and_supervisor_mode() {
    compare(Hart {
        xlen: Xlen::Rv64,
        compressed: true,
        float: true,
        supervisor: true,
    });
}

/// Listens to everything.
#[derive(Default, PartialEq, Debug)]
struct Log(Vec<String>);

impl Observer<Machine> for Log {
    fn fetch(&mut self, pc: u64, raw: u32, _: u8) {
        self.0.push(format!("{pc:#x}: {raw:#x}"));
    }
    fn register(&mut self, index: u8, value: u64) {
        self.0.push(format!("x{index} = {value:#x}"));
    }
    fn access(&mut self, access: Access) {
        self.0.push(format!("{access:x?}"));
    }
    fn control(&mut self, index: u16, value: u64) {
        self.0.push(format!("{index:#x} = {value:#x}"));
    }
    fn trap(&mut self, trap: Trap, to: u64) {
        self.0.push(format!("{trap:x?} to {to:#x}"));
    }
}

/// What the interpreter remembers of earlier steps must not show: a copy begins
/// without it.
#[test]
fn every_step_is_the_same_for_a_fresh_copy() {
    for seed in 0..60 {
        let hart = Hart {
            xlen: if seed % 2 == 0 {
                Xlen::Rv32
            } else {
                Xlen::Rv64
            },
            compressed: true,
            float: seed % 4 > 1,
            supervisor: seed % 3 != 0,
        };
        let (image, _) = hart.program(&mut Random(seed));
        let mut machine = Machine::new(hart.config()).unwrap();
        assert!(machine.write(RAM_BASE, &image));
        let mut copies = machine.clone();
        let (mut log, mut copied) = (Log::default(), Log::default());
        // A snapshot now and then moves the memory that it has found.
        let mut stop = Stop::Limit;
        while stop == Stop::Limit && machine.position() < 1000 {
            let steps = (1 + machine.position() * 7 % 40).min(1000 - machine.position());
            stop = machine.run_with(steps, &mut log);
            machine.freeze();
        }
        let mut last = Stop::Limit;
        while last == Stop::Limit && copies.position() < 1000 {
            let mut copy = copies.clone();
            last = copies.run_with(1, &mut copied);
            assert_eq!(copy.run(1), last);
            assert!(copy == copies, "seed {seed}, step {}", copy.position());
            copies = copy;
        }
        assert_eq!(last, stop, "seed {seed}");
        assert!(machine == copies, "seed {seed}");
        assert_eq!(log, copied, "seed {seed}");
    }
}
