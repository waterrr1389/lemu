//! Programs whose harts change page tables and code for each other, and tell each
//! other as the manual demands: whoever goes on after a change executes
//! `sfence.vma` and `fence.i` first.
//!
//! Each hart has straight code in supervisor mode. It reaches a few pages through
//! windows, which are entries of the page table that all of them change.

use super::*;

/// Straight code, one page for each hart.
const LINES: u64 = 0x1000;
/// The pages that windows show. Each begins with a function.
const POOL: u64 = 0x9000;
const PAGES: u64 = 4;
/// Addresses of the windows.
const WINDOWS: u64 = 0x1_0000;
const HANDLER: u64 = 0x100;
const VALUES: u64 = 0x200;
const SIZE: usize = 0xd000;

const RA: u32 = 1;
/// Points to the start of RAM.
const BASE: u32 = 8;
const ADDRESS: u32 = 10;
const VALUE: u32 = 11;
const LOADED: u32 = 12;
/// The result of a function.
const RESULT: u32 = 13;

pub struct Program {
    image: Vec<u8>,
    /// Where each hart stops and waits for the others, again and again.
    meetings: Vec<Vec<u64>>,
}

fn addi(rd: u32, rs: u32, value: u32) -> u32 {
    value << 20 | rs << 15 | rd << 7 | 0x13
}

/// Points a register to an offset from the start of RAM that is a whole page.
fn point(rd: u32, offset: u64) -> [u32; 2] {
    let lui = offset as u32 | rd << 7 | 0x37;
    [lui, BASE << 20 | rd << 15 | rd << 7 | 0x33]
}

/// Loads a number below 2^31.
fn number(rd: u32, value: u32) -> [u32; 2] {
    let upper = value.wrapping_add(0x800) & !0xfff;
    [upper | rd << 7 | 0x37, addi(rd, rd, value & 0xfff)]
}

fn store(wide: bool, value: u32, address: u32, offset: u32) -> u32 {
    let size = if wide { 3 } else { 2 };
    (offset >> 5) << 25 | value << 20 | address << 15 | size << 12 | (offset & 31) << 7 | 0x23
}

/// What a function in the pool does before it returns.
fn function(random: &mut Random) -> u32 {
    addi(RESULT, 0, random.below(0x800) as u32)
}

