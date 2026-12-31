//! Time and interrupts of the AArch64 machine. Expected values come from the Arm
//! Architecture Reference Manual (DDI 0487) and its pseudocode, and those of the
//! GIC from its architecture specification (IHI 0048).

use lemu::{
    Computer, Execution, Idle, Inspect, Observer, STEPS_PER_TICK, SavedInput, Step, Stop, Trap,
    Wait,
    aarch64::{Config, Exception, Input, Machine, RAM_BASE},
};

const CODE: u64 = RAM_BASE + 0x1000;
const VECTORS: u64 = RAM_BASE + 0x2000;
const STACK: u64 = RAM_BASE + 0x4000;

// The devices, and what `x1`, `x2` and `x3` point to.
const DISTRIBUTOR: u64 = 0x800_0000;
const INTERFACE: u64 = 0x801_0000;
const UART: u64 = 0x900_0000;
const D: u32 = 1;
const C: u32 = 2;
const U: u32 = 3;

// Registers of the distributor, with those for the interrupts from 32 on.
const GICD_CTLR: u64 = 0;
const IGROUPR1: u64 = 0x84;
const ISENABLER0: u64 = 0x100;
const ISENABLER1: u64 = 0x104;
const ICENABLER1: u64 = 0x184;
const ISPENDR1: u64 = 0x204;
const ICPENDR1: u64 = 0x284;
const ICACTIVER1: u64 = 0x384;
const IPRIORITYR: u64 = 0x400;
const SGIR: u64 = 0xf00;
// Registers of the CPU interface.
const GICC_CTLR: u64 = 0;
const PMR: u64 = 0x04;
const IAR: u64 = 0x0c;
const EOIR: u64 = 0x10;
const HPPIR: u64 = 0x18;
const DIR: u64 = 0x1000;
// Registers of the PL011.
const DR: u64 = 0;
const LCR_H: u64 = 0x2c;
const CR: u64 = 0x30;
const IMSC: u64 = 0x38;

/// An SPI that no device is connected to, and that of the PL011.
const SPI: u32 = 40;
const UART_SPI: u32 = 33;
const PHYSICAL: u32 = 30;
const VIRTUAL: u32 = 27;

const NOP: u32 = 0xd503_201f;
const WFE: u32 = 0xd503_205f;
const WFI: u32 = 0xd503_207f;
const SEV: u32 = 0xd503_209f;
const SEVL: u32 = 0xd503_20bf;
const ERET: u32 = 0xd69f_03e0;
const UNMASK: u32 = 0xd503_42ff; // msr daifclr, #2

const MASKS: u64 = 0xf << 6;
const I: u64 = 1 << 7;
const F: u64 = 1 << 6;

const fn str(offset: u64, base: u32) -> u32 {
    0xb900_0000 | (offset as u32 / 4) << 10 | base << 5
}
const fn ldr(offset: u64, base: u32) -> u32 {
    0xb940_0000 | (offset as u32 / 4) << 10 | base << 5
}
const fn strb(offset: u64, base: u32) -> u32 {
    0x3900_0000 | (offset as u32) << 10 | base << 5
}
fn number(name: &str) -> u16 {
    // Those that no debugger changes are not in the list of the machine.
    const HIDDEN: [(&str, u16); 5] = [
        ("cntpct_el0", 0xdf01),
        ("cntvct_el0", 0xdf02),
        ("cntp_tval_el0", 0xdf10),
        ("cntv_tval_el0", 0xdf18),
        ("isr_el1", 0xc608),
    ];
    let controls = Machine::new(Config::default()).unwrap().controls();
    let hidden = HIDDEN.iter().find(|hidden| hidden.0 == name);
    let found = controls.iter().find(|control| control.1 == name);
    let found = found.map(|control| control.0);
    hidden.map(|hidden| hidden.1).or(found).unwrap()
}
/// Writes `x0` to a system register.
fn msr(name: &str) -> u32 {
    0xd500_0000 | u32::from(number(name)) << 5
}
/// Reads one into `x0`.
fn mrs(name: &str) -> u32 {
    0xd520_0000 | u32::from(number(name)) << 5
}

trait Named {
    fn get(&self, name: &str) -> u64;
    fn set(&mut self, name: &str, value: u64);
    /// Lets the program store or load a word.
    fn poke(&mut self, addr: u64, value: u32);
    fn peek(&mut self, addr: u64) -> u32;
}

