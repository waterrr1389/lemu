//! What the page knows about each kind of machine that the library does not
//! tell of any machine.

use lemu::{
    AccessKind, Boot, Computer, Derivation, Inspect, Location, Program, Step, Trap, aarch64,
    riscv::{self, inst},
};

/// A place whose value an instruction copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Register(u8),
    /// Memory, by the address that the program used.
    Memory(u64),
}

/// A machine that the page can show.
pub trait Kind: Boot + Inspect {
    /// The board for a program that comes without the name of one, with a disk
    /// or without.
    fn board(program: &Program, disk: bool) -> &'static str;

    /// Whether a trap is an exception that a program did not raise on purpose
    /// to call what runs below it.
    fn fails(trap: &Trap) -> bool;

    /// The number of pictures that the screen has shown, and the address of its
    /// first pixel. Nothing without a screen.
    fn display(&self) -> Option<(u64, u64)>;

    /// The one place that decided what `step` wrote to `place`, if the value
    /// is a copy. `writer` tells how the step wrote to memory.
    fn origin(&self, step: &Step, place: Location, writer: Option<AccessKind>) -> Option<Origin>;

    /// The register that holds the address which the instruction `raw` uses:
    /// that of a load or a store, or the one that it jumps to.
    fn base(&self, raw: u32) -> Option<u8>;
}

/// Number of the first floating point register of RISC-V.
const FIRST_FLOAT: u8 = 32;

impl Kind for riscv::Machine {
    fn board(program: &Program, disk: bool) -> &'static str {
        // Only this board has a place for a disk.
        if disk { "virt" } else { program.board().name }
    }

    fn fails(trap: &Trap) -> bool {
        // 8 to 11 are the environment calls from each mode.
        !trap.interrupt && !(8..=11).contains(&trap.cause)
    }

    fn display(&self) -> Option<(u64, u64)> {
        self.devices().find_map(|(_, device)| match device {
            riscv::Device::Display(display) => Some((display.frames, display.pixels)),
            _ => None,
        })
    }

    fn origin(&self, step: &Step, place: Location, writer: Option<AccessKind>) -> Option<Origin> {
        use inst::Op;
        let inst = inst::Inst::decode(step.inst?.0, self.xlen())?;
        match (place, inst.op) {
            (Location::Register { .. }, Op::Load { .. } | Op::FloatLoad(_)) => {
                let load = step.accesses.iter().find(|a| a.kind == AccessKind::Load);
                load.map(|load| Origin::Memory(load.virt))
            }
            (Location::Register { .. }, Op::Imm(..)) => Some(Origin::Register(inst.rs1)),
            (Location::Memory { .. }, Op::Store { .. }) if writer == Some(AccessKind::Store) => {
                Some(Origin::Register(inst.rs2))
            }
            (Location::Memory { .. }, Op::FloatStore(_)) => {
                Some(Origin::Register(FIRST_FLOAT | inst.rs2))
            }
            _ => None,
        }
    }

    fn base(&self, raw: u32) -> Option<u8> {
        use inst::Op;
        let inst = inst::Inst::decode(raw, self.xlen())?;
        matches!(
            inst.op,
            Op::Load { .. } | Op::Store { .. } | Op::FloatLoad(_) | Op::FloatStore(_) | Op::Jalr
        )
        .then_some(inst.rs1)
    }
}

/// Whether two places in memory share a byte.
fn overlap(a: (u64, u8), b: (u64, u8)) -> bool {
    a.0 < b.0 + u64::from(b.1) && b.0 < a.0 + u64::from(a.1)
}

impl Kind for aarch64::Machine {
    fn board(_: &Program, _: bool) -> &'static str {
        aarch64::Board::ALL[0].name
    }

    fn fails(trap: &Trap) -> bool {
        // The class of an exception is in bits 31 to 26 of ESR_EL1, and 0x15 is
        // that of SVC.
        !trap.interrupt && trap.cause >> 26 & 0x3f != 0x15
    }

    fn display(&self) -> Option<(u64, u64)> {
        None
    }

    fn origin(&self, step: &Step, place: Location, _: Option<AccessKind>) -> Option<Origin> {
        let results = self.explain(step, &|_| None).results;
        let made = results
            .into_iter()
            .find(|(written, _)| match (*written, place) {
                (
                    Location::Memory { addr, size },
                    Location::Memory {
                        addr: at,
                        size: len,
                    },
                ) => overlap((addr, size), (at, len)),
                (written, place) => written == place,
            });
        match made?.1 {
            Derivation::Copy(Location::Register { index, .. }) => Some(Origin::Register(index)),
            Derivation::Copy(Location::Memory { addr, size }) => {
                let mut loads = step.accesses.iter().filter(|a| !a.kind.writes());
                let load = loads.find(|a| overlap((a.addr, a.size), (addr, size)));
                load.map(|load| Origin::Memory(load.virt))
            }
            _ => None,
        }
    }

    fn base(&self, raw: u32) -> Option<u8> {
        use aarch64::inst::{Inst, Mode, Op};
        let inst = Inst::decode(raw)?;
        let held = match inst.op {
            Op::Load { mode, .. }
            | Op::Store { mode, .. }
            | Op::LoadPair { mode, .. }
            | Op::StorePair { mode, .. }
            | Op::LoadVector { mode, .. }
            | Op::StoreVector { mode, .. }
            | Op::LoadVectorPair { mode, .. }
            | Op::StoreVectorPair { mode, .. } => mode != Mode::Literal,
            Op::LoadStructure(_)
            | Op::StoreStructure(_)
            | Op::LoadAcquire { .. }
            | Op::StoreRelease { .. }
            | Op::LoadExclusive { .. }
            | Op::StoreExclusive { .. }
            | Op::CompareSwap { .. }
            | Op::Atomic { .. }
            | Op::BranchRegister(_) => true,
            _ => false,
        };
        // Number 31 is the stack pointer for memory, and no register for a jump.
        (held && (inst.rn != 31 || inst.op.rn_is_sp())).then_some(inst.rn)
    }
}
