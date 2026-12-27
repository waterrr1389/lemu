use rvbranch::{
    BASE, Machine,
    elf::{Elf, SymbolKind},
};

const CODE: [u32; 2] = [
    0x0000_0513, // li a0, 0
    0x0010_0073, // ebreak
];
const PROGRAM_HEADER: usize = 52;
const SECTIONS: usize = 52 + 32;
const SYMBOL: usize = SECTIONS + 4 * 40 + 8;

fn put(file: &mut [u8], at: usize, value: u32) {
    file[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// One segment of two instructions followed by eight zero bytes, loaded one
/// page into RAM and entered at its second instruction. The names hold an
/// empty one, a function, an unterminated one.
fn executable() -> Vec<u8> {
    let addr = BASE + 4096;
    let code = (SECTIONS + 4 * 40) as u32;
    let names = SYMBOL as u32 + 32;
    let mut file = b"\x7fELF\x01\x01\x01".to_vec();
    file.resize(16, 0);
    file.extend(words(&[2 | 243 << 16, 1, addr + 4]));
    file.extend(words(&[PROGRAM_HEADER as u32, SECTIONS as u32, 0]));
    file.extend(words(&[52 | 32 << 16, 1 | 40 << 16, 4]));
    file.extend(words(&[1, code, 0x5000, addr, 8, 16, 5, 4]));
    file.extend(words(&[0; 10]));
    file.extend(words(&[0, 1, 6, 0x5000, code, 8, 0, 0, 4, 0]));
    file.extend(words(&[0, 2, 0, 0, SYMBOL as u32, 32, 3, 0, 4, 16]));
    file.extend(words(&[0, 3, 0, 0, names, 9, 0, 0, 1, 0]));
    file.extend(words(&CODE));
    file.extend(words(&[0; 4]));
    file.extend(words(&[1, 0x5004, 4, 0x12 | 1 << 16]));
    file.extend(b"\0main\0bad");
    file
}

fn error(file: &[u8]) -> String {
    Machine::load(file).err().expect("the file is refused")
}

#[test]
fn segments_load_at_their_physical_address() {
    let file = executable();
    let mut vm = Machine::load(&file).unwrap();
    assert_eq!(vm.pc(), BASE + 4100);
    let mut bytes = [0; 16];
    vm.read(BASE + 4096, &mut bytes).unwrap();
    assert_eq!(bytes[..8], words(&CODE));
    assert_eq!(bytes[8..], [0; 8]);
    vm.run(1).unwrap();
    assert!(vm.halted());

    let elf = Elf::parse(&file).unwrap();
    assert_eq!((elf.code.len(), elf.code[0].clone()), (1, 0x5000..0x5008));
    let [main] = &elf.symbols[..] else {
        panic!("{:?}", elf.symbols);
    };
    assert_eq!((main.name, main.addr, main.size), ("main", 0x5004, 4));
    assert_eq!(main.kind, SymbolKind::Function);
}

#[test]
fn a_file_without_sections_falls_back_to_executable_segments() {
    let mut file = executable();
    file[48] = 0;
    let elf = Elf::parse(&file).unwrap();
    assert_eq!((elf.code.len(), elf.code[0].clone()), (1, 0x5000..0x5010));
    assert!(elf.symbols.is_empty());
}

#[test]
fn unusable_files_are_refused_with_the_reason() {
    let changed = |at: usize, value: u32| {
        let mut file = executable();
        put(&mut file, at, value);
        error(&file)
    };
    assert!(error(&[]).contains("empty"));
    assert!(changed(4, 0x0001_0102).contains("64-bit"));
    assert!(changed(4, 0x0001_0201).contains("big-endian"));
    assert!(changed(16, 2 | 62 << 16).contains("not a RISC-V"));
    assert!(changed(16, 3 | 243 << 16).contains("position-independent"));
    assert!(changed(36, 1).contains("compressed"));
    assert!(changed(24, BASE + 2).contains("entry point"));
    assert!(changed(24, 0).contains("entry point"));
    assert!(changed(PROGRAM_HEADER, 0).contains("nothing to load"));
    let physical = PROGRAM_HEADER + 12;
    assert!(changed(physical, 0x1000).contains("outside RAM"));
    assert!(changed(physical, BASE + (32 << 20) - 8).contains("outside RAM"));
    assert!(changed(physical, u32::MAX - 7).contains("wraps around"));
    // More bytes in the file than in memory, and past the end of the file.
    assert!(changed(PROGRAM_HEADER + 16, 17).contains("larger"));
    assert!(changed(PROGRAM_HEADER + 4, u32::MAX).contains("truncated"));
    assert!(changed(28, u32::MAX).contains("truncated"));
    assert!(changed(32, u32::MAX).contains("truncated"));
    // The symbol table's link to its names, and an entry size of 33 bytes.
    assert!(changed(SECTIONS + 80 + 24, 9).contains("string table"));
    assert!(changed(40, 52 | 33 << 16).contains("33 bytes"));
}

#[test]
fn unusable_symbols_are_skipped() {
    // Out of bounds, unterminated, empty; then undefined, and a section.
    let info = 0x12 | 1 << 16;
    for (name, info) in [
        (u32::MAX, info),
        (6, info),
        (0, info),
        (1, 0x12),
        (1, 3 | 1 << 16),
    ] {
        let mut file = executable();
        put(&mut file, SYMBOL + 16, name);
        put(&mut file, SYMBOL + 28, info);
        assert_eq!(Elf::parse(&file).unwrap().symbols, []);
    }
}

#[test]
fn damaged_files_never_panic() {
    let file = executable();
    for len in 0..file.len() {
        assert!(Machine::load(&file[..len]).is_err() || len < 4, "{len}");
    }
    for at in 0..file.len() {
        for value in [0, 1, 0x7f, 0x80, 0xff] {
            let mut damaged = file.clone();
            damaged[at] = value;
            let _ = Machine::load(&damaged);
        }
        if at + 4 <= file.len() {
            for value in [u32::MAX, u32::MAX - 3, 1 << 31] {
                let mut damaged = file.clone();
                put(&mut damaged, at, value);
                let _ = Machine::load(&damaged);
            }
        }
    }
}

#[test]
fn other_files_are_flat_images() {
    let mut vm = Machine::load(&words(&CODE)).unwrap();
    assert_eq!(vm.pc(), BASE);
    vm.run(2).unwrap();
    assert!(vm.halted());
}
