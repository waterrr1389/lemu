//! Files that are programs, and files that only look like it.
#![allow(clippy::single_range_in_vec_init)]

use lemu::{
    Computer, Execution, InstructionSet, Program, Saved, Source, Stop, Symbol, SymbolKind, Turns,
    riscv::{BuiltFor, Config, Ebreak, Machine, RAM_BASE, Xlen},
};

const CODE: [u32; 2] = [
    0x0000_0513, // li a0, 0
    0x0010_0073, // ebreak
];
/// Where the program is linked, unlike where it is loaded.
const LINKED: u64 = 0x5000;
const LOADED: u64 = RAM_BASE + 4096;

fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn put(file: &mut [u8], at: usize, value: u32) {
    file[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// An ELF file and where its parts are.
#[derive(Clone)]
struct File {
    bytes: Vec<u8>,
    wide: bool,
    program_header: usize,
    sections: usize,
    /// The second symbol, `main`.
    symbol: usize,
}

/// One segment of two instructions followed by eight zero bytes, loaded one
/// page into RAM and entered at its second instruction. The names hold an
/// empty one, a function, an unterminated one.
fn executable(wide: bool) -> File {
    let sizes = if wide {
        [64, 56, 64, 24]
    } else {
        [52, 32, 40, 16]
    };
    let [header, program_size, section_size, symbol_size] = sizes;
    let program_header = header;
    let sections = program_header + program_size;
    let code = sections + 4 * section_size;
    let symbols = code + 8;
    let names = symbols + 2 * symbol_size;

    let mut bytes = b"\x7fELF".to_vec();
    bytes.extend([1 + u8::from(wide), 1, 1]);
    bytes.resize(16, 0);
    // Fields as wide as an address, and words.
    let n = |file: &mut Vec<u8>, value: usize| {
        let width = if wide { 8 } else { 4 };
        file.extend_from_slice(&(value as u64).to_le_bytes()[..width]);
    };
    let w = |file: &mut Vec<u8>, value: u32| file.extend(value.to_le_bytes());
    w(&mut bytes, 2 | 243 << 16);
    w(&mut bytes, 1);
    n(&mut bytes, LINKED as usize + 4);
    n(&mut bytes, program_header);
    n(&mut bytes, sections);
    w(&mut bytes, 0);
    for value in [header, program_size, 1, section_size, 4, 0] {
        bytes.extend((value as u16).to_le_bytes());
    }

    w(&mut bytes, 1);
    if wide {
        w(&mut bytes, 5);
    }
    for value in [code, LINKED as usize, LOADED as usize, 8, 16] {
        n(&mut bytes, value);
    }
    if !wide {
        w(&mut bytes, 5);
    }
    n(&mut bytes, 4);

    bytes.resize(sections + section_size, 0);
    for (kind, flags, addr, offset, size, link) in [
        (1, 6, LINKED as usize, code, 8, 0),
        (2, 0, 0, symbols, 2 * symbol_size, 3),
        (3, 0, 0, names, 9, 0),
    ] {
        w(&mut bytes, 0);
        w(&mut bytes, kind);
        for value in [flags, addr, offset, size] {
            n(&mut bytes, value);
        }
        w(&mut bytes, link);
        w(&mut bytes, 0);
        n(&mut bytes, 0);
        n(&mut bytes, 0);
    }
    bytes.extend(words(&CODE));
    bytes.resize(symbols + symbol_size, 0);
    let info = 0x12 | 1 << 16;
    w(&mut bytes, 1);
    if wide {
        // Type and section come before the address here.
        w(&mut bytes, info);
    }
    n(&mut bytes, LINKED as usize + 4);
    n(&mut bytes, 4);
    if !wide {
        w(&mut bytes, info);
    }
    bytes.extend(b"\0main\0bad");
    File {
        bytes,
        wide,
        program_header,
        sections,
        symbol: symbols + symbol_size,
    }
}

impl File {
    /// Overwrites a field, given its place in each class.
    fn set(&mut self, at: (usize, usize), value: u64) {
        let (at, width) = if self.wide { (at.1, 8) } else { (at.0, 4) };
        self.bytes[at..at + width].copy_from_slice(&value.to_le_bytes()[..width]);
    }

    fn section(&self, index: usize, field: (usize, usize)) -> (usize, usize) {
        let at = |size| self.sections + index * size;
        (at(40) + field.0, at(64) + field.1)
    }

    fn error(&self) -> String {
        let machine = Program::load("x", &self.bytes).and_then(|p| p.machine());
        machine.err().expect("the file is refused")
    }
}

/// A machine for programs that end with EBREAK.
fn ending(program: &Program) -> Config {
    Config {
        ebreak: Ebreak::Halt,
        ..program.config()
    }
}

#[test]
fn segments_load_at_their_physical_address() {
    for wide in [false, true] {
        let file = executable(wide);
        let program = Program::load("x", &file.bytes).unwrap();
        let mut machine = program.machine_with(ending(&program)).unwrap();
        // The entry is given as a linked address.
        assert_eq!(machine.pc(), LOADED + 4);
        let mut bytes = [0; 16];
        assert!(machine.read(LOADED, &mut bytes));
        assert_eq!(bytes[..8], words(&CODE));
        assert_eq!(bytes[8..], [0; 8]);
        assert_eq!(machine.run(9), Stop::Halted(0));

        let xlen = if wide { Xlen::Rv64 } else { Xlen::Rv32 };
        assert_eq!((machine.xlen(), program.config().compressed), (xlen, false));
        let built_for = BuiltFor {
            xlen,
            compressed: false,
            float: false,
        };
        let told = InstructionSet::Riscv(Some(built_for));
        assert_eq!(program.instruction_set(), told);
        assert_eq!(program.symbols.code(), [LINKED..LINKED + 8]);
        let main = program.symbols.find("main").unwrap();
        let Symbol { addr, size, .. } = *main;
        assert_eq!((addr, size), (LINKED + 4, 4));
        assert_eq!(program.symbols.functions().count(), 1);
    }
}

#[test]
fn the_machine_can_be_chosen_against_the_file() {
    let mut file = executable(false);
    put(&mut file.bytes, 36, 1);
    let program = Program::load("x", &file.bytes).unwrap();
    assert!(program.config().compressed);
    let config = Config {
        xlen: Xlen::Rv64,
        ..program.config()
    };
    assert_eq!(program.machine_with(config).unwrap().xlen(), Xlen::Rv64);
}

#[test]
fn an_entry_outside_the_linked_addresses_is_physical() {
    let mut file = executable(false);
    file.set((24, 24), LOADED);
    let program = Program::load("x", &file.bytes).unwrap();
    assert_eq!(program.machine().unwrap().pc(), LOADED);
}

#[test]
fn a_file_without_sections_falls_back_to_executable_segments() {
    for wide in [false, true] {
        let mut file = executable(wide);
        file.bytes[if wide { 60 } else { 48 }] = 0;
        let symbols = Program::load("x", &file.bytes).unwrap().symbols;
        assert_eq!(symbols.code(), [LINKED..LINKED + 16]);
        assert_eq!(symbols.label(LINKED + 4), None);
    }
}

#[test]
fn claimed_code_is_limited_to_what_is_loaded_and_listed_once() {
    let mut file = executable(false);
    let (kind, _) = file.section(2, (4, 4));
    put(&mut file.bytes, kind, 1);
    // Sections 1 to 3 become code: all addresses, a part of the segment, and
    // addresses below it.
    for (i, addr, size) in [(1, 0, 0xffff_0000), (2, 0x5004, 4), (3, 0x1000, 0x1000)] {
        for (field, value) in [((8, 8), 6), ((12, 16), addr), ((20, 32), size)] {
            file.set(file.section(i, field), value);
        }
    }
    let program = Program::load("x", &file.bytes).unwrap();
    assert_eq!(program.symbols.code(), [LINKED..LINKED + 16]);
}

#[test]
fn unusable_files_are_refused_with_the_reason() {
    assert!(Program::load("x", &[]).unwrap_err().contains("empty"));
    let large = Program::load("x", &vec![1; (128 << 20) + 1]).unwrap();
    assert!(large.machine().err().unwrap().contains("outside RAM"));

    for wide in [false, true] {
        let file = executable(wide);
        let ph = file.program_header;
        let word = |at: usize, value: u32, reason: &str| {
            let mut file = file.clone();
            put(&mut file.bytes, at, value);
            assert!(file.error().contains(reason), "{}", file.error());
        };
        let native = |at: (usize, usize), value: u64, reason: &str| {
            let mut file = file.clone();
            file.set(at, value);
            assert!(file.error().contains(reason), "{}", file.error());
        };
        word(4, 0x0001_0103, "class 3");
        word(4, 0x0001_0201, "big-endian");
        word(
            16,
            2 | 62 << 16,
            "not a program for RISC-V or AArch64 (ELF machine 62)",
        );
        // AArch64, whose programs with addresses of 32 bits have an ABI of their own.
        let refused = if wide { "not for RISC-V" } else { "ILP32" };
        word(16, 2 | 183 << 16, refused);
        word(16, 3 | 243 << 16, "position-independent");
        native((24, 24), LOADED + 2, "entry point");
        native((24, 24), 0, "entry point");
        word(ph, 0, "nothing to load");
        let physical = (ph + 12, ph + 24);
        native(physical, 0x1000, "outside RAM");
        native(physical, RAM_BASE + (128 << 20) - 8, "outside RAM");
        if wide {
            native(physical, u64::MAX - 7, "wraps around");
        }
        // More bytes in the file than in memory, and past the end of the file.
        native((ph + 16, ph + 32), 17, "larger");
        native((ph + 4, ph + 8), u64::MAX, "truncated");
        native((28, 32), u64::MAX, "truncated");
        native((32, 40), u64::MAX, "truncated");
        // The symbol table's link to its names, and an entry size of 33 bytes.
        let (link32, link64) = file.section(2, (24, 40));
        word(if wide { link64 } else { link32 }, 9, "string table");
        let entry_size = if wide { 52 } else { 40 };
        word(entry_size, 64 | 33 << 16, "33 bytes");
    }
}

#[test]
fn unusable_symbols_are_skipped() {
    // Out of bounds, unterminated, empty; then undefined, and a section.
    let info = 0x12 | 1 << 16;
    for wide in [false, true] {
        for (name, info) in [
            (u32::MAX, info),
            (6, info),
            (0, info),
            (1, 0x12),
            (1, 3 | 1 << 16),
        ] {
            let mut file = executable(wide);
            let symbol = file.symbol;
            put(&mut file.bytes, symbol, name);
            put(&mut file.bytes, symbol + if wide { 4 } else { 12 }, info);
            let symbols = Program::load("x", &file.bytes).unwrap().symbols;
            assert_eq!(symbols.label(LINKED + 4), None);
            assert_eq!(symbols.find("main"), None);
        }
        let program = Program::load("x", &executable(wide).bytes).unwrap();
        let main = program.symbols.function_at(LINKED + 4).unwrap();
        assert_eq!((&*main.name, main.kind), ("main", SymbolKind::Function));
    }
}

#[test]
fn damaged_files_never_panic() {
    let load = |bytes: &[u8]| Program::load("x", bytes).and_then(|p| p.machine());
    for wide in [false, true] {
        let file = executable(wide).bytes;
        for len in 0..file.len() {
            assert!(load(&file[..len]).is_err() || len < 4, "{len}");
        }
        for at in 0..file.len() {
            for value in [0, 1, 0x7f, 0x80, 0xff] {
                let mut damaged = file.clone();
                damaged[at] = value;
                let _ = load(&damaged);
            }
            for width in [4, 8] {
                for value in [u64::MAX, u64::MAX - 3, 1 << 31, 1 << 63] {
                    let mut damaged = file.clone();
                    if let Some(field) = damaged.get_mut(at..at + width) {
                        field.copy_from_slice(&value.to_le_bytes()[..width]);
                        let _ = load(&damaged);
                    }
                }
            }
        }
    }
}

#[test]
fn a_saved_execution_is_no_program() {
    let source = Source {
        name: "x".into(),
        file: words(&CODE),
        board: "basic".into(),
        rv64: false,
        memory: None,
        disk: None,
        initrd: None,
        arguments: None,
        harts: 2,
        turns: Turns::default(),
    };
    let run = Execution::new(source.machine::<Machine>().unwrap().1);
    let saved = Saved::new(source, &run, 0).to_bytes();
    let refused = Program::load("x", &saved).err().unwrap();
    assert!(refused.contains("saved execution"), "{refused}");
}

#[test]
fn other_files_are_flat_images() {
    let program = Program::load("x", &words(&CODE)).unwrap();
    // Such a file tells nothing about the hart.
    assert_eq!(program.instruction_set(), InstructionSet::Riscv(None));
    let mut machine = program.machine_with(ending(&program)).unwrap();
    assert_eq!(machine.pc(), RAM_BASE);
    assert_eq!(machine.run(9), Stop::Halted(0));
    let elsewhere = Program::flat("x", &words(&CODE), RAM_BASE + 64).unwrap();
    assert_eq!(elsewhere.machine().unwrap().pc(), RAM_BASE + 64);
}