impl Program {
    pub fn new(kind: Hart, random: &mut Random) -> Self {
        let wide = kind.bits() == 64;
        let mut image = vec![0; SIZE];
        let mut put = |at: u64, code: &[u32]| {
            let bytes: Vec<u8> = code.iter().flat_map(|raw| raw.to_le_bytes()).collect();
            image[at as usize..at as usize + bytes.len()].copy_from_slice(&bytes);
        };
        for hart in 0..u64::from(kind.harts) {
            let first = START_SIZE * hart;
            // auipc t0, 0, and the base is the start of that page.
            let mut start = vec![0x0000_0297, 0x00c2_d413, 0x00c4_1413];
            let level = 1 << 11 | (random.next() & 3) << 18;
            let sum = if wide { level | 0xa << 32 } else { level };
            let protected = RAM_BASE + POOL + 0x1000 * random.below(PAGES);
            let rights = random.pick(&[0, 0x18, 0x19, 0x1b, 0x1c, 0x1f]);
            let mode = if wide { 8 << 60 } else { 1 << 31 };
            let mode = if random.one_in(5) { 0 } else { mode };
            let marks = if random.one_in(3) { 0 } else { 1 };
            let csrs = [
                if wide {
                    (0x30a, marks << 61)
                } else {
                    (0x31a, marks << 29)
                },
                (0x302, 0),
                (0x304, 0),
                (0x305, RAM_BASE + first + HANDLER),
                (0x3b0, protected >> 2 | 0x1ff),
                (0x3b1, u64::MAX),
                (0x3a0, 0x1f00 | rights),
                (0x180, mode | (RAM_BASE + PAGING) >> 12),
                (0x341, RAM_BASE + LINES * (1 + hart)),
                (0x300, sum),
            ];
            for (i, (csr, value)) in (0..).zip(csrs) {
                let load = if wide { 0x3003 } else { 0x2003 };
                start.push((VALUES as u32 + 8 * i) << 20 | 5 << 15 | 6 << 7 | load);
                start.push(csr << 20 | 6 << 15 | 0x1073);
                let value = [value as u32, (value >> 32) as u32];
                put(first + VALUES + 8 * u64::from(i), &value);
            }
            start.extend([SFENCE, FENCE_I, 0x3020_0073]);
            assert!(start.len() as u64 * 4 <= HANDLER);
            put(first, &start);
            // Goes on after the instruction, or after the call if what was
            // called cannot be executed.
            let handler = [
                0x3430_2f73, // csrr t5, mtval
                0x3420_2f73, // csrr t5, mcause
                0x3410_2ff3, // csrr t6, mepc
                0x010f_df13, // srli t5, t6, 16
                0x001f_7f13, // andi t5, t5, 1: whether it is in a window
                0x000f_1663, // bnez t5, 12
                0x004f_8f93, // addi t6, t6, 4
                0x0080_006f, // j 8
                0x0000_8f93, // mv t6, ra
                0x341f_9073, // csrw mepc, t6
                0x3020_0073, // mret
            ];
            put(first + HANDLER, &handler);
        }
        for page in 0..PAGES {
            // And ret.
            let code = [function(random), 0x0000_8067];
            put(POOL + 0x1000 * page, &code);
        }
        let entry = |page: u64, rights: u64| ((RAM_BASE + page) >> 12 << 10 | rights) as u32;
        let size = if wide { 8 } else { 4 };
        let last = PAGING + 0x2000;
        if wide {
            put(PAGING + 2 * 8, &[entry(PAGING + 0x1000, 1)]);
            put(PAGING + 0x1000, &[entry(last, 1)]);
        } else {
            put(PAGING + 0x200 * 4, &[entry(last, 1)]);
        }
        for page in 0..16 {
            put(last + size * page, &[entry(0x1000 * page, 0xcf)]);
        }

        let mut lines: Vec<Vec<u32>> = vec![vec![]; kind.harts.into()];
        let mut meetings = vec![];
        let harts = lines.len() as u64;
        // The last round of everything still fits into the page.
        while lines.iter().all(|line| line.len() < 400) {
            let changer = &mut lines[random.below(harts) as usize];
            let page = POOL + 0x1000 * random.below(PAGES);
            if random.one_in(3) {
                changer.extend(point(ADDRESS, page));
                changer.extend(number(VALUE, function(random)));
                changer.push(store(false, VALUE, ADDRESS, 0));
            } else {
                let window = (WINDOWS >> 12) + random.below(PAGES);
                changer.extend(point(ADDRESS, last));
                changer.extend(number(VALUE, entry(page, kind.rights(random))));
                changer.push(store(wide, VALUE, ADDRESS, (size * window) as u32));
            }
            let mut meet = |lines: &[Vec<u32>]| {
                let at = |line: &Vec<u32>| 4 * line.len() as u64;
                meetings.push(lines.iter().map(at).collect());
            };
            meet(&lines);
            for line in &mut lines {
                line.extend([SFENCE, FENCE_I]);
            }
            meet(&lines);
            for _ in 0..1 + random.below(3 * harts) {
                let line = &mut lines[random.below(harts) as usize];
                line.extend(point(ADDRESS, WINDOWS + 0x1000 * random.below(PAGES)));
                let offset = 0x100 + 4 * random.below(8) as u32;
                line.push(match random.below(4) {
                    0 => store(false, LOADED, ADDRESS, offset),
                    1 => offset << 20 | ADDRESS << 15 | 2 << 12 | LOADED << 7 | 0x03,
                    // jalr ra, 0(address)
                    _ => ADDRESS << 15 | RA << 7 | 0x67,
                });
            }
            meet(&lines);
        }
        for (hart, line) in (0..).zip(&lines) {
            put(LINES * (1 + hart), line);
        }
        Self { image, meetings }
    }

