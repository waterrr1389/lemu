//! The interface for C and C++, described in `include/lemu.h`.

use crate::{Cause, Claim, Field, Mismatch, Reference};
use lemu::{
    Access, AccessKind, Computer, Step,
    riscv::{Config, Device, Ebreak, Machine, Misaligned, Xlen},
};
use std::ffi::{CString, c_char};

const ABI_VERSION: u32 = 2;
const ACCESSES: usize = 4;

const PC: u32 = 1 << 0;
const INST: u32 = 1 << 1;
const REGISTER: u32 = 1 << 2;
const ACCESS: u32 = 1 << 3;
const TRAP: u32 = 1 << 4;
const TVAL: u32 = 1 << 5;
const NEXT: u32 = 1 << 6;
const FFLAGS: u32 = 1 << 7;
const FAILED: u32 = 1 << 31;

const STORE: u8 = 1;
const EXCEPTION: u8 = 1;
const INTERRUPT: u8 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LemuRange {
    base: u64,
    size: u64,
}

#[repr(C)]
pub struct LemuConfig {
    xlen: u32,
    compressed: bool,
    misaligned_traps: bool,
    flen: u8,
    ram: *const LemuRange,
    ram_count: usize,
    devices: *const LemuRange,
    device_count: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LemuAccess {
    addr: u64,
    value: u64,
    size: u8,
    kind: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LemuCommit {
    has: u32,
    inst: u32,
    pc: u64,
    next: u64,
    rd_value: u64,
    cause: u64,
    tval: u64,
    rd: u8,
    trap: u8,
    access_count: u8,
    fflags: u8,
    access: [LemuAccess; ACCESSES],
}

pub struct LemuRef {
    reference: Reference,
    message: CString,
}

impl LemuRef {
    fn say(&mut self, message: &str) {
        self.message = text(message);
    }
}

fn text(message: &str) -> CString {
    CString::new(message.replace('\0', "")).expect("zeros were removed")
}

/// # Safety
///
/// `items` must point to `count` valid items, unless `count` is 0.
unsafe fn slice<'a, T>(items: *const T, count: usize) -> &'a [T] {
    if count == 0 || items.is_null() {
        &[]
    } else {
        // SAFETY: promised by the caller.
        unsafe { std::slice::from_raw_parts(items, count) }
    }
}

fn claim(commit: &LemuCommit) -> Result<Claim, String> {
    let has = |bit| commit.has & bit != 0;
    let count = usize::from(commit.access_count);
    if has(ACCESS) && count > ACCESSES {
        return Err(format!(
            "a commit has at most {ACCESSES} accesses, not {count}"
        ));
    }
    let accesses = commit.access.iter().take(count).map(|access| Access {
        addr: access.addr,
        virt: access.addr,
        value: access.value,
        size: access.size,
        kind: if access.kind == STORE {
            AccessKind::Store
        } else {
            AccessKind::Load
        },
    });
    let trap = match commit.trap {
        0 => None,
        kind @ (EXCEPTION | INTERRUPT) => Some(Cause {
            interrupt: kind == INTERRUPT,
            cause: commit.cause,
            value: has(TVAL).then_some(commit.tval),
        }),
        kind => return Err(format!("there is no kind of trap {kind}")),
    };
    Ok(Claim {
        pc: has(PC).then_some(commit.pc),
        inst: has(INST).then_some(commit.inst),
        register: has(REGISTER).then(|| (commit.rd != 0).then_some((commit.rd, commit.rd_value))),
        accesses: has(ACCESS).then(|| accesses.collect()),
        trap: has(TRAP).then_some(trap),
        next: has(NEXT).then_some(commit.next),
        fflags: has(FFLAGS).then_some(commit.fflags),
    })
}

fn commit(step: &Step, machine: &Machine) -> LemuCommit {
    let mut commit = LemuCommit {
        has: PC | REGISTER | ACCESS | TRAP | TVAL | NEXT,
        pc: step.pc,
        next: step.next,
        ..LemuCommit::default()
    };
    if let Some((raw, _)) = step.inst {
        commit.has |= INST;
        commit.inst = raw;
    }
    if let Some(flags) = machine.control(0x001) {
        commit.has |= FFLAGS;
        commit.fflags = flags as u8;
    }
    if let Some(&(index, value)) = step.registers.last() {
        (commit.rd, commit.rd_value) = (index, value);
    }
    if let Some(trap) = step.trap {
        commit.trap = if trap.interrupt { INTERRUPT } else { EXCEPTION };
        (commit.cause, commit.tval) = (trap.cause, trap.value);
    }
    for (to, access) in commit.access.iter_mut().zip(&step.accesses) {
        use AccessKind::{DeviceStore, Output, Store};
        let store = matches!(access.kind, Store | DeviceStore | Output);
        *to = LemuAccess {
            addr: access.addr,
            value: access.value,
            size: access.size,
            kind: u8::from(store),
        };
        commit.access_count += 1;
    }
    commit
}

#[unsafe(no_mangle)]
pub extern "C" fn lemu_abi_version() -> u32 {
    ABI_VERSION
}

/// # Safety
///
/// `config` and the ranges in it must be valid; `error` may be null, and
/// otherwise has room for `error_size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lemu_new(
    config: *const LemuConfig,
    error: *mut c_char,
    error_size: usize,
) -> *mut LemuRef {
    // SAFETY: promised by the caller.
    let made = match unsafe { config.as_ref() } {
        None => Err("lemu_new got no configuration".into()),
        // SAFETY: promised by the caller.
        Some(config) => unsafe { new(config) },
    };
    match made {
        Ok(reference) => Box::into_raw(Box::new(LemuRef {
            reference,
            message: CString::default(),
        })),
        Err(reason) => {
            if !error.is_null() && error_size > 0 {
                let reason = text(&reason);
                let length = reason.as_bytes().len().min(error_size - 1);
                // SAFETY: `length` bytes and the final zero fit into the buffer.
                unsafe {
                    error.copy_from_nonoverlapping(reason.as_ptr(), length);
                    error.add(length).write(0);
                }
            }
            std::ptr::null_mut()
        }
    }
}

/// # Safety
///
/// The ranges in `config` must be valid.
unsafe fn new(config: &LemuConfig) -> Result<Reference, String> {
    let xlen = match config.xlen {
        32 => Xlen::Rv32,
        64 => Xlen::Rv64,
        other => return Err(format!("xlen must be 32 or 64, not {other}")),
    };
    if !matches!(config.flen, 0 | 32 | 64) {
        return Err(format!("flen must be 0, 32 or 64, not {}", config.flen));
    }
    // SAFETY: promised by the caller.
    let (ram, devices) = unsafe {
        (
            slice(config.ram, config.ram_count),
            slice(config.devices, config.device_count),
        )
    };
    let devices = devices.iter().map(|d| (d.base, d.size, Device::External));
    let mut reference = Reference::new(Config {
        xlen,
        float: config.flen != 0,
        compressed: config.compressed,
        misaligned: if config.misaligned_traps {
            Misaligned::Trap
        } else {
            Misaligned::Complete
        },
        ebreak: Ebreak::Trap,
        ram: ram.iter().map(|r| (r.base, r.size)).collect(),
        devices: devices.collect(),
        ..Config::default()
    })?;
    reference.single_only = config.flen == 32;
    Ok(reference)
}

/// # Safety
///
/// `reference` must come from [`lemu_new`] or [`lemu_fork`], and not be used
/// again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lemu_free(reference: *mut LemuRef) {
    if !reference.is_null() {
        // SAFETY: promised by the caller.
        drop(unsafe { Box::from_raw(reference) });
    }
}

