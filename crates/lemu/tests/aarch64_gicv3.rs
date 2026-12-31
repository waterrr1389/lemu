//! The GICv3 of the AArch64 machine, and its CPU interface in system registers.
//! Expected values come from its architecture specification (IHI 0069G) and from the
//! Arm Architecture Registers (DDI 0601). The unit tests of the controller have the
//! rules by which it chooses, and QEMU judges the registers and what programs do.

use lemu::{
    Computer, Derivation, Idle, Inspect, Location, Step, Stop, Trap, Wait,
    aarch64::{Config, Device, Exception, Gic3, Input, Machine, RAM_BASE},
};

const CODE: u64 = RAM_BASE + 0x1000;
const VECTORS: u64 = RAM_BASE + 0x2000;

// Registers in memory, the first ones for all cores and the others for each of them.
const DISTRIBUTOR: u64 = 0x800_0000;
const REDISTRIBUTORS: u64 = 0x80a_0000;
const REDISTRIBUTOR_SIZE: u64 = 0x2_0000;
const WAKER: u64 = REDISTRIBUTORS + 0x14;
/// For the SGIs and PPIs.
const PRIVATE: u64 = REDISTRIBUTORS + 0x1_0000;
const IGROUPR: u64 = 0x80;
const ISENABLER: u64 = 0x100;
const ISPENDR: u64 = 0x200;
const IPRIORITYR: u64 = 0x400;
const UART: u64 = 0x900_0000;

/// An SPI that no device is connected to, and that of the serial line.
const SPI: u32 = 40;
const UART_SPI: u32 = 33;
const PHYSICAL: u32 = 30;
const VIRTUAL: u32 = 27;

const NOP: u32 = 0xd503_201f;
const WFI: u32 = 0xd503_207f;
const HVC: u32 = 0xd400_0002;

const fn number(op1: u16, crn: u16, crm: u16, op2: u16) -> u16 {
    3 << 14 | op1 << 11 | crn << 7 | crm << 3 | op2
}
/// Writes `x0` to a system register.
const fn msr(number: u16) -> u32 {
    0xd500_0000 | (number as u32) << 5
}
/// Reads one into `x0`.
const fn mrs(number: u16) -> u32 {
    0xd520_0000 | (number as u32) << 5
}

const PMR: u16 = number(0, 4, 6, 0);
const IAR0: u16 = number(0, 12, 8, 0);
const EOIR0: u16 = number(0, 12, 8, 1);
const HPPIR0: u16 = number(0, 12, 8, 2);
const BPR0: u16 = number(0, 12, 8, 3);
const AP0R0: u16 = number(0, 12, 8, 4);
const AP1R0: u16 = number(0, 12, 9, 0);
const DIR: u16 = number(0, 12, 11, 1);
const RPR: u16 = number(0, 12, 11, 3);
const SGI1R: u16 = number(0, 12, 11, 5);
const ASGI1R: u16 = number(0, 12, 11, 6);
const SGI0R: u16 = number(0, 12, 11, 7);
const IAR1: u16 = number(0, 12, 12, 0);
const EOIR1: u16 = number(0, 12, 12, 1);
const HPPIR1: u16 = number(0, 12, 12, 2);
const BPR1: u16 = number(0, 12, 12, 3);
const CTLR: u16 = number(0, 12, 12, 4);
const SRE: u16 = number(0, 12, 12, 5);
const IGRPEN0: u16 = number(0, 12, 12, 6);
const IGRPEN1: u16 = number(0, 12, 12, 7);

/// Each register, and whether it can be read and written (12.2).
const REGISTERS: [(u16, bool, bool); 20] = [
    (PMR, true, true),
    (IAR0, true, false),
    (EOIR0, false, true),
    (HPPIR0, true, false),
    (BPR0, true, true),
    (AP0R0, true, true),
    (AP1R0, true, true),
    (DIR, false, true),
    (RPR, true, false),
    (SGI1R, false, true),
    (ASGI1R, false, true),
    (SGI0R, false, true),
    (IAR1, true, false),
    (EOIR1, false, true),
    (HPPIR1, true, false),
    (BPR1, true, true),
    (CTLR, true, true),
    (SRE, true, true),
    (IGRPEN0, true, true),
    (IGRPEN1, true, true),
];
/// Those that keep something, with what they have after a reset.
const KEPT: [(u16, u64); 8] = [
    (PMR, 0),
    (BPR0, 2),
    (AP0R0, 0),
    (AP1R0, 0),
    (BPR1, 3),
    (CTLR, 0x8c00),
    (IGRPEN0, 0),
    (IGRPEN1, 0),
];

