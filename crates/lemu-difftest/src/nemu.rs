//! The interface that NEMU, Spike and QEMU offer as references in ysyx and ICS
//! projects, version 1 of `difftest/arch/riscv32.h`.
//!
//! It knows one reference in a process and no devices. A harness that can tell
//! more is better served by [`Reference`](crate::Reference).
//!
//! The reference follows the specification, by which traps and MRET change
//! `mstatus`. Designs without interrupts often leave it alone, as NEMU does in
//! many projects. For those, set `LEMU_DIFFTEST=keep-mstatus` in the
//! environment: then only CSR instructions change it.

use crate::ffi::copy_out;
use lemu::{
    Computer, Config, Input, Machine, Step, Stop, Wait,
    riscv::{
        Ebreak, Exception, RAM_BASE, Xlen,
        inst::{Inst, Op},
    },
};
use std::{
    ffi::c_int,
    sync::{Mutex, MutexGuard, Once, OnceLock},
};

const ABI_VERSION: u32 = 1;
const TO_DUT: u32 = 0;
const TO_REF: u32 = 1;
const MSTATUS: u16 = 0x300;
const MTVEC: u16 = 0x305;
const MEPC: u16 = 0x341;
const MCAUSE: u16 = 0x342;

/// `riscv32_difftest_state_t`.
#[repr(C)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub gpr: [u32; 32],
    pub pc: u32,
    pub privilege: u32,
    pub mstatus: u32,
    pub mtvec: u32,
    pub mepc: u32,
    pub mcause: u32,
}

const _: () = assert!(size_of::<State>() == 152);

static REFERENCE: Mutex<Option<Machine>> = Mutex::new(None);

const SETTING: &str = "LEMU_DIFFTEST";
const KEEP_MSTATUS: &str = "keep-mstatus";

/// Whether traps and MRET leave `mstatus` as it was.
fn keeps_mstatus() -> bool {
    static KEEPS: OnceLock<bool> = OnceLock::new();
    *KEEPS.get_or_init(|| match std::env::var(SETTING) {
        Ok(value) if value == KEEP_MSTATUS => true,
        Ok(value) => {
            complain(&format!(
                "{SETTING}={value} means nothing; there is {KEEP_MSTATUS}"
            ));
            false
        }
        Err(_) => false,
    })
}

/// Whether control registers changed because an instruction names them, and not
/// by a trap or MRET.
fn by_csr_instruction(step: &Step, xlen: Xlen) -> bool {
    let inst = step.inst.and_then(|(raw, _)| Inst::decode(raw, xlen));
    step.trap.is_none() && inst.is_some_and(|inst| matches!(inst.op, Op::Csr(_) | Op::CsrImm(_)))
}

/// Executes one step under the convention that was chosen.
fn step(machine: &mut Machine) -> Result<Step, Stop<Exception>> {
    static HINT: Once = Once::new();
    let before = machine.control(MSTATUS).unwrap_or(0);
    let step = match Step::take(machine) {
        // WFI may end for any reason, and the harness counts it as one instruction.
        Err(Stop::Waiting(Wait::Interrupt)) => {
            machine.set_pc(machine.pc());
            Step::take(machine)?
        }
        step => step?,
    };
    let after = machine.control(MSTATUS).unwrap_or(0);
    if after != before && !by_csr_instruction(&step, machine.xlen()) {
        if keeps_mstatus() {
            machine.set_control(MSTATUS, before);
        } else {
            HINT.call_once(|| {
                complain(&format!(
                    "mstatus went from {before:#x} to {after:#x} at pc {:#010x}, by a trap or \
                     MRET; for a design that leaves it alone set {SETTING}={KEEP_MSTATUS}",
                    step.pc
                ));
            });
        }
    }
    // NEMU goes on behind an EBREAK too.
    if machine.halted().is_some() {
        machine.set_pc(step.pc + 4);
    }
    Ok(step)
}

fn complain(message: &str) {
    eprintln!("lemu reference: {message}");
}

/// Runs `f` on the reference. Calls before `difftest_init` are mistakes of the
/// harness that it should hear about.
fn with<T: Default>(f: impl FnOnce(&mut Machine) -> T) -> T {
    let mut reference: MutexGuard<_> = REFERENCE.lock().unwrap_or_else(|e| e.into_inner());
    match reference.as_mut() {
        Some(machine) => f(machine),
        None => {
            complain("difftest_init has not been called");
            T::default()
        }
    }
}