/// # Safety
///
/// `reference` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lemu_fork(reference: &mut LemuRef) -> *mut LemuRef {
    let machine = reference.reference.machine.snapshot().fork();
    Box::into_raw(Box::new(LemuRef {
        reference: Reference {
            machine,
            single_only: reference.reference.single_only,
        },
        message: CString::default(),
    }))
}

/// # Safety
///
/// `reference` must be valid, and `data` point to `size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lemu_write(
    reference: &mut LemuRef,
    addr: u64,
    data: *const u8,
    size: usize,
) -> bool {
    // SAFETY: promised by the caller.
    let bytes = unsafe { slice(data, size) };
    let done = reference.reference.machine.write(addr, bytes);
    if !done {
        reference.say(&format!("{size} bytes at {addr:#x} are not all in RAM"));
    }
    done
}

/// Hands over a range of memory in pieces, after making sure that all of it
/// exists. A size that is a mistake costs nothing this way, however large.
fn in_pieces(
    machine: &Machine,
    addr: u64,
    size: usize,
    mut take: impl FnMut(usize, &[u8]),
) -> bool {
    let mut buffer = [0; 4096];
    for copying in [false, true] {
        for at in (0..size).step_by(buffer.len()) {
            let piece = &mut buffer[..(size - at).min(4096)];
            let Some(from) = addr.checked_add(at as u64) else {
                return false;
            };
            if !machine.read(from, piece) {
                return false;
            }
            if copying {
                take(at, piece);
            }
        }
    }
    true
}