impl Named for Machine {
    fn get(&self, name: &str) -> u64 {
        self.control(number(name)).unwrap()
    }
    fn set(&mut self, name: &str, value: u64) {
        assert!(self.set_control(number(name), value));
    }
    fn poke(&mut self, addr: u64, value: u32) {
        access(self, str(0, 4), addr, value);
    }
    fn peek(&mut self, addr: u64) -> u32 {
        access(self, ldr(0, 4), addr, 0)
    }
}

/// Executes an access of `x0` to the address in `x4`, and leaves no other trace.
fn access(machine: &mut Machine, raw: u32, addr: u64, value: u32) -> u32 {
    const PLACE: u64 = RAM_BASE + 0x800;
    let (pc, masks) = (machine.pc(), machine.get("daif"));
    let before = [0, 4].map(|index| (index, machine.register(index)));
    assert!(machine.write(PLACE, &raw.to_le_bytes()));
    machine.set("daif", MASKS);
    machine.set_register(0, value.into());
    machine.set_register(4, addr);
    machine.set_pc(PLACE);
    machine.step().unwrap();
    assert_eq!(machine.pc(), PLACE + 4);
    let result = machine.register(0) as u32;
    for (index, value) in before {
        machine.set_register(index, value);
    }
    machine.set_pc(pc);
    machine.set("daif", masks);
    result
}

/// The board, about to execute these instructions at EL1 with nothing masked.
/// The GIC lets everything through, and four interrupts are enabled in it with a
/// priority in the middle.
fn machine(program: &[u32]) -> Machine {
    let mut machine = Machine::new(Config {
        ram: vec![(RAM_BASE, 0x1_0000)],
        device_tree: false,
        ..Config::virt()
    })
    .unwrap();
    let image: Vec<u8> = program.iter().flat_map(|raw| raw.to_le_bytes()).collect();
    assert!(machine.write(CODE, &image));
    machine.set("vbar_el1", VECTORS);
    machine.set("sp_el0", STACK);
    machine.set("sp_el1", STACK + 0x1000);
    for (base, value) in [(D, DISTRIBUTOR), (C, INTERFACE), (U, UART)] {
        machine.set_register(base as u8, value);
    }
    for (addr, value) in [
        (DISTRIBUTOR + GICD_CTLR, 1),
        (DISTRIBUTOR + ISENABLER0, 1 << PHYSICAL | 1 << VIRTUAL),
        (
            DISTRIBUTOR + ISENABLER1,
            1 << (SPI - 32) | 1 << (UART_SPI - 32),
        ),
        (INTERFACE + GICC_CTLR, 1),
        (INTERFACE + PMR, 0xf0),
    ] {
        machine.poke(addr, value);
    }
    for id in [PHYSICAL, VIRTUAL, SPI, UART_SPI] {
        let register = u64::from(id / 4 * 4);
        let priorities = machine.peek(DISTRIBUTOR + IPRIORITYR + register);
        let priority = 0x80 << (8 * (id % 4));
        machine.poke(DISTRIBUTOR + IPRIORITYR + register, priorities | priority);
    }
    machine.set("daif", 0);
    machine.set_pc(CODE);
    machine
}

/// Makes the SPI pending.
fn pend(machine: &mut Machine) {
    machine.poke(DISTRIBUTOR + ISPENDR1, 1 << (SPI - 32));
}

/// The `n`th vector for exceptions at EL1 with its own stack pointer is for an IRQ.
const IRQ: u64 = VECTORS + 0x280;

/// Checks that an interrupt comes in the step after an instruction, which is the
/// fourth one, and not without it. `x0` is what it may use.
#[track_caller]
fn comes_after(raw: u32, x0: u64, prepare: impl Fn(&mut Machine)) {
    let start = |raw| {
        let mut machine = machine(&[NOP, NOP, NOP, raw, NOP, NOP, NOP, NOP]);
        prepare(&mut machine);
        machine.set_register(0, x0);
        machine.set_pc(CODE);
        machine
    };
    let mut without = start(NOP);
    assert_eq!(without.run(8), Stop::Limit);
    assert_eq!(without.pc(), CODE + 32, "it comes without {raw:#x}");
    let mut with = start(raw);
    assert_eq!(with.run(4), Stop::Limit);
    assert_eq!(with.pc(), CODE + 16, "it comes before {raw:#x}");
    // All in one run, which does not look at each step.
    let mut with = start(raw);
    let before = with.position();
    assert_eq!(with.run(5), Stop::Limit);
    assert_eq!(with.pc(), IRQ, "it does not come after {raw:#x}");
    assert_eq!(with.get("elr_el1"), CODE + 16);
    assert_eq!(with.position(), before + 5);
}

