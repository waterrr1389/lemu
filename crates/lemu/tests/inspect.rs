//! What a machine tells those who show it without knowing its instruction set.

use lemu::{Asm, Boot, Inspect, Program, Source, Turns, aarch64, riscv};

const CALLS: &[u8] = include_bytes!("aarch64-programs/calls.elf");
const SYSTEM: &[u8] = include_bytes!("../../../web/programs/system-nemu.elf");

fn boot<C: Boot>(name: &str, file: &[u8], board: &str) -> (Program, C) {
    let source = Source {
        name: name.into(),
        file: file.to_vec(),
        board: board.into(),
        rv64: false,
        memory: None,
        disk: None,
        initrd: None,
        arguments: None,
        harts: 1,
        turns: Turns::default(),
    };
    source.machine().unwrap()
}

/// Every instruction in the code of a program: its address, its bytes and what
/// the machine says it is, with the names of the program for where it goes.
fn instructions<C: Inspect>(program: &Program, machine: &C) -> Vec<(u64, u32, Asm)> {
    let mut found = vec![];
    for code in program.symbols.code() {
        let mut addr = code.start;
        while addr < code.end {
            let mut bytes = [0; 4];
            assert!(machine.read(addr, &mut bytes[..2]));
            let len = machine.instruction_len(u16::from_le_bytes([bytes[0], bytes[1]]));
            assert!(machine.read(addr, &mut bytes[..len.into()]));
            let raw = u32::from_le_bytes(bytes);
            let asm = machine.disassemble(raw, addr, |to| program.symbols.label(to));
            found.push((addr, raw, asm));
            addr += u64::from(len);
        }
    }
    found
}

fn joined(asm: &Asm) -> String {
    if asm.operands.is_empty() {
        asm.mnemonic.clone()
    } else {
        format!("{} {}", asm.mnemonic, asm.operands)
    }
}

#[test]
fn the_parts_of_an_aarch64_instruction_make_its_text() {
    let (program, machine) = boot::<aarch64::Machine>("calls.elf", CALLS, "virt");
    let instructions = instructions(&program, &machine);
    assert!(instructions.len() > 100);
    for (addr, raw, asm) in &instructions {
        let label = |to| program.symbols.label(to);
        let text = aarch64::disassemble(*raw, *addr, label).to_string();
        assert_eq!(joined(asm), text, "{addr:#x}");
        assert!(!asm.mnemonic.is_empty() && !asm.mnemonic.contains(' '));
    }

    let addr = |name: &str| program.symbols.find(name).unwrap().addr;
    let handler = program.symbols.find("handle_exception").unwrap();
    let within = handler.addr..handler.addr + handler.size;
    let calls: Vec<_> = instructions
        .iter()
        .filter(|(at, _, asm)| within.contains(at) && asm.mnemonic == "bl")
        .map(|(_, _, asm)| (asm.operands.as_str(), asm.target))
        .collect();
    assert_eq!(
        calls,
        [("add", Some(addr("add"))), ("finish", Some(addr("finish")))]
    );
    // Only an instruction that goes somewhere has a destination.
    let targets = |mnemonic: &str| {
        let mut named = instructions
            .iter()
            .filter(|(.., asm)| asm.mnemonic == mnemonic);
        named.next().map(|(.., asm)| asm.target.is_some())
    };
    assert_eq!(targets("ret"), Some(false));
    assert_eq!(targets("adrp"), Some(false));
    assert_eq!(targets("b"), Some(true));
}

#[test]
fn the_parts_of_a_riscv_instruction_make_its_text() {
    let (program, machine) = boot::<riscv::Machine>("system-nemu.elf", SYSTEM, "nemu");
    let instructions = instructions(&program, &machine);
    assert!(instructions.len() > 100);
    let mut lengths = [0; 5];
    for (addr, raw, asm) in &instructions {
        let label = |to| program.symbols.label(to);
        let whole = riscv::disassemble(*raw, *addr, machine.xlen(), label);
        assert_eq!(joined(asm), whole.to_string(), "{addr:#x}");
        assert_eq!(*asm, whole);
        lengths[usize::from(machine.instruction_len(*raw as u16))] += 1;
    }
    assert!(lengths[4] > 0);
    let jumps = instructions
        .iter()
        .filter(|(.., asm)| asm.mnemonic == "jal");
    let named: Vec<_> = jumps.filter_map(|(.., asm)| asm.target).collect();
    assert!(named.contains(&program.symbols.find("main").unwrap().addr));
}

#[test]
fn a_machine_names_the_register_that_is_always_zero_and_its_memory() {
    let (_, riscv) = boot::<riscv::Machine>("system-nemu.elf", SYSTEM, "nemu");
    let (_, aarch64) = boot::<aarch64::Machine>("calls.elf", CALLS, "virt");
    assert_eq!(riscv.zero_register(), Some(0));
    assert_eq!(aarch64.zero_register(), None);
    let memory = |ranges: Vec<std::ops::Range<u64>>| ranges[0].start;
    assert_eq!(memory(Inspect::memory(&riscv).collect()), 0x8000_0000);
    assert_eq!(memory(Inspect::memory(&aarch64).collect()), 0x4000_0000);
    assert!(riscv.disk().is_none() && aarch64.disk().is_none());
}