/// Copies memory of a machine to a caller. False, with nothing written, if not
/// all of it exists.
///
/// # Safety
///
/// `data` must point to `size` writable bytes.
pub(crate) unsafe fn copy_out(machine: &Machine, addr: u64, data: *mut u8, size: usize) -> bool {
    in_pieces(machine, addr, size, |at, piece| {
        // SAFETY: the pieces lie within the bytes that the caller promises.
        unsafe {
            data.add(at)
                .copy_from_nonoverlapping(piece.as_ptr(), piece.len())
        };
    })
}

/// # Safety
///
/// `reference` must be valid, and `data` point to `size` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lemu_read(
    reference: &mut LemuRef,
    addr: u64,
    data: *mut u8,
    size: usize,
) -> bool {
    // SAFETY: promised by the caller.
    let done = unsafe { copy_out(&reference.reference.machine, addr, data, size) };
    if !done {
        reference.say(&format!("{size} bytes at {addr:#x} are not all in RAM"));
    }
    done
}

#[unsafe(no_mangle)]
pub extern "C" fn lemu_pc(reference: &LemuRef) -> u64 {
    reference.reference.machine.pc()
}

#[unsafe(no_mangle)]
pub extern "C" fn lemu_set_pc(reference: &mut LemuRef, pc: u64) {
    reference.reference.machine.set_pc(pc);
}

fn register(machine: &Machine, index: u32) -> Option<u8> {
    let index = u8::try_from(index).ok()?;
    (usize::from(index) < machine.isa().registers.len()).then_some(index)
}

/// Zero for a register that does not exist.
#[unsafe(no_mangle)]
pub extern "C" fn lemu_register(reference: &LemuRef, index: u32) -> u64 {
    let machine = &reference.reference.machine;
    register(machine, index).map_or(0, |index| machine.register(index))
}

#[unsafe(no_mangle)]
pub extern "C" fn lemu_set_register(reference: &mut LemuRef, index: u32, value: u64) -> bool {
    let machine = &mut reference.reference.machine;
    match register(machine, index) {
        Some(index) => {
            machine.set_register(index, value);
            true
        }
        None => {
            reference.say(&format!("there is no register {index}"));
            false
        }
    }
}

