//! Questions a window asks a machine, of whichever kind it is.

use lemu::{
    Asm, Boot, Computer, Inspect, OnHart, Program, aarch64,
    riscv::{self, Board, Device, Machine},
};
use std::time::Duration;

/// What Studio knows about a kind of machine and no other frontend asks for.
/// The kind is chosen once, when a program is opened; everything after that is
/// written against this.
pub trait Kind: Boot + Inspect {
    /// A machine that a program can run on, as the library describes it.
    type Board: Sync + 'static;

    /// What tells the number of an interrupt to whoever is asked for one.
    const INTERRUPT: &'static str;
    /// The number that is offered.
    const USUAL_INTERRUPT: u8;

    /// Every board, the first one for programs that ask for no other.
    fn boards() -> &'static [Self::Board];
    fn board_name(board: &Self::Board) -> &'static str;
    /// What the board has, in a few words.
    fn board_about(board: &Self::Board) -> &'static str;
    /// The board for a program that comes without the name of one. With a
    /// disk, it is one that has a place for it.
    fn board_for(program: &Program, with_disk: bool) -> &'static Self::Board;
    /// Whether a machine on this board has a place for a disk.
    fn takes_disk(board: &Self::Board) -> bool;
    /// Another board that has memory or a device at `addr`, where this one
    /// has nothing.
    fn board_with(addr: u64, this: &Self::Board) -> Option<&'static Self::Board>;

    /// The board with this name.
    fn board(name: &str) -> Option<&'static Self::Board> {
        let mut boards = Self::boards().iter();
        boards.find(|board| Self::board_name(board) == name)
    }

    /// Where a load or store found nothing, if the machine could not go on
    /// for that.
    fn missing(trap: &Self::Trap) -> Option<u64>;
    /// What a level of privilege is called in the middle of a sentence.
    fn level_name(level: u8) -> &'static str;
    /// What the register is that comes `number` after the first one for floating
    /// point, in words.
    fn float_name(number: u8) -> String;
    fn has_keyboard(&self) -> bool;
    /// Whether there is a place for a disk, as in machines for operating
    /// systems.
    fn has_disk_place(&self) -> bool;
    /// Characters that wait in the machine until the program reads them, at
    /// most `limit` of them.
    fn unread(&self, limit: usize) -> Vec<u8>;
}

impl Kind for Machine {
    type Board = Board;

    const INTERRUPT: &'static str = "Its cause: 3 software, 7 timer, 11 external.";
    const USUAL_INTERRUPT: u8 = 11;

    fn boards() -> &'static [Board] {
        Board::ALL
    }

    fn board_name(board: &Board) -> &'static str {
        board.name
    }

    fn board_about(board: &Board) -> &'static str {
        board.about
    }

    fn board_for(program: &Program, with_disk: bool) -> &'static Board {
        let takes_disk = Board::ALL.iter().find(|board| Self::takes_disk(board));
        takes_disk
            .filter(|_| with_disk)
            .unwrap_or_else(|| program.board())
    }

    fn takes_disk(board: &Board) -> bool {
        let devices = board.config().devices;
        devices
            .iter()
            .any(|(_, _, device)| matches!(device, Device::Disk(_)))
    }

    fn board_with(addr: u64, this: &Board) -> Option<&'static Board> {
        board_with(addr, this)
    }

    // The access faults of loads and stores.
    fn missing(trap: &riscv::Exception) -> Option<u64> {
        matches!(trap.0.cause, 5 | 7).then_some(trap.0.value)
    }

    fn level_name(level: u8) -> &'static str {
        match level {
            0 => "user mode",
            1 => "supervisor mode",
            _ => "machine mode",
        }
    }

    fn float_name(number: u8) -> String {
        format!("floating point register {number}")
    }

    fn has_keyboard(&self) -> bool {
        let mut devices = self.devices();
        devices.any(|(_, device)| matches!(device, Device::Keyboard(_)))
    }

    fn has_disk_place(&self) -> bool {
        let mut devices = self.devices();
        devices.any(|(_, device)| matches!(device, Device::Disk(_)))
    }

    fn unread(&self, limit: usize) -> Vec<u8> {
        let uarts = self.devices().filter_map(|(_, device)| match device {
            Device::Uart(uart) => Some(&uart.received),
            _ => None,
        });
        uarts.flatten().copied().take(limit).collect()
    }
}