const DAIF: u16 = number(3, 4, 2, 1);
const VBAR: u16 = number(0, 12, 0, 0);
const ESR: u16 = number(0, 5, 2, 0);
const FAR: u16 = number(0, 6, 0, 0);
const CURRENT_EL: u16 = number(0, 4, 2, 2);
const PFR0: u16 = number(0, 0, 4, 0);
const MASKS: u64 = 0xf << 6;

fn small(config: Config) -> Config {
    Config {
        ram: vec![(RAM_BASE, 0x1_0000)],
        device_tree: false,
        ..config
    }
}

/// A machine that is about to execute these instructions at EL1, as after a reset.
fn start(config: Config, program: &[u32]) -> Machine {
    let mut machine = Machine::new(small(config)).unwrap();
    let image: Vec<u8> = program.iter().flat_map(|raw| raw.to_le_bytes()).collect();
    assert!(machine.write(CODE, &image));
    assert!(machine.set_control(VBAR, VECTORS));
    machine.set_pc(CODE);
    machine
}

fn get(machine: &Machine, number: u16) -> u64 {
    machine.control(number).unwrap()
}

/// Executes an instruction of core 0 that uses `x0` and the address in `x1`, and leaves
/// no trace of that but in `x0`.
fn execute(machine: &mut Machine, raw: u32, x0: u64, addr: u64) -> Step {
    const PLACE: u64 = RAM_BASE + 0x800;
    let (pc, masks, x1) = (machine.pc(), get(machine, DAIF), machine.register(1));
    assert!(machine.write(PLACE, &raw.to_le_bytes()));
    assert!(machine.set_control(DAIF, MASKS));
    machine.set_register(0, x0);
    machine.set_register(1, addr);
    machine.set_pc(PLACE);
    let step = Step::take(machine).unwrap();
    machine.set_register(1, x1);
    machine.set_pc(pc);
    assert!(machine.set_control(DAIF, masks));
    step
}

/// Loads and stores of `x0`, by the binary logarithm of their size.
fn load(log: u32) -> u32 {
    0x3940_0020 | log << 30
}
fn store(log: u32) -> u32 {
    0x3900_0020 | log << 30
}

fn poke(machine: &mut Machine, addr: u64, value: u32) {
    let step = execute(machine, store(2), value.into(), addr);
    assert!(step.trap.is_none(), "{addr:#x}");
}

/// The frame with the registers of an interrupt for core 0, and its bit in a word.
fn place(id: u32) -> (u64, u32) {
    let frame = if id < 32 { PRIVATE } else { DISTRIBUTOR };
    (frame + u64::from(id / 32 * 4), 1 << (id % 32))
}

fn pend(machine: &mut Machine, id: u32) {
    let (addr, bit) = place(id);
    poke(machine, addr + ISPENDR, bit);
}

/// The board with both groups on, and everything let through. Four interrupts are
/// enabled in group 1 with a priority in the middle.
fn machine(program: &[u32]) -> Machine {
    let mut machine = start(Config::virt_gicv3(), program);
    poke(&mut machine, DISTRIBUTOR, 3);
    poke(&mut machine, WAKER, 0);
    for (number, value) in [(PMR, 0xf8), (IGRPEN0, 1), (IGRPEN1, 1)] {
        assert!(machine.set_control(number, value));
    }
    poke(&mut machine, PRIVATE + IGROUPR, !0);
    poke(&mut machine, DISTRIBUTOR + IGROUPR + 4, !0);
    for id in [PHYSICAL, VIRTUAL, SPI, UART_SPI] {
        let (addr, bit) = place(id);
        poke(&mut machine, addr + ISENABLER, bit);
        let frame = if id < 32 { PRIVATE } else { DISTRIBUTOR };
        let step = execute(
            &mut machine,
            store(0),
            0x80,
            frame + IPRIORITYR + u64::from(id),
        );
        assert!(step.trap.is_none());
    }
    assert!(machine.set_control(DAIF, 0));
    machine
}