#[test]
fn the_controller_can_let_an_interrupt_through() {
    let spi = 1 << (SPI - 32);
    type Prepare = fn(&mut Machine);
    let rows: [(u32, u32, Prepare); 11] = [
        (str(PMR, C), 0xf0, |m| m.poke(INTERFACE + PMR, 0x80)),
        (str(GICC_CTLR, C), 1, |m| m.poke(INTERFACE + GICC_CTLR, 0)),
        (str(GICD_CTLR, D), 1, |m| m.poke(DISTRIBUTOR + GICD_CTLR, 0)),
        (str(ISENABLER1, D), spi, |m| {
            m.poke(DISTRIBUTOR + ICENABLER1, !0)
        }),
        (strb(IPRIORITYR + SPI as u64, D), 0x80, |m| {
            m.poke(DISTRIBUTOR + IPRIORITYR + u64::from(SPI), !0)
        }),
        // The group that is enabled.
        (str(IGROUPR1, D), 0, |m| m.poke(DISTRIBUTOR + IGROUPR1, !0)),
        (str(ISPENDR1, D), spi, |m| {
            m.poke(DISTRIBUTOR + ICPENDR1, !0)
        }),
        // It is active, and comes again.
        (str(EOIR, C), SPI, |m| {
            assert_eq!(m.peek(INTERFACE + IAR), SPI);
            pend(m);
        }),
        (str(DIR, C), SPI, |m| {
            m.poke(INTERFACE + GICC_CTLR, 1 | 1 << 9);
            assert_eq!(m.peek(INTERFACE + IAR), SPI);
            m.poke(INTERFACE + EOIR, SPI);
            pend(m);
        }),
        (str(ICACTIVER1, D), spi, |m| {
            m.poke(INTERFACE + GICC_CTLR, 1 | 1 << 9);
            assert_eq!(m.peek(INTERFACE + IAR), SPI);
            m.poke(INTERFACE + EOIR, SPI);
            pend(m);
        }),
        // One from the processor to itself.
        (str(SGIR, D), 2 << 24 | 3, |m| {
            m.poke(DISTRIBUTOR + ICPENDR1, !0)
        }),
    ];
    for (raw, x0, prepare) in rows {
        comes_after(raw, x0.into(), |machine| {
            pend(machine);
            prepare(machine);
        });
    }
}

#[test]
fn the_processor_can_let_an_interrupt_through() {
    let masked = |machine: &mut Machine| {
        pend(machine);
        machine.set("daif", MASKS);
    };
    comes_after(UNMASK, 0, masked);
    comes_after(msr("daif"), MASKS & !I, masked);
    comes_after(ERET, 0, |machine| {
        masked(machine);
        machine.set("elr_el1", CODE + 16);
        machine.set("spsr_el1", 0b0101);
    });
}

#[test]
fn a_timer_register_can_make_an_interrupt_due() {
    const ON: u64 = 1;
    const NEVER: u64 = u64::MAX;
    for timer in ["cntp", "cntv"] {
        let [control, compare, left] = ["ctl", "cval", "tval"].map(|r| format!("{timer}_{r}_el0"));
        comes_after(msr(&control), ON, |_| {});
        // It was only masked.
        comes_after(msr(&control), ON, |machine| {
            machine.set(&control, ON | 1 << 1);
        });
        for (register, x0) in [(&compare, 0), (&left, 0), (&left, u64::from(u32::MAX))] {
            comes_after(msr(register), x0, |machine| {
                machine.set(&compare, NEVER);
                machine.set(&control, ON);
            });
        }
    }
}

#[test]
fn a_device_can_make_an_interrupt_due() {
    const ENABLE: u64 = 1 << 4 | 1 << 6; // when something was received
    comes_after(str(IMSC, U), ENABLE, |machine| {
        machine.poke(UART + LCR_H, 3 << 5);
        machine.poke(UART + CR, 0x301);
        assert!(machine.send(Input::Serial(b'a')));
        assert!(machine.send(Input::Serial(b'b')));
    });
}