/// # Safety
///
/// `value` must be valid for writing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lemu_csr(reference: &mut LemuRef, number: u32, value: *mut u64) -> bool {
    let number16 = u16::try_from(number).ok();
    let found = number16.and_then(|number| reference.reference.machine.control(number));
    match found {
        // SAFETY: promised by the caller.
        Some(found) => unsafe { value.write(found) },
        None => reference.say(&format!("there is no CSR {number:#x}")),
    }
    found.is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn lemu_set_csr(reference: &mut LemuRef, number: u32, value: u64) -> bool {
    let machine = &mut reference.reference.machine;
    let done = u16::try_from(number).is_ok_and(|number| machine.set_control(number, value));
    if !done {
        reference.say(&format!("there is no CSR {number:#x}"));
    }
    done
}

#[unsafe(no_mangle)]
pub extern "C" fn lemu_privilege(reference: &LemuRef) -> u32 {
    reference.reference.machine.privilege().into()
}

#[unsafe(no_mangle)]
pub extern "C" fn lemu_set_privilege(reference: &mut LemuRef, level: u32) -> bool {
    let machine = &mut reference.reference.machine;
    let done = u8::try_from(level).is_ok_and(|level| machine.set_privilege(level));
    if !done {
        reference.say(&format!("there is no privilege level {level}"));
    }
    done
}

/// # Safety
///
/// `reference` and `design` must be valid; `expected` may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lemu_check(
    reference: &mut LemuRef,
    design: &LemuCommit,
    expected: *mut LemuCommit,
) -> u32 {
    let result = match claim(design) {
        Ok(claim) => reference.reference.check(&claim),
        Err(report) => Err(Box::new(Mismatch {
            step: None,
            fields: vec![],
            report,
        })),
    };
    let (step, differing) = match result {
        Ok(step) => (Some(step), 0),
        Err(mismatch) => {
            reference.say(&mismatch.report);
            let bits = mismatch.fields.iter().map(|field| match field {
                Field::Pc => PC,
                Field::Inst => INST,
                Field::Register => REGISTER,
                Field::Access => ACCESS,
                Field::Trap => TRAP,
                Field::Next => NEXT,
                Field::Fflags => FFLAGS,
            });
            let failed = if mismatch.step.is_none() { FAILED } else { 0 };
            (mismatch.step, bits.fold(failed, |all, bit| all | bit))
        }
    };
    // SAFETY: promised by the caller.
    if let Some(expected) = unsafe { expected.as_mut() } {
        let machine = &reference.reference.machine;
        *expected = step.map_or_else(LemuCommit::default, |step| commit(&step, machine));
    }
    differing
}

/// # Safety
///
/// `reference` must be valid, and `registers` point to `count` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lemu_check_registers(
    reference: &mut LemuRef,
    registers: *const u64,
    count: usize,
) -> bool {
    // SAFETY: promised by the caller.
    let registers = unsafe { slice(registers, count) };
    match reference.reference.check_registers(registers) {
        Ok(()) => true,
        Err(report) => {
            reference.say(&report);
            false
        }
    }
}

/// Valid until the next call with this reference.
#[unsafe(no_mangle)]
pub extern "C" fn lemu_message(reference: &LemuRef) -> *const c_char {
    reference.message.as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemu::riscv::RAM_BASE;

    #[test]
    fn a_range_is_handed_over_whole_or_not_at_all() {
        let config = Config {
            ram: vec![(RAM_BASE, 1 << 16)],
            ..Config::default()
        };
        let mut machine = Machine::new(config).unwrap();
        let bytes: Vec<u8> = (0..10_000_u32).map(|i| i as u8).collect();
        assert!(machine.write(RAM_BASE + 5, &bytes));
        let mut got: Vec<u8> = vec![];
        assert!(in_pieces(&machine, RAM_BASE + 5, 10_000, |_, piece| got.extend(piece)));
        assert_eq!(got, bytes);
        for size in [(1 << 16) + 1, usize::MAX] {
            let nothing = |_, _: &[u8]| panic!("this range does not exist");
            assert!(!in_pieces(&machine, RAM_BASE, size, nothing));
        }
    }
}