/// Whether an instruction with this encoding is UNDEFINED at an exception level.
fn is_undefined(machine: &Machine, raw: u32, el: u64) -> bool {
    const UNKNOWN_REASON: u64 = 1 << 25;
    let mut machine = machine.clone();
    assert!(machine.write(CODE, &raw.to_le_bytes()));
    assert!(machine.set_control(CURRENT_EL, el << 2));
    machine.step().unwrap();
    let vector = VECTORS + if el == 0 { 0x400 } else { 0x200 };
    match machine.pc() == vector {
        true => {
            assert_eq!(get(&machine, ESR), UNKNOWN_REASON);
            true
        }
        false => {
            assert_eq!(machine.pc(), CODE + 4);
            false
        }
    }
}

/// DDI 0601: ID_AA64PFR0_EL1.GIC tells whether there are the registers, which are
/// UNDEFINED otherwise. 12.2 has which of them can be read and written, and that EL0
/// can do neither.
#[test]
fn only_a_gicv3_has_the_registers_of_its_interface() {
    let programs: [(Config, u64); 3] = [
        (Config::default(), 0x1100_0000_00ff_0011),
        (Config::virt(), 0x1100_0000_00ff_0011),
        (Config::virt_gicv3(), 0x1100_0000_01ff_0011),
    ];
    for (config, features) in programs {
        let mut machine = start(config, &[mrs(PFR0)]);
        let has_them = features >> 24 & 1 == 1;
        for (number, reads, writes) in REGISTERS {
            for (raw, allowed) in [(mrs(number), reads), (msr(number), writes)] {
                let what = format!("{number:#x} {raw:#x}");
                assert_eq!(
                    is_undefined(&machine, raw, 1),
                    !(has_them && allowed),
                    "{what}"
                );
                assert!(is_undefined(&machine, raw, 0), "{what}");
            }
            assert_eq!(machine.control(number).is_some(), has_them);
            assert_eq!(machine.clone().set_control(number, 0), has_them);
        }
        // With five bits of priority there is one register for each group (12.2.1).
        for number in [number(0, 12, 8, 5), number(0, 12, 9, 1)] {
            for raw in [mrs(number), msr(number)] {
                assert!(is_undefined(&machine, raw, 1), "{raw:#x}");
            }
            assert_eq!(machine.control(number), None);
        }
        let listed = machine.controls().into_iter();
        let listed: Vec<_> = listed.filter(|c| c.1.starts_with("icc_")).collect();
        let expected = [
            "icc_pmr_el1",
            "icc_bpr0_el1",
            "icc_ap0r0_el1",
            "icc_ap1r0_el1",
            "icc_bpr1_el1",
            "icc_ctlr_el1",
            "icc_igrpen0_el1",
            "icc_igrpen1_el1",
        ];
        let expected = KEPT.map(|kept| kept.0).into_iter().zip(expected);
        let expected = expected.map(|(number, name)| (number, name.to_string()));
        assert_eq!(
            listed,
            expected.filter(|_| has_them).collect::<Vec<_>>(),
            "{features:#x}"
        );
        assert_eq!(get(&machine, PFR0), features);
        machine.step().unwrap();
        assert_eq!(machine.register(0), features);
    }
}