impl Kind for aarch64::Machine {
    type Board = aarch64::Board;

    const INTERRUPT: &'static str =
        "A shared peripheral interrupt (SPI): 0 to 63, 1 is the serial line.";
    const USUAL_INTERRUPT: u8 = 1;

    fn boards() -> &'static [aarch64::Board] {
        aarch64::Board::ALL
    }

    fn board_name(board: &aarch64::Board) -> &'static str {
        board.name
    }

    fn board_about(board: &aarch64::Board) -> &'static str {
        board.about
    }

    fn board_for(_: &Program, _: bool) -> &'static aarch64::Board {
        &aarch64::Board::ALL[0]
    }

    fn takes_disk(board: &aarch64::Board) -> bool {
        let devices = board.config().devices;
        devices
            .iter()
            .any(|(_, _, device)| matches!(device, aarch64::Device::Disk(_)))
    }

    // Boards differ only in the interrupt controller, and no advice is given about that.
    fn board_with(_: u64, _: &aarch64::Board) -> Option<&'static aarch64::Board> {
        None
    }

    // It is asked for to find another board, which is never advised.
    fn missing(_: &aarch64::Exception) -> Option<u64> {
        None
    }

    fn level_name(level: u8) -> &'static str {
        match level {
            0 => "EL0",
            1 => "EL1",
            2 => "EL2",
            _ => "EL3",
        }
    }

    // Each vector register is two, the low half first.
    fn float_name(number: u8) -> String {
        let bits = match number % 2 {
            0 => "63 to 0",
            _ => "127 to 64",
        };
        format!("bits {bits} of V{}", number / 2)
    }

    fn has_keyboard(&self) -> bool {
        false
    }

    fn has_disk_place(&self) -> bool {
        let mut devices = self.devices();
        devices.any(|(_, device)| matches!(device, aarch64::Device::Disk(_)))
    }

    fn unread(&self, limit: usize) -> Vec<u8> {
        let uarts = self.devices().filter_map(|(_, device)| match device {
            aarch64::Device::Uart(uart) => Some(uart.unread()),
            _ => None,
        });
        uarts.flatten().take(limit).collect()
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
pub fn elapsed<C: Inspect>(machine: &C) -> Duration {
    Duration::from_nanos(machine.time().saturating_mul(100))
}

/// The value of the machine's clock after this time.
pub fn ticks(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_nanos() / 100).unwrap_or(u64::MAX)
}

/// Another machine that has memory or a device at `addr`, where this one has
/// nothing.
fn board_with(addr: u64, this: &Board) -> Option<&'static Board> {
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
fn read_code<C: Computer>(machine: OnHart<C>, addr: u64, buf: &mut [u8]) -> bool {
    // An instruction may lie on two pages.
    buf.chunks_mut(2).zip(0..).all(|(half, i)| {
        let addr = addr.wrapping_add(2 * i);
        // Not as a load would see it, which may go elsewhere.
        let place = machine.page(addr).map_or(addr, |page| page.addr);
        machine.read(place, half)
    })
}

/// Length of the instruction at `addr`, if there is memory.
pub fn instruction_len<C: Inspect>(machine: OnHart<C>, addr: u64) -> Option<u8> {
    let mut first = [0; 2];
    read_code(machine, addr, &mut first).then(|| machine.instruction_len(u16::from_le_bytes(first)))
}

/// The instruction at `addr`. `label` names the places it leads to.
pub fn line<C: Inspect>(
    machine: OnHart<C>,
    addr: u64,
    label: impl Fn(u64) -> Option<String>,
) -> Option<Line> {
    let len = instruction_len(machine, addr)?;
    let mut bytes = [0; 4];
    if !read_code(machine, addr, &mut bytes[..usize::from(len)]) {
        return None;
    }
    let raw = u32::from_le_bytes(bytes);
    let asm = machine.disassemble(raw, addr, label);
    Some(Line { raw, len, asm })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "there is one hart")]
mod tests {
    use super::*;
    use lemu::{Program, riscv::Config};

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