/// Reading takes the character away, and with it the reason for the interrupt.
#[test]
fn a_load_can_end_an_interrupt() {
    let mut machine = machine(&[UNMASK, NOP]);
    machine.set("daif", MASKS);
    for (register, value) in [(LCR_H, 3 << 5), (CR, 0x301), (IMSC, 1 << 4 | 1 << 6)] {
        machine.poke(UART + register, value);
    }
    assert!(machine.send(Input::Serial(b'a')));
    assert_eq!(machine.peek(INTERFACE + HPPIR), UART_SPI);
    assert_eq!(machine.peek(UART + DR), b'a'.into());
    assert_eq!(machine.peek(INTERFACE + HPPIR), 1023);
    assert_eq!(machine.run(2), Stop::Limit);
    assert_eq!(machine.pc(), CODE + 8);
}

/// The clock counts one for each [`STEPS_PER_TICK`] steps.
#[test]
fn a_timer_interrupts_when_the_clock_gets_there() {
    for (timer, other) in [("cntp", "cntv"), ("cntv", "cntp")] {
        for before in [0, 1, STEPS_PER_TICK - 1] {
            let mut machine = machine(&[0x1400_0000]); // b .
            machine.run(before);
            let deadline = machine.time() + 7;
            machine.set(&format!("{timer}_cval_el0"), deadline);
            machine.set(&format!("{timer}_ctl_el0"), 1);
            // A later one, and one that is masked, change nothing.
            machine.set(&format!("{other}_cval_el0"), deadline + 1);
            machine.set(&format!("{other}_ctl_el0"), 1);
            let mut masked = machine.clone();
            masked.set(&format!("{timer}_ctl_el0"), 3);
            let left = deadline * STEPS_PER_TICK - machine.position();
            let mut at_once = machine.clone();
            at_once.run(left + 1);
            assert_eq!(at_once.pc(), IRQ, "{timer}");
            assert_eq!(machine.run(left), Stop::Limit);
            assert_eq!((machine.pc(), machine.time()), (CODE, deadline));
            machine.run(1);
            assert_eq!(machine.pc(), IRQ, "{timer}");
            masked.run(left + STEPS_PER_TICK);
            assert_eq!(masked.pc(), CODE);
            masked.run(1);
            assert_eq!(masked.pc(), IRQ, "{timer}");
        }
    }
}

#[test]
fn an_interrupt_from_outside_stays_until_it_is_acknowledged() {
    let mut machine = machine(&[NOP; 4]);
    machine.run(1);
    let interrupt = Input::Interrupt {
        spi: SPI as u8 - 32,
    };
    assert!(machine.send(interrupt));
    machine.run(1);
    assert_eq!(machine.pc(), IRQ);
    for expected in [SPI, 1023] {
        assert_eq!(machine.peek(INTERFACE + IAR), expected);
        machine.poke(INTERFACE + EOIR, SPI);
    }
    // A saved run can have it for any hart, but it is the controller that decides.
    let saved = SavedInput::from(interrupt);
    assert_eq!(saved, SavedInput::Interrupt { hart: 0, number: 8 });
    assert_eq!(Input::from(saved), interrupt);
}