/// 12.1.3, and an external abort where no frame is: EC 0x25 and DFSC 0x10.
#[test]
fn an_access_reaches_a_frame_or_ends_in_an_abort() {
    const LOAD: u64 = 0x9600_0010;
    const STORE: u64 = 0x9600_0050;
    let config = Config {
        harts: 2,
        ..Config::virt_gicv3()
    };
    let mut machine = start(config, &[]);
    let typer = REDISTRIBUTORS + REDISTRIBUTOR_SIZE + 8;
    for (addr, by_size) in [
        (DISTRIBUTOR, [0, 0, 0x50, 0]),
        (typer, [0, 0, 0x100_0110, 0x1_0100_0110]),
        // No register is here.
        (DISTRIBUTOR + 0xc000, [0; 4]),
    ] {
        for (log, expected) in (0..).zip(by_size) {
            let step = execute(&mut machine, load(log), 7, addr);
            assert!(step.trap.is_none());
            assert_eq!(machine.register(0), expected, "{addr:#x}, {log}");
            assert!(execute(&mut machine, store(log), 0, addr).trap.is_none());
        }
    }
    let beyond = REDISTRIBUTORS + 2 * REDISTRIBUTOR_SIZE;
    for addr in [DISTRIBUTOR + 0x1_0000, REDISTRIBUTORS - 8, beyond] {
        for log in 0..4 {
            for (raw, esr) in [(load(log), LOAD), (store(log), STORE)] {
                let step = execute(&mut machine, raw, 7, addr);
                assert!(step.trap.is_some() && step.accesses.is_empty());
                assert_eq!(get(&machine, ESR), esr, "{addr:#x}, {raw:#x}");
                assert_eq!((get(&machine, FAR), machine.register(0)), (addr, 7));
            }
        }
    }
}

/// 4.6.2: with one Security state, group 0 is an FIQ and group 1 an IRQ. Each source
/// comes through the controller, and ends a sleep.
#[test]
fn interrupts_of_timers_and_devices_come_and_end_sleep() {
    const TIMERS: [(u32, u16, u16); 2] = [
        (PHYSICAL, number(3, 14, 2, 1), number(3, 14, 2, 2)),
        (VIRTUAL, number(3, 14, 3, 1), number(3, 14, 3, 2)),
    ];
    let asleep = Stop::Waiting(Wait::Interrupt);
    let taken = |machine: &mut Machine, id: u32, fast: bool| {
        let step = Step::take(machine).unwrap();
        let trap = Trap {
            interrupt: true,
            cause: id.into(),
            value: fast.into(),
        };
        assert_eq!(step.trap, Some(trap));
        let vector = if fast { 0x300 } else { 0x280 };
        assert_eq!(machine.pc(), VECTORS + vector);
        let [other, own] = if fast { [IAR1, IAR0] } else { [IAR0, IAR1] };
        for (number, expected) in [(other, 1023), (own, id.into()), (own, 1023)] {
            execute(machine, mrs(number), 0, 0);
            assert_eq!(machine.register(0), expected);
        }
    };
    for fast in [false, true] {
        let start = |id: u32| {
            let mut machine = machine(&[WFI, NOP]);
            if fast {
                let (addr, bit) = place(id);
                poke(&mut machine, addr + IGROUPR, !bit);
            }
            machine
        };
        for (id, control, compare) in TIMERS {
            let mut machine = start(id);
            assert!(machine.set_control(compare, 5000));
            assert!(machine.set_control(control, 1));
            machine.step().unwrap();
            assert_eq!((machine.pc(), machine.time()), (CODE + 4, 5000));
            taken(&mut machine, id, fast);
        }
        let mut machine = start(UART_SPI);
        // LCR_H, CR, and IMSC for what was received.
        for (offset, value) in [(0x2c, 3 << 5), (0x30, 0x301), (0x38, 1 << 4 | 1 << 6)] {
            poke(&mut machine, UART + offset, value);
        }
        assert_eq!(machine.run(10), asleep);
        assert_eq!(machine.idle_of(0), Some(Idle::Interrupt));
        assert!(machine.send(Input::Serial(b'a')));
        taken(&mut machine, UART_SPI, fast);
        // One that the program sends to itself, and one from outside.
        let mut machine = start(SPI);
        assert_eq!(machine.run(10), asleep);
        assert!(machine.send(Input::Interrupt {
            spi: SPI as u8 - 32
        }));
        taken(&mut machine, SPI, fast);
    }
}

