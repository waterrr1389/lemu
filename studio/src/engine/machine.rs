//! Questions a window asks a RISC-V machine.

use lemu::{
    Computer, Machine, Page, Scope, Symbols,
    riscv::{self, Asm, Board, Device},
};
use std::{ops::Deref, time::Duration};

/// A machine, and the hart that is meant by its registers and addresses.
///
/// `Machine` has the same short names for the hart that makes the next step. That
/// is another one after every turn, so here they are forbidden, by `clippy.toml`.
#[derive(Clone, Copy)]
pub struct OnHart<'a> {
    machine: &'a Machine,
    hart: u8,
}

/// For what belongs to all harts.
impl Deref for OnHart<'_> {
    type Target = Machine;

    fn deref(&self) -> &Machine {
        self.machine
    }
}

impl<'a> OnHart<'a> {
    pub fn new(machine: &'a Machine, hart: u8) -> Self {
        Self { machine, hart }
    }

    /// The hart that makes the next step.
    pub fn next(machine: &'a Machine) -> Self {
        Self::new(machine, machine.hart())
    }

    /// The hart that is meant, which need not be the one that makes the next step.
    pub fn hart(&self) -> u8 {
        self.hart
    }

    pub fn pc(&self) -> u64 {
        self.machine.pc_of(self.hart)
    }

    pub fn control(&self, index: u16) -> Option<u64> {
        self.machine.control_of(self.hart, index)
    }

    pub fn privilege(&self) -> u8 {
        self.machine.privilege_of(self.hart)
    }

    pub fn translate(&self, addr: u64) -> Option<u64> {
        self.machine.translate_of(self.hart, addr)
    }

    pub fn page(&self, addr: u64) -> Option<Page> {
        self.machine.page_of(self.hart, addr)
    }

    /// The names that count for the hart.
    pub fn scope(&self, symbols: &'a Symbols) -> Scope<'a, Machine> {
        symbols.scope(self.machine, self.hart)
    }
}

/// An instruction in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub raw: u32,
    pub len: u8,
    pub asm: Asm,
}

/// Time inside the machine since it was made.
pub fn elapsed(machine: &Machine) -> Duration {
    Duration::from_nanos(machine.time().saturating_mul(100))
}

/// The value of the machine's clock after this time.
pub fn ticks(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_nanos() / 100).unwrap_or(u64::MAX)
}

/// Whether typed characters go anywhere.
pub fn has_console(machine: &Machine) -> bool {
    let mut devices = machine.devices();
    devices.any(|(_, device)| matches!(device, Device::Uart(_)))
}

pub fn has_keyboard(machine: &Machine) -> bool {
    let mut devices = machine.devices();
    devices.any(|(_, device)| matches!(device, Device::Keyboard(_)))
}

/// Whether there is a place for a disk, as in machines for operating systems.
pub fn has_disk(machine: &Machine) -> bool {
    let mut devices = machine.devices();
    devices.any(|(_, device)| matches!(device, Device::Disk(_)))
}

/// Whether a machine of this kind has a place for a disk.
pub fn takes_disk(board: &Board) -> bool {
    let devices = board.config().devices;
    devices
        .iter()
        .any(|(_, _, device)| matches!(device, Device::Disk(_)))
}

/// Another machine that has memory or a device at `addr`, where this one has
/// nothing.
pub fn board_with(addr: u64, this: &Board) -> Option<&'static Board> {
    let others = Board::ALL.iter().filter(|board| board.name != this.name);
    others.into_iter().find(|board| {
        let config = board.config();
        let devices = config.devices.iter().map(|&(start, size, _)| (start, size));
        let mut ranges = config.ram.iter().copied().chain(devices);
        ranges.any(|(start, size)| addr.wrapping_sub(start) < size)
    })
}