/// AArch64.TakePhysicalIRQException and AArch64.TakePhysicalFIQException.
#[test]
fn an_interrupt_is_a_step_of_its_own() {
    const FLAGS: u64 = 0b0110 << 28;
    const FIQ_EN: u32 = 1 << 3;
    // SPSR_EL1.M, and where the vectors for it begin.
    for (mode, group) in [(0b0000, 0x400), (0b0100, 0), (0b0101, 0x200)] {
        for (fast, kind, mask, other) in [(false, 0x80, I, F), (true, 0x100, F, I)] {
            let mut machine = machine(&[NOP; 2]);
            machine.poke(INTERFACE + GICC_CTLR, 1 | if fast { FIQ_EN } else { 0 });
            pend(&mut machine);
            machine.set("currentel", mode & 0b1100);
            machine.set("spsel", mode & 1);
            machine.set("nzcv", FLAGS);
            machine.set("esr_el1", 0x1234);
            machine.set("far_el1", 0x5678);

            // Its own mask holds it back, and the other one does not.
            let mut masked = machine.clone();
            masked.set("daif", mask);
            masked.step().unwrap();
            assert_eq!(masked.pc(), CODE + 4);

            machine.set("daif", other);
            let position = machine.position();
            let registers: Vec<_> = (0..31).map(|index| machine.register(index)).collect();
            let step = Step::take(&mut machine).unwrap();
            let trap = Trap {
                interrupt: true,
                cause: SPI.into(),
                value: fast.into(),
            };
            assert_eq!(step.trap, Some(trap));
            assert!(step.inst.is_none() && step.accesses.is_empty());
            assert_eq!(machine.position(), position + 1);
            assert_eq!(machine.pc(), VECTORS + group + kind);
            for (name, value) in [
                ("elr_el1", CODE),
                ("spsr_el1", FLAGS | other | mode),
                ("daif", MASKS),
                ("currentel", 1 << 2),
                ("spsel", 1),
                ("esr_el1", 0x1234),
                ("far_el1", 0x5678),
            ] {
                assert_eq!(machine.get(name), value, "{name}");
            }
            let same = (0..31).map(|index| machine.register(index));
            assert!(same.eq(registers));
            // The observer was told what changed.
            let told = |name| {
                step.controls
                    .iter()
                    .any(|control| control.0 == number(name))
            };
            assert!(["elr_el1", "spsr_el1", "daif"].map(told).iter().all(|&t| t));
            assert!(!told("esr_el1"));
        }
    }
}

#[test]
fn an_interrupt_without_a_handler_stops_the_machine() {
    let mut machine = machine(&[NOP; 2]);
    pend(&mut machine);
    machine.set("vbar_el1", 0);
    let before = machine.clone();
    let trap = Trap {
        interrupt: true,
        cause: SPI.into(),
        value: 0,
    };
    assert_eq!(machine.run(10), Stop::Fault(Exception(trap)));
    assert!(machine == before);
    let text = Exception(trap).to_string();
    assert_eq!(text, "interrupt 40 without a handler");
}

#[test]
fn the_processor_can_see_an_interrupt_that_it_does_not_take() {
    for (control, expected) in [(1, I), (1 | 1 << 3, F), (0, 0)] {
        let mut machine = machine(&[mrs("isr_el1")]);
        machine.set("daif", MASKS);
        assert_eq!(machine.get("isr_el1"), 0);
        pend(&mut machine);
        machine.poke(INTERFACE + GICC_CTLR, control);
        machine.step().unwrap();
        assert_eq!(machine.register(0), expected);
        assert_eq!(machine.get("isr_el1"), expected);
    }
}

#[test]
fn a_timer_tells_whether_its_time_has_come() {
    const STATUS: u64 = 1 << 2;
    for timer in ["cntp", "cntv"] {
        let [control, compare, left] = ["ctl", "cval", "tval"].map(|r| format!("{timer}_{r}_el0"));
        let program = [msr(&left), mrs(&left), mrs(&control), mrs(&compare)];
        for written in [5, -5i32 as u32, 1 << 31] {
            let mut machine = machine(&program);
            machine.set("daif", MASKS);
            machine.run(STEPS_PER_TICK * 100);
            machine.set_pc(CODE);
            // Only the lower half of the register counts.
            machine.set_register(0, 7 << 32 | u64::from(written));
            let now = machine.time();
            let expected = now.wrapping_add(written as i32 as u64);
            machine.step().unwrap();
            assert_eq!(machine.get(&compare), expected);
            machine.step().unwrap();
            let left = expected.wrapping_sub(machine.time()) as u32;
            assert_eq!(machine.register(0), left.into());
            // The status is there whether or not the interrupt is masked, but not
            // when the timer is off.
            for (value, status) in [(1, true), (3, true), (0, false), (2, false)] {
                machine.set(&control, value);
                machine.set_pc(CODE + 8);
                machine.step().unwrap();
                // Before the clock began is a very late time.
                let status = if status && expected <= now { STATUS } else { 0 };
                assert_eq!(machine.register(0), value | status);
            }
        }
    }
    let mut machine = machine(&[mrs("cntpct_el0"), mrs("cntvct_el0"), mrs("cntfrq_el0")]);
    machine.run(0);
    for expected in [machine.time(), machine.time(), 10_000_000] {
        machine.step().unwrap();
        assert_eq!(machine.register(0), expected);
    }
}