/// An interrupt comes in the step after the write to a system register that lets it.
#[test]
fn the_interface_can_let_an_interrupt_through() {
    const SENT: u64 = 7;
    let sgi = SENT << 24 | 1;
    type Prepare = fn(&mut Machine);
    let rows: [(u16, u64, Prepare); 6] = [
        (PMR, 0x88, |m| assert!(m.set_control(PMR, 0x80))),
        (IGRPEN1, 1, |m| assert!(m.set_control(IGRPEN1, 0))),
        (EOIR1, SPI.into(), |m| {
            execute(m, mrs(IAR1), 0, 0);
            pend(m, SPI);
        }),
        (DIR, SPI.into(), |m| {
            assert!(m.set_control(CTLR, 2));
            execute(m, mrs(IAR1), 0, 0);
            execute(m, msr(EOIR1), SPI.into(), 0);
            pend(m, SPI);
        }),
        // Nothing has this priority any more.
        (AP1R0, 0, |m| assert!(m.set_control(AP1R0, 1 << 4))),
        (SGI1R, sgi, |m| {
            execute(m, mrs(IAR1), 0, 0);
            execute(m, msr(EOIR1), SPI.into(), 0);
            poke(m, PRIVATE + ISENABLER, 1 << SENT);
        }),
    ];
    for (number, value, prepare) in rows {
        let start = |raw| {
            let mut machine = machine(&[NOP, raw, NOP, NOP]);
            pend(&mut machine, SPI);
            prepare(&mut machine);
            machine.set_register(0, value);
            machine
        };
        let mut without = start(NOP);
        assert_eq!(without.run(4), Stop::Limit);
        assert_eq!(without.pc(), CODE + 16, "{number:#x}");
        // All in one run, which does not look at each step.
        let mut with = start(msr(number));
        assert_eq!(with.run(3), Stop::Limit);
        assert_eq!(with.pc(), VECTORS + 0x280, "{number:#x}");
    }
}

/// DEN 0022, CPU_ON: the core is as after a reset. The CPU interface is a part of it,
/// and the redistributor is not (chapter 11).
#[test]
fn a_core_that_is_started_again_has_a_new_interface() {
    const CPU_OFF: u64 = 0x8400_0002;
    const CPU_ON: u64 = 0xc400_0003;
    let config = Config {
        harts: 2,
        ..Config::virt_gicv3()
    };
    let mut machine = start(config, &[0x1400_0000]); // b .
    let call = |machine: &mut Machine, hart: u8, arguments: [u64; 4]| {
        for (index, value) in (0..).zip(arguments) {
            machine.set_register_of(hart, index, value);
        }
        let place = RAM_BASE + 0x900;
        assert!(machine.write(place, &HVC.to_le_bytes()));
        machine.set_pc_of(hart, place);
        while machine.pc_of(hart) == place && machine.idle_of(hart).is_none() {
            machine.step().unwrap();
        }
    };
    call(&mut machine, 0, [CPU_ON, 1, CODE, 0]);
    machine.set_pc_of(0, CODE);
    let own = PRIVATE + REDISTRIBUTOR_SIZE;
    for (addr, value) in [
        (WAKER + REDISTRIBUTOR_SIZE, 0),
        (own + ISENABLER, 0xff),
        (own + IGROUPR, 0xf0),
        (own + ISPENDR, 0x3),
        (own + IPRIORITYR, 0x4048_5058),
    ] {
        assert_eq!(machine.hart(), 0);
        poke(&mut machine, addr, value);
        while machine.hart() != 0 {
            machine.step().unwrap();
        }
    }
    for (number, reset) in KEPT {
        for hart in [0, 1] {
            assert!(machine.set_control_of(hart, number, !0));
            assert_ne!(machine.control_of(hart, number), Some(reset));
        }
    }
    let interface =
        |machine: &Machine, hart| KEPT.map(|(number, _)| machine.control_of(hart, number).unwrap());
    let before = interface(&machine, 0);
    call(&mut machine, 1, [CPU_OFF, 0, 0, 0]);
    assert_eq!(machine.idle_of(1), Some(Idle::Off));
    machine.set_pc_of(0, CODE);
    call(&mut machine, 0, [CPU_ON, 1, CODE, 0]);
    assert_eq!(machine.idle_of(1), None);
    assert_eq!(interface(&machine, 1), KEPT.map(|kept| kept.1));
    assert_eq!(interface(&machine, 0), before);
    while machine.hart() != 0 {
        machine.step().unwrap();
    }
    for (addr, expected) in [
        (WAKER + REDISTRIBUTOR_SIZE, 0),
        (own + ISENABLER, 0xff),
        (own + IGROUPR, 0xf0),
        (own + ISPENDR, 0x3),
        (own + IPRIORITYR, 0x4048_5058),
    ] {
        execute(&mut machine, load(2), 0, addr);
        assert_eq!(machine.register(0), expected, "{addr:#x}");
        while machine.hart() != 0 {
            machine.step().unwrap();
        }
    }
}

