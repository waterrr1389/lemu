//! Machines that programs written for the Abstract Machine (AM) run on: the
//! devices and addresses of NEMU, and those of the NPC processor design.

use super::{
    Config, Ebreak, RAM_BASE, Xlen,
    device::{Clint, Device, Display},
};

const FRAME_BUFFER: u64 = 0xa100_0000;
const WIDTH: u16 = 400;
const HEIGHT: u16 = 300;

/// Names of the keys in the order of AM's key codes, which start at 1.
#[rustfmt::skip]
pub const KEYS: [&str; 82] = [
    "ESCAPE", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
    "GRAVE", "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "MINUS", "EQUALS", "BACKSPACE",
    "TAB", "Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P", "LEFTBRACKET", "RIGHTBRACKET",
    "BACKSLASH", "CAPSLOCK", "A", "S", "D", "F", "G", "H", "J", "K", "L", "SEMICOLON",
    "APOSTROPHE", "RETURN", "LSHIFT", "Z", "X", "C", "V", "B", "N", "M", "COMMA", "PERIOD",
    "SLASH", "RSHIFT", "LCTRL", "APPLICATION", "LALT", "SPACE", "RALT", "RCTRL", "UP", "DOWN",
    "LEFT", "RIGHT", "INSERT", "DELETE", "HOME", "END", "PAGEUP", "PAGEDOWN",
];

/// The code of a key by its name in [`KEYS`], in any case.
pub fn key_code(name: &str) -> Option<u8> {
    let index = KEYS.iter().position(|key| key.eq_ignore_ascii_case(name))?;
    Some(index as u8 + 1)
}

impl Config {
    /// The machine NEMU provides to AM: 128 MiB of RAM, a serial line, a clock,
    /// a keyboard, and a screen of 400 by 300 pixels. The timer is an addition,
    /// so that programs can sleep; NEMU has nothing at its address.
    ///
    /// The frame buffer is ordinary RAM, so that a pixel can be traced back to
    /// the instruction that drew it.
    pub fn nemu() -> Self {
        let display = Display::new(WIDTH, HEIGHT, FRAME_BUFFER);
        Self {
            xlen: Xlen::Rv32,
            // The cores lack them, but a flat image does not tell what it has.
            compressed: true,
            ebreak: Ebreak::Halt,
            ram: vec![(RAM_BASE, 128 << 20), (FRAME_BUFFER, display.bytes())],
            devices: vec![
                (0x0200_0000, 0x1_0000, Device::Clint(Clint::default())),
                (0xa000_0048, 8, Device::Microseconds),
                (0xa000_0060, 4, Device::Keyboard(Default::default())),
                (0xa000_0100, 8, Device::Display(display)),
                (0xa000_03f8, 8, Device::Uart(Default::default())),
            ],
            ..Self::default()
        }
    }

    /// The system around the NPC core: 32 MiB of RAM, a serial line and a
    /// clock. The design's clock counts cycles, which AM takes for
    /// microseconds; here it counts microseconds.
    pub fn npc() -> Self {
        Self {
            xlen: Xlen::Rv32,
            // The cores lack them, but a flat image does not tell what it has.
            compressed: true,
            ebreak: Ebreak::Halt,
            ram: vec![(RAM_BASE, 32 << 20)],
            devices: vec![
                (0x0200_0000, 8, Device::Microseconds),
                (0x1000_0000, 8, Device::Uart(Default::default())),
            ],
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Access, AccessKind, Computer, Inspect, Observer, Stop,
        riscv::{Input, Machine},
    };

    /// Runs instructions on the NEMU machine and lists the accesses to devices.
    fn accesses(program: &[u32], inputs: &[Input]) -> (Machine, Vec<Access>) {
        #[derive(Default)]
        struct Log(Vec<Access>);
        impl Observer<Machine> for Log {
            fn access(&mut self, access: Access) {
                self.0.push(access);
            }
        }
        let mut machine = Machine::new(Config::nemu()).unwrap();
        let image: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
        assert!(machine.write(RAM_BASE, &image));
        assert!(inputs.iter().all(|&input| machine.send(input)));
        let mut log = Log::default();
        assert_eq!(machine.run_with(1000, &mut log), Stop::Halted(0));
        (machine, log.0)
    }

    #[test]
    fn key_codes_are_those_of_am() {
        for (name, code) in [("escape", 1), ("A", 43), ("SPACE", 70), ("PAGEDOWN", 82)] {
            assert_eq!(key_code(name), Some(code), "{name}");
        }
        assert_eq!(key_code("A key"), None);
    }

    #[test]
    fn keys_are_read_once_in_order() {
        let key = |code, down| Input::Key { code, down };
        let program = [
            0xa000_02b7, // lui t0, 0xa0000
            0x0602_d303, // lhu t1, 0x60(t0)
            0x0602_a303, // lw t1, 0x60(t0)
            0x0602_a303, // lw t1, 0x60(t0)
            0x0010_0073, // ebreak
        ];
        let (_, log) = accesses(&program, &[key(43, true), key(43, false)]);
        let values: Vec<_> = log.iter().map(|a| (a.kind, a.value)).collect();
        let read = |value| (AccessKind::DeviceLoad, value);
        assert_eq!(values, [read(0x8000 | 43), read(43), read(0)]);
    }

    #[test]
    fn a_picture_is_drawn_in_ram_and_reported() {
        let program = [
            0xa000_02b7, // lui t0, 0xa0000
            0x1022_d303, // lhu t1, 0x102(t0)
            0x1002_a303, // lw t1, 0x100(t0)
            0xa100_03b7, // lui t2, 0xa1000
            0x0063_a223, // sw t1, 4(t2)
            0x1002_a223, // sw zero, 0x104(t0)
            0x1062_a223, // sw t1, 0x104(t0)
            0x0010_0073, // ebreak
        ];
        let (machine, log) = accesses(&program, &[]);
        assert_eq!((log[0].value, log[1].value), (400, 400 << 16 | 300));
        assert_eq!(log[2].kind, AccessKind::Store);
        let screen = machine.screen().unwrap();
        assert_eq!((screen.width, screen.height, screen.frames), (400, 300, 1));
        assert_eq!(screen.pixels[..3], [0, 0x0090_012c, 0]);
    }

    #[test]
    fn the_clock_follows_the_steps() {
        let program = [
            0xa000_02b7, // lui t0, 0xa0000
            0x0640_0313, // li t1, 100
            0xfff3_0313, // addi t1, t1, -1
            0xfe03_1ee3, // bnez t1, .-4
            0x0482_a383, // lw t2, 0x48(t0)
            0x04c2_a383, // lw t2, 0x4c(t0)
            0x0010_0073, // ebreak
        ];
        let (_, log) = accesses(&program, &[]);
        // 202 steps at 100 million steps per second.
        assert_eq!((log[0].value, log[1].value), (2, 0));
    }
}