    /// The machine before the program.
    pub fn machine(&self, kind: Hart, turns: Turns) -> Machine {
        let config = Config {
            turns,
            ..kind.config()
        };
        let mut machine = Machine::new(config).unwrap();
        assert!(machine.write(RAM_BASE, &self.image));
        for hart in 0..kind.harts {
            machine.set_pc_of(hart, RAM_BASE + START_SIZE * u64::from(hart));
            machine.set_register_of(hart, 10, 0);
        }
        machine
    }

    /// Calls `step` for each step until the end, when it is the turn of a hart that
    /// has to make one.
    pub fn follow(&self, machine: &mut Machine, mut step: impl FnMut(&mut Machine)) {
        for meeting in &self.meetings {
            let arrived = |machine: &Machine, hart: usize| {
                let end = RAM_BASE + LINES * (1 + hart as u64) + meeting[hart];
                machine.pc_of(hart as u8) == end
            };
            while let Some(late) = (0..meeting.len()).find(|&hart| !arrived(machine, hart)) {
                if arrived(machine, machine.hart().into()) {
                    let hart = late as u8;
                    assert!(machine.send(Input::Turn { hart, steps: 3 }));
                }
                step(machine);
            }
        }
    }
}

const SFENCE: u32 = 0x1200_0073;
const FENCE_I: u32 = 0x0000_100f;

/// Runs one program on both machines. Returns the number of steps.
fn round(kind: Hart, qemu: &mut Qemu, seed: u64) -> usize {
    let mut random = Random(seed);
    let program = Program::new(kind, &mut random);
    let turns = Turns {
        mean: random.pick(&[1, 5, 30]),
        seed: Some(seed),
    };
    let mut machine = program.machine(kind, turns);
    for hart in 0..kind.harts {
        qemu.restart(hart, RAM_BASE + START_SIZE * u64::from(hart));
    }
    qemu.write(RAM_BASE, &program.image);
    let mut steps = 0;
    program.follow(&mut machine, |machine| {
        let hart = machine.hart();
        let mut last = Last::default();
        assert_eq!(machine.run_with(1, &mut last), Stop::Limit);
        qemu.step(hart);
        let step = format!("seed {seed}, step {steps}, hart {hart}: {last:x?}");
        for hart in 0..kind.harts {
            let mut ours: [u64; 33] = std::array::from_fn(|i| machine.register_of(hart, i as u8));
            ours[32] = machine.pc_of(hart);
            assert_eq!(ours, qemu.registers(hart), "{step}: registers of {hart}");
        }
        if let Some(stored) = last.stored {
            assert_eq!(memory(machine, qemu, stored), [""; 0], "{step}");
        }
        steps += 1;
    });
    let all = RAM_BASE..RAM_BASE + SIZE as u64;
    assert_eq!(memory(&machine, qemu, all), [""; 0], "seed {seed}");
    steps
}

fn compare(kind: Hart) {
    let mut qemu = kind.qemu();
    let steps: usize = seeds().map(|seed| round(kind, &mut qemu, seed)).sum();
    println!("{steps} steps agree");
}

fn three(xlen: Xlen) -> Hart {
    Hart {
        harts: 3,
        xlen,
        compressed: true,
        float: false,
        supervisor: true,
    }
}

#[test]
#[ignore = "needs qemu-system-riscv32"]
fn harts_of_rv32_change_pages_and_code_for_each_other() {
    compare(three(Xlen::Rv32));
}

#[test]
#[ignore = "needs qemu-system-riscv64"]
fn harts_of_rv64_change_pages_and_code_for_each_other() {
    compare(three(Xlen::Rv64));
}

/// What one hart has made the machine remember must not show in another.
#[test]
fn every_step_is_the_same_for_a_fresh_copy() {
    for seed in 0..20 {
        let xlen = if seed % 2 == 0 {
            Xlen::Rv32
        } else {
            Xlen::Rv64
        };
        let kind = three(xlen);
        let program = Program::new(kind, &mut Random(seed));
        let turns = Turns {
            mean: 5,
            seed: Some(seed),
        };
        program.follow(&mut program.machine(kind, turns), |machine| {
            let mut copy = machine.clone();
            assert_eq!(machine.run(1), copy.run(1), "seed {seed}");
            let step = machine.position();
            assert!(*machine == copy, "seed {seed}, step {step}");
        });
    }
}