#[test]
fn a_machine_has_one_controller_at_most() {
    let another = |addr| (addr, 0x1a_0000, Device::Gic3(Gic3::new(vec![])));
    for mut config in [Config::virt(), Config::virt_gicv3()] {
        assert!(Machine::new(config.clone()).is_ok());
        config.devices.push(another(0x2000_0000));
        assert!(Machine::new(config).is_err());
    }
    let alone = Config {
        devices: vec![another(0x800_0000)],
        ..Config::default()
    };
    assert!(Machine::new(alone).is_ok());
}

struct Random(u64);

impl Random {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ z >> 31) % below
    }
}

/// A machine with interrupts of both groups pending, and with a random access of a
/// register in each instruction that comes next. The registers have what is written.
fn random_accesses(random: &mut Random, count: usize) -> Machine {
    const IDS: [u32; 6] = [2, 5, PHYSICAL, SPI, 50, 60];
    let mut program = vec![];
    while program.len() < count {
        // The registers that begin and end an interrupt come more often.
        let often = [IAR0, IAR1, EOIR0, EOIR1, DIR];
        let number = match random.next(2) {
            0 => often[random.next(5) as usize],
            _ => REGISTERS[random.next(20) as usize].0,
        };
        let row = REGISTERS.into_iter().find(|row| row.0 == number);
        let (_, reads, writes) = row.unwrap();
        // `x0` to `x8` have numbers for the registers in turn, and the results go to
        // the others.
        let (raw, register) = match reads && (!writes || random.next(3) == 0) {
            true => (mrs(number), 20 + random.next(10) as u32),
            false => {
                let source = match number {
                    PMR => 0,
                    EOIR0 | EOIR1 | DIR => 1 + random.next(6) as u32,
                    SGI1R | ASGI1R | SGI0R => 7 + random.next(2) as u32,
                    CTLR | IGRPEN0 | IGRPEN1 => 9 + random.next(2) as u32,
                    _ => 11 + random.next(2) as u32,
                };
                (msr(number), source)
            }
        };
        program.push(raw | register);
    }
    let mut machine = machine(&program);
    assert!(machine.set_control(DAIF, MASKS));
    for id in IDS {
        let (addr, bit) = place(id);
        poke(&mut machine, addr + ISENABLER, bit);
        let frame = if id < 32 { PRIVATE } else { DISTRIBUTOR };
        let priority = random.next(0x18) << 3;
        execute(
            &mut machine,
            store(0),
            priority,
            frame + IPRIORITYR + u64::from(id),
        );
        pend(&mut machine, id);
    }
    for addr in [PRIVATE + IGROUPR, DISTRIBUTOR + IGROUPR + 4] {
        poke(&mut machine, addr, random.next(1 << 32) as u32);
    }
    // The timer goes on asking.
    assert!(machine.set_control(number(3, 14, 2, 1), 1));
    machine.set_register(0, 0x80 | random.next(0x80));
    for (index, id) in (1..).zip(IDS) {
        machine.set_register(index, id.into());
    }
    machine.set_register(7, 2 << 24 | 1);
    machine.set_register(8, 5 << 24 | 1 << 40);
    machine.set_register(9, random.next(4));
    machine.set_register(10, 1);
    machine.set_register(11, random.next(8));
    machine.set_register(12, 1 << random.next(32));
    machine
}

