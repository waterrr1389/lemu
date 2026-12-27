//! Executes random programs on this machine and on QEMU, and compares the two
//! after every step.
//!
//! `RVBRANCH_ROUNDS` sets how many programs run, `RVBRANCH_SEED` which.

#![cfg(unix)]

mod qemu;

use qemu::Qemu;
use rvbranch::{
    Access, Computer, Config, Machine, Observer, Stop, Trap,
    riscv::{
        RAM_BASE, Xlen, csr_name, disassemble,
        inst::{Op, System, TABLE},
    },
};

const MEGABYTES: usize = 16;
const STEPS: usize = 400;

// Where the parts of a program are, from the start of RAM.
const CODE: u64 = 0x1000;
const CODE_SIZE: u64 = 0x2000;
const TABLES: u64 = 0x3000;
const DATA: u64 = 0x4000;
const DATA_SIZE: u64 = 0x2000;
const SIZE: usize = 0x6000;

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
}

/// CSRs that a program starts with random values in, and those that it changes.
const CSRS: &[u16] = &[
    0x300, 0x304, 0x305, 0x306, 0x340, 0x341, 0x342, 0x343, 0x344, 0x301,
];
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
            ram: vec![(RAM_BASE, (MEGABYTES as u64) << 20)],
            ..Config::default()
        }
    }

    fn qemu(self) -> Qemu {
        let bits = self.bits();
        let compressed = if self.compressed { "on" } else { "off" };
        let cpu = format!(
            "rv{bits}i,m=on,a=on,c={compressed},zicsr=on,zifencei=on,zicntr=on,u=on,s=off,\
             mmu=off,pmp=off"
        );
        Qemu::start(bits, &cpu, MEGABYTES)
    }

    fn csrs(self) -> &'static [u16] {
        CSRS
    }

    /// The bits of a CSR that both harts have. Without supervisor mode, QEMU
    /// still keeps many that belong to it.
    fn comparable(self, csr: u16) -> u64 {
        match csr {
            0x300 => 3 << 32 | 1 << 21 | 1 << 17 | 3 << 11 | 1 << 7 | 1 << 3,
            0x304 | 0x344 => 0x888,
            _ => u64::MAX,
        }
    }

    /// A value that leads somewhere more often than a random one.
    fn csr_value(self, csr: u16, random: &mut Random) -> u64 {
        match csr {
            0x305 => random.code() | u64::from(random.one_in(4)),
            0x341 => random.code() | random.below(4),
            // User mode is as wide as the hart. QEMU could make it narrower.
            0x300 => random.value() & self.comparable(csr) & !(3 << 32) | 2 << 32,
            _ => random.value() & self.comparable(csr),
        }
    }

    fn instruction(self, random: &mut Random) -> u32 {
        loop {
            let raw = self.any_instruction(random);
            let inst = rvbranch::riscv::inst::Inst::decode(raw, self.xlen);
            // Time passes differently, and a sleeping QEMU does not answer.
            let differs = inst.is_some_and(|inst| match inst.op {
                Op::System(System::Wfi) => true,
                // QEMU has it even without supervisor mode.
                Op::System(System::SfenceVma) => true,
                Op::Csr(_) | Op::CsrImm(_) => {
                    let csr = inst.imm as u16;
                    matches!(csr, 0x7a0..=0x7af | 0xb00..=0xb9f | 0xc00..=0xc9f | 0x320..=0x33f)
                        || self.comparable(csr) != u64::MAX
                        || matches!(csr, 0x305 | 0x307) && !random.one_in(8)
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
            if row.only.is_none_or(|only| only == self.xlen) || random.one_in(16) {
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
        let writes = !matches!(row.op, Op::Store { .. } | Op::Branch(_));
        if writes && usually && POINTERS.contains(&(rd as u8)) {
            put(7, 5, rd ^ 16);
        }
        let pointer = random.pick(&POINTERS).into();
        match row.op {
            Op::Load { .. } | Op::Store { .. } if usually => {
                put(15, 5, pointer);
                // Small offsets of either sign.
                let high = random.pick(&[0, 1, 0x7e, 0x7f]);
                put(25, 7, high);
            }
            Op::Amo(..) | Op::LoadReserved { .. } | Op::StoreConditional { .. } if usually => {
                put(15, 5, pointer);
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
                    _ => random.pick(self.csrs()),
                };
                put(20, 12, csr.into());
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
        for &csr in self.csrs() {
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
            put(DATA + at, &random.value().to_le_bytes());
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
}

impl Observer<Machine> for Last {
    fn fetch(&mut self, pc: u64, raw: u32, _: u8) {
        (self.pc, self.raw) = (pc, raw);
    }
    fn access(&mut self, access: Access) {
        self.outside |=
            access.addr.wrapping_sub(RAM_BASE) >= SIZE as u64 && access.addr >= RAM_BASE;
    }
    fn control(&mut self, index: u16, value: u64) {
        self.control = Some((index, value));
    }
    fn trap(&mut self, trap: Trap, _: u64) {
        self.trap = Some(trap);
    }
}

impl Last {
    /// Whether QEMU went another way than we do for a reason we know. The
    /// program is over then, since the two cannot be compared any more.
    fn differs(&self) -> bool {
        // Other devices are elsewhere, and QEMU has more of them.
        let end = RAM_BASE + ((MEGABYTES as u64) << 20);
        let foreign = self.trap.is_some_and(|trap| {
            let absent = matches!(trap.cause, 1 | 5 | 7) && !trap.interrupt;
            absent && !(end..1 << 32).contains(&trap.value)
        });
        // A reserved vector mode loses its upper bit here. QEMU ignores the
        // whole write. The ISA manual allows both.
        let vector = matches!(self.control, Some((0x305 | 0x105, value)) if value & 2 != 0);
        // QEMU remembers there what earlier programs stored.
        let outside = self.outside;
        // QEMU calls a misaligned store-conditional without a reservation a
        // load, against the manual.
        let conditional = self.raw & 0xf800_007f == 0x1800_002f;
        foreign || vector || outside || conditional && self.trap.is_some_and(|trap| trap.cause == 6)
    }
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
        let stop = machine.run_with(1, &mut last);
        let text = match last.raw {
            0 => String::new(),
            raw => disassemble(raw, last.pc, hart.xlen, |_| None).to_string(),
        };
        // A handler that cannot run ends the program: QEMU traps on forever.
        if stop != Stop::Limit {
            break;
        }
        // QEMU stores and yet reports a failure if the sizes differ.
        let size = last.raw >> 12 & 7;
        let mixed = match last.raw & 0xf800_007f {
            0x1000_002f => {
                reserved = Some(size);
                false
            }
            0x1800_002f => reserved.take().is_some_and(|reserved| reserved != size),
            _ => false,
        };
        if last.differs() || mixed {
            break;
        }
        steps += 1;
        history.push(format!(
            "{:#x}: {:08x} {text:32} {:?}",
            last.pc, last.raw, last.trap
        ));
        qemu.step();
        let theirs = qemu.registers();
        for (i, &theirs) in theirs[..32].iter().enumerate() {
            let ours = machine.register(i as u8);
            if ours != theirs {
                different.push(format!("x{i}: {ours:#x}, QEMU {theirs:#x}"));
            }
        }
        if machine.pc() != theirs[32] {
            let ours = machine.pc();
            different.push(format!("pc: {ours:#x}, QEMU {:#x}", theirs[32]));
        }
        let interesting = last.trap.is_some() || last.raw & 0x7f == 0x73;
        if steps >= setup && (interesting || steps == STEPS || !different.is_empty()) {
            for &csr in hart.csrs() {
                let mask = hart.comparable(csr);
                let (ours, theirs) = (machine.csr(csr).unwrap(), qemu.csr(csr));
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
    let rounds = number("RVBRANCH_ROUNDS").unwrap_or(100);
    let first = number("RVBRANCH_SEED").unwrap_or(1);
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
    });
}

#[test]
#[ignore = "needs qemu-system-riscv32"]
fn rv32_without_compressed_instructions() {
    compare(Hart {
        xlen: Xlen::Rv32,
        compressed: false,
    });
}

#[test]
#[ignore = "needs qemu-system-riscv64"]
fn rv64() {
    compare(Hart {
        xlen: Xlen::Rv64,
        compressed: true,
    });
}