/// CNTKCTL_EL1.
#[test]
fn el0_may_use_the_timers_that_el1_allows() {
    const PCT: u64 = 1;
    const VCT: u64 = 1 << 1;
    const VT: u64 = 1 << 8;
    const PT: u64 = 1 << 9;
    for (name, bits) in [
        ("cntfrq_el0", PCT | VCT),
        ("cntpct_el0", PCT),
        ("cntvct_el0", VCT),
        ("cntp_ctl_el0", PT),
        ("cntp_cval_el0", PT),
        ("cntp_tval_el0", PT),
        ("cntv_ctl_el0", VT),
        ("cntv_cval_el0", VT),
        ("cntv_tval_el0", VT),
    ] {
        for allowed in [0, PCT, VCT, VT, PT] {
            for raw in [mrs(name), msr(name)] {
                let mut machine = machine(&[raw]);
                machine.set("cntkctl_el1", allowed);
                machine.set("currentel", 0);
                machine.step().unwrap();
                let is_write = raw == msr(name);
                let what = format!("{name}, {allowed:#x}, {raw:#x}");
                if is_write && bits & (PT | VT) == 0 {
                    // Nobody or only EL1 writes the counters and the frequency.
                    assert_eq!(machine.get("esr_el1"), 1 << 25, "{what}");
                } else if bits & allowed != 0 {
                    assert_eq!(machine.pc(), CODE + 4, "{what}");
                } else {
                    assert_eq!(machine.pc(), VECTORS + 0x400, "{what}");
                    assert_eq!(machine.get("esr_el1") >> 26, 0x18, "{what}");
                }
            }
        }
    }
}

const ASLEEP: Stop<Exception> = Stop::Waiting(Wait::Interrupt);

#[test]
fn sleep_ends_at_the_next_timer_interrupt() {
    for (timer, other) in [("cntp", "cntv"), ("cntv", "cntp")] {
        let mut machine = machine(&[WFI, NOP]);
        machine.set(&format!("{timer}_cval_el0"), 5000);
        machine.set(&format!("{timer}_ctl_el0"), 1);
        machine.set(&format!("{other}_cval_el0"), 6000);
        machine.set(&format!("{other}_ctl_el0"), 1);
        // The first one counts if it can interrupt, whether that is masked by the
        // processor or not.
        let enabled = DISTRIBUTOR + ISENABLER0 + 0x80;
        let id = if timer == "cntp" { PHYSICAL } else { VIRTUAL };
        let mut disabled = machine.clone();
        disabled.poke(enabled, 1 << id);
        let mut masked = machine.clone();
        masked.set("daif", MASKS);
        for (mut machine, time, next) in [
            (machine, 5000, IRQ),
            (disabled, 6000, IRQ),
            (masked, 5000, CODE + 8),
        ] {
            machine.step().unwrap();
            assert_eq!((machine.pc(), machine.time()), (CODE + 4, time));
            assert_eq!(machine.idle_of(0), None);
            machine.step().unwrap();
            assert_eq!(machine.pc(), next);
            // The clock goes on from there.
            machine.run(STEPS_PER_TICK);
            assert_eq!(machine.time(), time + 1);
        }
    }
}

#[test]
fn a_sleeping_machine_waits_for_an_interrupt() {
    let mut asleep = machine(&[WFI, NOP]);
    let start = asleep.position();
    assert_eq!(asleep.run(10), ASLEEP);
    assert_eq!(asleep.idle_of(0), Some(Idle::Interrupt));
    // The instruction has completed, and nothing goes on.
    let before = asleep.clone();
    assert_eq!((asleep.pc(), asleep.position()), (CODE + 4, start + 1));
    assert_eq!(asleep.run(10), ASLEEP);
    assert!(asleep == before);
    // A character without an interrupt does not wake it.
    assert!(asleep.send(Input::Serial(b'a')));
    assert_eq!(asleep.run(10), ASLEEP);

    type Wake = fn(&mut Machine);
    let interrupt: Wake = |machine| assert!(machine.send(Input::Interrupt { spi: 8 }));
    let timer: Wake = |machine| {
        machine.set("cntv_cval_el0", 900);
        machine.set("cntv_ctl_el0", 1);
    };
    let elsewhere: Wake = |machine| machine.set_pc(CODE + 4);
    for (wake, time, next) in [
        (interrupt, before.time(), IRQ),
        (timer, 900, IRQ),
        (elsewhere, before.time(), CODE + 8),
    ] {
        let mut machine = before.clone();
        wake(&mut machine);
        assert_eq!(machine.idle_of(0), None);
        assert_eq!(machine.time(), time);
        machine.step().unwrap();
        assert_eq!(machine.pc(), next);
    }
    // An interrupt that does not reach the processor does not wake it.
    let mut other = before.clone();
    assert!(other.send(Input::Interrupt { spi: 9 }));
    assert_eq!(other.run(10), ASLEEP);
}