/// A trace knows the past by what steps report, and a debugger looks without a trace of
/// it.
#[test]
fn a_step_reports_what_it_changes_and_looking_changes_nothing() {
    let all = |machine: &Machine| {
        let registers: Vec<_> = (0..32).map(|index| machine.register(index)).collect();
        (registers, KEPT.map(|kept| get(machine, kept.0)))
    };
    let mut acknowledged = 0;
    let mut dropped = 0;
    for seed in 0..200 {
        let mut machine = random_accesses(&mut Random(seed), 40);
        while machine.pc() < CODE + 160 {
            let before = machine.clone();
            let shown = REGISTERS.map(|(number, ..)| get(&machine, number));
            assert!(machine == before, "looking changed it");

            let step = Step::take(&mut machine).unwrap();
            assert!(step.trap.is_none());
            let mut again = before.clone();
            assert_eq!(Step::take(&mut again).unwrap(), step);
            assert!(again == machine, "seed {seed}");

            let mut told = before.clone();
            for &(index, value) in &step.registers {
                told.set_register(index, value);
            }
            for &(number, value) in &step.controls {
                assert!(told.set_control(number, value));
            }
            assert_eq!(all(&told), all(&machine), "seed {seed}, {step:?}");

            // What was shown is what a program reads.
            let (raw, _) = step.inst.unwrap();
            let accessed = (raw >> 5) as u16;
            let is_read = raw >> 21 & 1 == 1;
            let row = REGISTERS.iter().position(|row| row.0 == accessed);
            if is_read {
                assert_eq!(step.registers[0].1, shown[row.unwrap()]);
            }
            let changed = |number| step.controls.iter().any(|control| control.0 == number);
            let running = changed(AP0R0) || changed(AP1R0);
            acknowledged += u32::from(is_read && running);
            dropped += u32::from([EOIR0, EOIR1].contains(&accessed) && running);
        }
    }
    assert!(
        acknowledged > 200 && dropped > 100,
        "{acknowledged} {dropped}"
    );
}

/// Where values come from: those of the controller are not in a register before.
#[test]
fn values_of_the_controller_come_from_a_device() {
    let explain = |machine: &mut Machine, number: u16, writes: bool| {
        let raw = if writes { msr(number) } else { mrs(number) };
        let step = execute(machine, raw, SPI.into(), 0);
        machine.explain(&step, &|_| None)
    };
    let control = |index| Location::Control { hart: 0, index };
    let x0 = Location::Register { hart: 0, index: 0 };
    let mut machine = machine(&[]);
    pend(&mut machine, SPI);
    let device = Derivation::Device;
    for number in [HPPIR1, RPR, HPPIR0, IAR0] {
        let found = explain(&mut machine, number, false);
        assert_eq!(found.results, [(x0, device.clone())]);
        assert!(found.reads.is_empty());
    }
    let mut results = explain(&mut machine, IAR1, false).results;
    results.sort_by_key(|result| result.0 == x0);
    let expected = [(control(AP1R0), device.clone()), (x0, device.clone())];
    assert_eq!(results, expected);
    let results = explain(&mut machine, EOIR1, true).results;
    let from_x0 = Derivation::Copy(x0);
    let expected = [
        (control(EOIR1), from_x0.clone()),
        (control(AP1R0), device.clone()),
    ];
    assert_eq!(results, expected);
    // CBPR, which is not set by this, and then is.
    assert_eq!(explain(&mut machine, PMR, true).results.len(), 1);
    assert!(machine.set_control(CTLR, 1));
    let results = explain(&mut machine, BPR0, true).results;
    assert_eq!(results, [(control(BPR0), from_x0.clone())]);
    let step = execute(&mut machine, msr(BPR0), 6, 0);
    let results = machine.explain(&step, &|_| None).results;
    assert_eq!(results, [(control(BPR0), from_x0), (control(BPR1), device)]);
    let copied = explain(&mut machine, BPR1, false).results;
    assert_eq!(copied, [(x0, Derivation::Copy(control(BPR1)))]);
}

/// Without a handler the machine stops and tells which interrupt it was.
#[test]
fn an_interrupt_without_a_handler_stops_the_machine() {
    let mut machine = machine(&[NOP; 2]);
    pend(&mut machine, SPI);
    assert!(machine.set_control(VBAR, 0));
    let before = machine.clone();
    let trap = Trap {
        interrupt: true,
        cause: SPI.into(),
        value: 0,
    };
    assert_eq!(machine.run(10), Stop::Fault(Exception(trap)));
    assert!(machine == before);
}