fn export(machine: &Machine) -> State {
    let csr = |number| machine.control(number).unwrap_or(0) as u32;
    State {
        gpr: std::array::from_fn(|i| machine.register(i as u8) as u32),
        pc: machine.pc() as u32,
        privilege: machine.privilege().into(),
        mstatus: csr(MSTATUS),
        mtvec: csr(MTVEC),
        mepc: csr(MEPC),
        mcause: csr(MCAUSE),
    }
}

fn import(machine: &mut Machine, state: &State) {
    for (index, &value) in (0..).zip(&state.gpr) {
        machine.set_register(index, value.into());
    }
    let level = u8::try_from(state.privilege).ok();
    if !level.is_some_and(|level| machine.set_privilege(level)) {
        complain(&format!("there is no privilege level {}", state.privilege));
    }
    for (number, value) in [
        (MSTATUS, state.mstatus),
        (MTVEC, state.mtvec),
        (MEPC, state.mepc),
        (MCAUSE, state.mcause),
    ] {
        machine.set_control(number, value.into());
    }
    machine.set_pc(state.pc.into());
}

#[unsafe(no_mangle)]
pub extern "C" fn difftest_get_abi_version() -> u32 {
    ABI_VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn difftest_get_state_size() -> u32 {
    size_of::<State>() as u32
}

/// Starts over with a machine at reset and zeroed memory: 128 MiB at
/// `0x80000000`. The port is for references that run in another process.
#[unsafe(no_mangle)]
pub extern "C" fn difftest_init(_port: c_int) {
    let machine = Machine::new(Config {
        xlen: Xlen::Rv32,
        compressed: false,
        ebreak: Ebreak::Halt,
        ram: vec![(RAM_BASE, 128 << 20)],
        devices: vec![],
        ..Config::default()
    });
    let machine = machine.expect("the configuration is valid");
    *REFERENCE.lock().unwrap_or_else(|e| e.into_inner()) = Some(machine);
}

/// Copies memory: into the reference if `to_reference` is not 0.
///
/// # Safety
///
/// `buffer` must be valid for `size` bytes, for reading or for writing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn difftest_memcpy(
    addr: u32,
    buffer: *mut u8,
    size: usize,
    to_reference: u8,
) {
    if size == 0 {
        return;
    }
    if buffer.is_null() {
        return complain("difftest_memcpy got no buffer");
    }
    let done = with(|machine| {
        if to_reference != 0 {
            // SAFETY: the caller provides `size` readable bytes.
            machine.write(addr.into(), unsafe {
                std::slice::from_raw_parts(buffer, size)
            })
        } else {
            // SAFETY: the caller provides `size` writable bytes.
            unsafe { copy_out(machine, addr.into(), buffer, size) }
        }
    });
    if !done {
        complain(&format!(
            "{size} bytes at {addr:#010x} are not all in memory"
        ));
    }
}

/// Copies the registers, in the direction the header names.
///
/// # Safety
///
/// `state` must point to a `riscv32_difftest_state_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn difftest_regcpy(state: *mut State, direction: u32) {
    if state.is_null() {
        return complain("difftest_regcpy got no state");
    }
    match direction {
        // SAFETY: the caller provides a state to write to.
        TO_DUT => unsafe { state.write(with(|machine| export(machine))) },
        // SAFETY: the caller provides an initialized state.
        TO_REF => with(|machine| import(machine, unsafe { &*state })),
        _ => complain(&format!("difftest_regcpy knows no direction {direction}")),
    }
}

/// Executes `count` instructions. When the reference cannot go on it says why
/// and stays where it is, so that the next comparison fails.
#[unsafe(no_mangle)]
pub extern "C" fn difftest_exec(count: u64) {
    with(|machine| {
        for _ in 0..count {
            let stop = match step(machine) {
                Ok(_) => continue,
                Err(stop) => stop,
            };
            let reason = match stop {
                Stop::Fault(trap) => trap.to_string(),
                stop => format!("{stop:?}"),
            };
            return complain(&format!("{reason}, at pc {:#010x}", machine.pc()));
        }
    });
}

/// Takes an interrupt now, before the next instruction. The number is that of
/// `mcause`, with or without the bit that marks interrupts.
#[unsafe(no_mangle)]
pub extern "C" fn difftest_raise_intr(number: u64) {
    let cause = number & 0x7fff_ffff;
    with(|machine| {
        // On a copy, because an interrupt that is not enabled must not stay
        // pending: the harness could not take it back.
        let mut taken = machine.snapshot().fork();
        let known =
            u8::try_from(cause).is_ok_and(|cause| taken.send(Input::Interrupt { hart: 0, cause }));
        match step(&mut taken) {
            Ok(step) if known && step.trap.is_some_and(|trap| trap.interrupt) => *machine = taken,
            _ => complain(&format!("interrupt {cause} is not enabled")),
        }
    });
}
