//! Compares the disassembler with llvm-objdump.

use rvbranch::riscv::{Xlen, disassemble, inst::TABLE};
use std::process::Command;

const BASE: u64 = 0x8000_0000;

/// Encodings of every row with varied fields, then compressed ones.
fn encodings(xlen: Xlen) -> Vec<u32> {
    let mut seed = 0x1234_5678_9abc_def1u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 16) as u32
    };
    let mut all = vec![];
    for row in TABLE {
        if row.only.is_some_and(|only| only != xlen) {
            continue;
        }
        for i in 0..60 {
            let mut raw = random();
            // Aliases depend on fields that are zero.
            for (bit, field) in [(1, 0x1fu32 << 7), (2, 0x1f << 15), (4, 0xfff << 20)] {
                if i & bit != 0 {
                    raw &= !field;
                }
            }
            all.push(raw & !row.mask | row.bits);
        }
    }
    all.extend((0..=0xffff).filter(|raw| raw & 3 != 3));
    all
}

/// Both write some numbers in hexadecimal and others not, by different rules.
fn plain_numbers(text: &str) -> String {
    let numbers = text.split_inclusive([' ', '(', ')', ',']).map(|token| {
        let word = token.trim_end_matches([' ', '(', ')', ',']);
        match word
            .strip_prefix("0x")
            .map(|hex| u64::from_str_radix(hex, 16))
        {
            Some(Ok(number)) => token.replace(word, &number.to_string()),
            _ => token.into(),
        }
    });
    numbers.collect()
}

/// Differences that are choices rather than mistakes.
fn allowed(ours: &str, theirs: &str) -> bool {
    // Hints execute as the instructions we show.
    let hint = ["c.", "ntl.", "prefetch.", "lpad"];
    // Reserved fences execute as fences, by the ISA manual.
    let nothing = theirs == "<unknown>" && (ours.starts_with('.') || ours.starts_with("fence"));
    // Either side has names for CSRs that the other shows as numbers.
    let csr = |text: &str| {
        let (mnemonic, operands) = text.split_once(' ')?;
        let mut operands: Vec<_> = operands.split(", ").map(str::to_owned).collect();
        let at = usize::from(operands.len() == 3 || mnemonic == "csrr");
        let named = operands.remove(at).parse::<u16>().is_err();
        mnemonic
            .starts_with("csr")
            .then(|| (mnemonic.to_owned(), operands, named))
    };
    let csr = match (csr(&plain_numbers(ours)), csr(&plain_numbers(theirs))) {
        (Some(a), Some(b)) => (&a.0, &a.1) == (&b.0, &b.1) && a.2 != b.2,
        _ => false,
    };
    nothing || csr || hint.iter().any(|hint| theirs.starts_with(hint))
}

fn compare(xlen: Xlen) {
    let encodings = encodings(xlen);
    let dir = std::env::temp_dir().join(format!(
        "rvbranch-disassembly-{xlen:?}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let (source, object) = (dir.join("a.s"), dir.join("a.o"));
    let mut text = String::new();
    for raw in &encodings {
        let len = if raw & 3 == 3 { 4 } else { 2 };
        text += &format!(".insn {len}, {raw:#x}\n");
    }
    std::fs::write(&source, text).unwrap();
    let (target, march) = match xlen {
        Xlen::Rv32 => ("riscv32", "rv32imafdc_zicsr_zifencei"),
        Xlen::Rv64 => ("riscv64", "rv64imafdc_zicsr_zifencei"),
    };
    let run = |command: &mut Command| {
        let output = command.output().expect("LLVM is installed");
        assert!(output.status.success(), "{command:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    run(Command::new("clang")
        // A compiler cache would only fill up with these.
        .env("CCACHE_DISABLE", "1")
        .args([
            &format!("--target={target}"),
            &format!("-march={march}"),
            "-c",
        ])
        .arg(&source)
        .arg("-o")
        .arg(&object));
    let listing = run(Command::new("llvm-objdump")
        .args([
            "-d",
            "--no-print-imm-hex",
            "--no-show-raw-insn",
            "--no-leading-headers",
        ])
        .arg(format!("--adjust-vma={BASE:#x}"))
        .arg(&object));
    std::fs::remove_dir_all(&dir).unwrap();

    let mut lines = listing.lines().filter_map(|line| {
        let (addr, text) = line.trim_start().split_once(':')?;
        Some((u64::from_str_radix(addr, 16).ok()?, text))
    });
    let mut wrong = vec![];
    let mut pc = BASE;
    for &raw in &encodings {
        let (addr, theirs) = lines.next().expect("one line for each instruction");
        assert_eq!(addr, pc, "the listing lost its alignment");
        // Symbolic addresses in angle brackets follow the numbers.
        let theirs = theirs.trim().replace('\t', " ");
        let theirs = theirs.split_once(" <").map_or(&*theirs, |(text, _)| text);
        let ours = disassemble(raw, pc, xlen, |_| None).to_string();
        if plain_numbers(&ours) != plain_numbers(theirs) && !allowed(&ours, theirs) {
            wrong.push(format!("{raw:#010x}: {ours:40} {theirs}"));
        }
        pc += if raw & 3 == 3 { 4 } else { 2 };
    }
    let shown = wrong
        .iter()
        .take(40)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(wrong.is_empty(), "{} differ:\n{shown}", wrong.len());
}

#[test]
#[ignore = "needs clang and llvm-objdump"]
fn rv32_agrees_with_llvm() {
    compare(Xlen::Rv32);
}

#[test]
#[ignore = "needs clang and llvm-objdump"]
fn rv64_agrees_with_llvm() {
    compare(Xlen::Rv64);
}