/// Programs set a timer to the largest number if it is to stay silent.
#[test]
fn a_timer_that_is_never_due_does_not_end_sleep() {
    for timer in ["cntp", "cntv"] {
        let mut machine = machine(&[WFI, NOP]);
        machine.set(&format!("{timer}_cval_el0"), u64::MAX);
        machine.set(&format!("{timer}_ctl_el0"), 1);
        let time = machine.time();
        assert_eq!(machine.run(10), ASLEEP, "{timer}");
        assert_eq!(machine.time(), time, "{timer}");
        assert!(machine.send(Input::Interrupt { spi: 8 }));
        machine.step().unwrap();
        assert_eq!(machine.pc(), IRQ, "{timer}");
    }
}

#[test]
fn the_serial_line_wakes_a_program_that_asks_for_it() {
    let mut machine = machine(&[WFI, NOP]);
    for (register, value) in [(LCR_H, 3 << 5), (CR, 0x301), (IMSC, 1 << 4 | 1 << 6)] {
        machine.poke(UART + register, value);
    }
    assert_eq!(machine.run(10), ASLEEP);
    assert!(machine.send(Input::Serial(b'a')));
    machine.step().unwrap();
    assert_eq!(machine.pc(), IRQ);
}

/// WFI ends for an interrupt that is masked, and so does not wait for one that is
/// there already.
#[test]
fn there_is_no_sleep_with_an_interrupt_pending() {
    let mut machine = machine(&[WFI, NOP]);
    pend(&mut machine);
    machine.set("daif", MASKS);
    let time = machine.time();
    machine.run(2);
    assert_eq!((machine.pc(), machine.time()), (CODE + 8, time));
}

/// SCTLR_EL1.nTWI and nTWE. The syndrome has EC 0x01, a condition that always
/// holds, and which of the two it was.
#[test]
fn el1_can_forbid_el0_to_wait() {
    const N_TWI: u64 = 1 << 16;
    const N_TWE: u64 = 1 << 18;
    const TRAPPED_WFI: u64 = 0x07e0_0000;
    const TRAPPED_WFE: u64 = 0x07e0_0001;
    // What to allow, the instructions, and how the second one ends.
    for (allowed, program, syndrome) in [
        (0, [NOP, WFI], Some(TRAPPED_WFI)),
        (N_TWE, [NOP, WFI], Some(TRAPPED_WFI)),
        (0, [NOP, WFE], Some(TRAPPED_WFE)),
        (N_TWI, [NOP, WFE], Some(TRAPPED_WFE)),
        (N_TWE, [NOP, WFE], None),
        // There is nothing to wait for, but only once.
        (0, [SEV, WFE], None),
        (0, [SEVL, WFE], None),
        (0, [WFE, WFE], Some(TRAPPED_WFE)),
    ] {
        let mut machine = machine(&program);
        machine.set("sctlr_el1", allowed);
        machine.set("currentel", 0);
        machine.set("spsel", 0);
        machine.set("vbar_el1", VECTORS);
        let what = format!("{allowed:#x} {program:x?}");
        if program[0] == WFE {
            // The first uses up what a return from an exception leaves.
            assert!(machine.write(CODE + 0x100, &ERET.to_le_bytes()));
            machine.set("currentel", 1 << 2);
            machine.set("elr_el1", CODE);
            machine.set("spsr_el1", 0);
            machine.set_pc(CODE + 0x100);
            machine.step().unwrap();
        }
        machine.step().unwrap();
        assert_eq!(machine.pc(), CODE + 4, "{what}");
        machine.step().unwrap();
        match syndrome {
            Some(syndrome) => {
                assert_eq!(machine.pc(), VECTORS + 0x400, "{what}");
                assert_eq!(machine.get("esr_el1"), syndrome, "{what}");
                assert_eq!(machine.get("elr_el1"), CODE + 4, "{what}");
            }
            None => assert_eq!(machine.pc(), CODE + 8, "{what}"),
        }
    }
    // Allowed to wait, EL0 does. And with an interrupt pending it would not wait,
    // so that nothing is forbidden.
    for (allowed, pending) in [(N_TWI, false), (0, true)] {
        let mut machine = machine(&[WFI, NOP]);
        machine.set("sctlr_el1", allowed);
        machine.set("daif", MASKS);
        machine.set("currentel", 0);
        if pending {
            assert!(machine.send(Input::Interrupt { spi: 8 }));
        }
        let expected = if pending { Stop::Limit } else { ASLEEP };
        assert_eq!(machine.run(2), expected);
        assert_eq!(machine.pc(), CODE + if pending { 8 } else { 4 });
    }
}