/// Reads code as the present address space has it at `addr`. What is not in it
/// is taken from memory at the same address.
fn read_code(machine: OnHart, addr: u64, buf: &mut [u8]) -> bool {
    // An instruction may lie on two pages.
    buf.chunks_mut(2).zip(0..).all(|(half, i)| {
        let addr = addr.wrapping_add(2 * i);
        // Not as a load would see it, which may go elsewhere.
        let place = machine.page(addr).map_or(addr, |page| page.addr);
        machine.read(place, half)
    })
}

/// Length of the instruction at `addr`, if there is memory.
pub fn instruction_len(machine: OnHart, addr: u64) -> Option<u8> {
    let mut first = [0; 2];
    read_code(machine, addr, &mut first).then(|| riscv::instruction_len(u16::from_le_bytes(first)))
}

/// The instruction at `addr`. `label` names the places it leads to.
pub fn line(machine: OnHart, addr: u64, label: impl Fn(u64) -> Option<String>) -> Option<Line> {
    let len = instruction_len(machine, addr)?;
    let mut bytes = [0; 4];
    if !read_code(machine, addr, &mut bytes[..usize::from(len)]) {
        return None;
    }
    let raw = u32::from_le_bytes(bytes);
    let asm = riscv::disassemble(raw, addr, machine.xlen(), label);
    Some(Line { raw, len, asm })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "there is one hart")]
mod tests {
    use super::*;
    use lemu::{Config, Program};

    #[test]
    fn an_address_leads_to_the_machine_that_has_it() {
        let board = |name| Board::find(name).unwrap();
        let found = |addr, this| board_with(addr, board(this)).map(|b| b.name);
        assert_eq!(found(0xa000_03f8, "basic"), Some("nemu"));
        assert_eq!(found(0xa100_0000, "basic"), Some("nemu"));
        assert_eq!(found(0x1000_0005, "nemu"), Some("basic"));
        assert_eq!(found(0x4000_0000, "basic"), None);
    }

    #[test]
    fn code_is_shown_as_it_is_fetched() {
        const TABLE: u64 = 0x8000_1000;
        const MAPPED: u64 = 0x40_0000;
        let config = Config {
            supervisor: true,
            ..Config::default()
        };
        // mret at the start, and an instruction for the mapped page.
        let code = [0x3020_0073_u32, 0x0013_0313];
        let bytes: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
        let program = Program::flat("test", &bytes, 0x8000_0000).unwrap();
        let mut machine = program.machine_with(config).unwrap();
        // 4 MiB from MAPPED on are the start of RAM, for supervisor mode.
        assert!(machine.write(TABLE + 4, &0x2000_00cf_u32.to_le_bytes()));
        for (control, value) in [(0x180, 0x8008_0001), (0x341, MAPPED + 4), (0x300, 0x800)] {
            assert!(machine.set_control(control, value));
        }
        let shown = |machine: &Machine, addr| line(OnHart::next(machine), addr, |_| None);
        assert_eq!(shown(&machine, MAPPED + 4), None);
        let _ = machine.run(1);
        assert_eq!(machine.pc(), MAPPED + 4);
        assert_eq!(shown(&machine, MAPPED + 4).unwrap().raw, code[1]);
        // A page from which nothing can be loaded.
        assert!(machine.write(TABLE + 4, &0x2000_00c9_u32.to_le_bytes()));
        assert_eq!(shown(&machine, MAPPED + 4).unwrap().raw, code[1]);
        // Firmware may load as its caller would, but its own code stays.
        assert!(machine.write(TABLE + 4, &0x2000_00cf_u32.to_le_bytes()));
        machine.set_privilege(3);
        machine.set_pc(MAPPED);
        assert!(machine.set_control(0x300, 1 << 17 | 1 << 11));
        assert_eq!(shown(&machine, MAPPED), None);
        machine.set_privilege(1);
        // Not mapped, but still worth seeing.
        assert_eq!(shown(&machine, 0x8000_0004).unwrap().raw, code[1]);
    }
}