/// EL1 is never forbidden to wait. An event register that is empty is no reason to
/// stop, because a processor may go on at any time.
#[test]
fn waiting_for_an_event_does_not_stop_the_machine() {
    let mut machine = machine(&[WFE, WFE, SEV, WFE, NOP]);
    machine.set("sctlr_el1", 0);
    assert_eq!(machine.run(5), Stop::Limit);
    assert_eq!(machine.pc(), CODE + 20);
}

/// The first run would have ended later.
#[test]
fn a_run_ends_at_its_limit_after_one_that_was_stopped() {
    struct At(u64);
    impl Observer<Machine> for At {
        fn stop(&mut self, machine: &Machine) -> bool {
            machine.pc() == self.0
        }
    }
    let mut machine = machine(&[NOP; 20]);
    assert_eq!(machine.run_with(20, &mut At(CODE + 12)), Stop::Met);
    assert_eq!(machine.run(2), Stop::Limit);
    assert_eq!(machine.pc(), CODE + 20);
}

/// A program that is interrupted all the time, by a timer that its handler sets
/// anew. It sleeps in between.
fn busy() -> Machine {
    let mut machine = machine(&[
        0x9100_04a5, // add x5, x5, #1
        0xf100_40bf, // cmp x5, #16
        0x54ff_ffc3, // b.lo -8
        0xd280_0005, // mov x5, #0
        WFI,
        0x17ff_fffb, // b -20
    ]);
    let handler = [
        0xb940_0c46, // ldr w6, [x2, #0xc]
        0xd280_0060, // mov x0, #3
        msr("cntp_tval_el0"),
        0xb900_1046, // str w6, [x2, #0x10]
        0x8b06_0108, // add x8, x8, x6
        ERET,
    ];
    let handler: Vec<u8> = handler.iter().flat_map(|raw| raw.to_le_bytes()).collect();
    assert!(machine.write(IRQ, &handler));
    machine.set("cntp_ctl_el0", 1);
    machine
}

#[test]
fn a_run_is_the_same_however_it_is_divided() {
    const STEPS: u64 = 3000;
    let mut whole = busy();
    assert_eq!(whole.run(STEPS), Stop::Limit);
    assert!(whole.register(8) > 30 * u64::from(PHYSICAL));
    for part in [1, 7, STEPS_PER_TICK, 101] {
        let mut machine = busy();
        let end = machine.position() + STEPS;
        while machine.position() < end {
            let left = end - machine.position();
            assert_eq!(machine.run(part.min(left)), Stop::Limit);
        }
        assert!(machine == whole, "{part}");
    }
}

#[test]
fn the_past_has_the_same_interrupts() {
    const INTERRUPT: Input = Input::Interrupt { spi: 8 };
    let mut run = Execution::new(busy());
    let start = run.position();
    let mut machine = busy();
    let mut states = vec![];
    for _ in 0..6 {
        for part in [137, 200, 163] {
            run.run(part);
            machine.run(part);
            states.push(machine.clone());
        }
        assert!(run.send(INTERRUPT) && machine.send(INTERRUPT));
    }
    assert!(machine.register(8) > u64::from(SPI) * 5);
    assert_eq!(states[0].position(), start + 137);
    for (i, state) in states.iter().enumerate().rev() {
        let position = state.position();
        let mut past = run.recording().at(position).unwrap();
        // The last position of a round is before the input that comes there.
        if i % 3 == 2 {
            past = run.recording().at(position - 1).unwrap();
            past.run(1);
        }
        assert!(past == *state, "{position}");
    }
}
