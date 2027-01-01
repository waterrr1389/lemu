//! The AArch64 machine with its board: devices, calls to the firmware and to a
//! debugger, and what a program finds at its start.

use lemu::{
    AccessKind, Computer, Derivation, Edit, Execution, Inspect, InstructionSet, Location, Program,
    STEPS_PER_TICK, Saved, Source, Step, Stop, Symbols, Trace, Turns, Wait,
    aarch64::{Board, Config, Device, Input, Machine, RAM_BASE},
};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
};

const PROGRAMS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/aarch64-programs");
/// How many cores each program needs, and its exit code. What it prints is given in
/// `NAME.txt`. All of it is what QEMU does.
const EXPECTED: [(&str, u8, u64); 13] = [
    ("serial", 1, 0),
    ("calls", 1, 31),
    ("exceptions", 1, 7),
    ("psci", 1, 0),
    ("semihosting", 1, 42),
    ("spaces", 1, 0),
    ("reset", 1, 0),
    ("interrupts", 1, 0),
    ("cores", 3, 0),
    ("checksum", 1, 0),
    ("doubles", 1, 0),
    ("numeric", 1, 0),
    ("copy", 1, 0),
];

/// The program that is started as a kernel, and what it is given.
const KERNEL: &str = "image.bin";
const INITRD: &str = "a text from the RAM disk\nand its last line\n";
const ARGUMENTS: &str = "console=ttyAMA0 name=\"two words\"";

fn file(name: &str) -> PathBuf {
    PathBuf::from(format!("{PROGRAMS}/{name}"))
}

fn program(name: &str) -> Program {
    let file = std::fs::read(file(&format!("{name}.elf"))).unwrap();
    Program::load(name, &file).unwrap()
}

fn printed(name: &str) -> String {
    std::fs::read_to_string(file(&format!("{name}.txt"))).unwrap()
}

fn virt(name: &str) -> Machine {
    Machine::with_program(Config::virt(), &program(name)).unwrap()
}

#[test]
fn programs_print_and_end_as_they_should() {
    for (name, harts, code) in EXPECTED {
        let config = Config {
            harts,
            ..Config::virt()
        };
        let mut machine = Machine::with_program(config, &program(name)).unwrap();
        assert_eq!(machine.run(1_000_000), Stop::Halted(code), "{name}");
        let output = String::from_utf8(machine.take_output()).unwrap();
        assert_eq!(output, printed(name), "{name}");
    }
    let mut machine = virt("echo");
    assert_eq!(machine.run(1000), Stop::Limit);
    for byte in *b"hello, you." {
        assert!(machine.send(Input::Serial(byte)));
    }
    assert_eq!(machine.run(1000), Stop::Halted(10));
    assert_eq!(machine.take_output(), b"HELLO, YOU");
}

#[test]
fn a_kernel_finds_what_its_boot_loader_passed_on() {
    let source = Source {
        initrd: Some(INITRD.into()),
        arguments: Some(ARGUMENTS.into()),
        ..source(std::fs::read(file(KERNEL)).unwrap())
    };
    let (program, mut machine) = source.machine::<Machine>().unwrap();
    let segment = &program.segments[0];
    assert!(segment.size > segment.data.len() as u64, "there is a .bss");
    assert_eq!(machine.run(1_000_000), Stop::Halted(0));
    let output = String::from_utf8(machine.take_output()).unwrap();
    assert_eq!(output, printed("image"));
}

#[test]
fn cores_do_the_same_whatever_their_turns_are() {
    let program = program("cores");
    for (mean, seed) in [
        (1, None),
        (2, Some(1)),
        (7, None),
        (20, Some(2)),
        (5000, None),
    ] {
        let config = Config {
            harts: 3,
            turns: Turns { mean, seed },
            ..Config::virt()
        };
        let mut machine = Machine::with_program(config, &program).unwrap();
        let stop = machine.run(3_000_000);
        assert_eq!(stop, Stop::Halted(0), "turns of {mean}");
        let output = String::from_utf8(machine.take_output()).unwrap();
        assert_eq!(output, printed("cores"), "turns of {mean}");
    }
}

/// The console of the debugger is not the serial line in QEMU, but both go to the
/// same place here.
#[test]
#[ignore = "needs QEMU"]
fn qemu_prints_and_ends_the_same() {
    let run = |name: &str, kernel: &str, options: &[&str], input: &str| {
        let log = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.log"));
        let output = std::fs::File::create(&log).unwrap();
        let mut qemu = Command::new("qemu-system-aarch64")
            .args(["-M", "virt", "-cpu", "cortex-a57", "-semihosting"])
            .args(options)
            .args(["-display", "none", "-serial", "stdio", "-monitor", "none"])
            .args(["-nic", "none", "-no-reboot", "-kernel"])
            .arg(file(kernel))
            .stdin(Stdio::piped())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .expect("QEMU is installed");
        let mut stdin = qemu.stdin.take().unwrap();
        std::io::Write::write_all(&mut stdin, input.as_bytes()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let status = loop {
            match qemu.try_wait().unwrap() {
                Some(status) => break status,
                None if std::time::Instant::now() > deadline => {
                    qemu.kill().unwrap();
                    qemu.wait().unwrap();
                    panic!("QEMU does not end {name}");
                }
                None => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        };
        (std::fs::read_to_string(log).unwrap(), status.code())
    };
    for (name, harts, code) in EXPECTED {
        let expected = (printed(name), Some(code as i32));
        let (elf, harts) = (format!("{name}.elf"), harts.to_string());
        assert_eq!(run(name, &elf, &["-smp", &harts], ""), expected, "{name}");
    }
    let echo = ("HELLO, YOU".into(), Some(10));
    assert_eq!(run("echo", "echo.elf", &[], "hello, you."), echo);

    let initrd = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("image.initrd");
    std::fs::write(&initrd, INITRD).unwrap();
    let initrd = initrd.to_str().unwrap();
    let options = ["-m", "128M", "-initrd", initrd, "-append", ARGUMENTS];
    let kernel = (printed("image"), Some(0));
    assert_eq!(run("image", KERNEL, &options, ""), kernel);
}

// An address of a device that the outside models, and one of it that is next to
// RAM.
const OUTSIDE: u64 = 0x1000_0000;
const EDGE: u64 = RAM_BASE - 8;
const VECTORS: u64 = RAM_BASE + 0x800;

/// A machine with these instructions at the start of RAM and external devices.
fn machine(program: &[u32]) -> Machine {
    let config = Config {
        ram: vec![(RAM_BASE, 0x2000)],
        devices: vec![
            (OUTSIDE, 0x100, Device::External),
            (EDGE, 8, Device::External),
        ],
        ..Config::default()
    };
    let mut machine = Machine::new(config).unwrap();
    let image: Vec<u8> = program.iter().flat_map(|raw| raw.to_le_bytes()).collect();
    assert!(machine.write(RAM_BASE, &image));
    machine.set_register(1, OUTSIDE);
    machine
}

fn control(machine: &Machine, name: &str) -> u64 {
    let controls = machine.controls();
    let (number, _) = controls.iter().find(|control| control.1 == name).unwrap();
    machine.control(*number).unwrap()
}

fn set_vectors(machine: &mut Machine) {
    let controls = machine.controls();
    let vectors = controls.iter().find(|control| control.1 == "vbar_el1");
    assert!(machine.set_control(vectors.unwrap().0, VECTORS));
}

const LDR: u32 = 0xb940_0020; // ldr w0, [x1]
const STR: u32 = 0xb900_0020; // str w0, [x1]
const LDP: u32 = 0xa940_0c22; // ldp x2, x3, [x1]
const STP: u32 = 0xa900_0c22; // stp x2, x3, [x1]

const LDR_Q: u32 = 0x3dc0_0020; // ldr q0, [x1]

/// Lets `CPACR_EL1` allow floating point and vectors.
fn allow_vectors(machine: &mut Machine) {
    const CPACR: u16 = 0xc082;
    assert!(machine.set_control(CPACR, 0b11 << 20));
}

/// A machine that stops as it was, whatever the reason.
#[track_caller]
fn assert_stops(machine: &mut Machine, stop: Stop<lemu::aarch64::Exception>) {
    let before = machine.clone();
    assert_eq!(machine.run(10), stop);
    assert!(*machine == before);
}

#[test]
fn a_load_waits_for_an_answer_from_outside() {
    let waits = |addr, size| Stop::Waiting(Wait::Answer { addr, size });
    let mut one = machine(&[LDR, STR]);
    assert_stops(&mut one, waits(OUTSIDE, 4));
    assert!(one.send(Input::Answer(0x12_3456_789a)));
    let step = Step::take(&mut one).unwrap();
    assert_eq!(one.register(0), 0x3456_789a);
    assert_eq!(step.accesses[0].kind, AccessKind::Input);
    // An answer that nobody has asked for stays for the next load.
    assert!(one.send(Input::Answer(1)));
    let step = Step::take(&mut one).unwrap();
    assert_eq!(step.accesses[0].kind, AccessKind::DeviceStore);
    assert_eq!(step.accesses[0].value, 0x3456_789a);

    // A pair takes both of its answers, or none.
    let mut pair = machine(&[LDP]);
    assert_stops(&mut pair, waits(OUTSIDE, 8));
    assert!(pair.send(Input::Answer(7)));
    assert_stops(&mut pair, waits(OUTSIDE + 8, 8));
    assert!(pair.send(Input::Answer(8)));
    pair.step().unwrap();
    assert_eq!((pair.register(2), pair.register(3)), (7, 8));

    // A Q register is two numbers.
    let mut vector = machine(&[LDR_Q]);
    allow_vectors(&mut vector);
    assert_stops(&mut vector, waits(OUTSIDE, 8));
    assert!(vector.send(Input::Answer(7)));
    assert_stops(&mut vector, waits(OUTSIDE + 8, 8));
    assert!(vector.send(Input::Answer(8)));
    vector.step().unwrap();
    assert_eq!((vector.register(32), vector.register(33)), (7, 8));

    // A structure is as many numbers as it has elements.
    let mut lanes = machine(&[0x0d60_9020]); // ld2 {v0.s-v1.s}[1], [x1]
    allow_vectors(&mut lanes);
    assert_stops(&mut lanes, waits(OUTSIDE, 4));
    assert!(lanes.send(Input::Answer(7)));
    assert_stops(&mut lanes, waits(OUTSIDE + 4, 4));
    assert!(lanes.send(Input::Answer(8)));
    lanes.step().unwrap();
    let halves = [32, 33, 34, 35].map(|index| lanes.register(index));
    assert_eq!(halves, [7 << 32, 0, 8 << 32, 0]);

    // Half of it can be in RAM.
    let mut half = machine(&[LDP]);
    half.set_register(1, EDGE);
    assert_stops(&mut half, waits(EDGE, 8));
    assert!(half.send(Input::Answer(7)));
    half.step().unwrap();
    let first = u64::from(LDP);
    assert_eq!((half.register(2), half.register(3)), (7, first));
}

#[test]
fn an_error_from_outside_is_an_external_abort() {
    const LOAD: u64 = 0x9600_0010;
    const STORE: u64 = 0x9600_0050;
    // The instruction, the answers, the syndrome and the address at fault.
    for (raw, answers, esr, far) in [
        (LDR, vec![None], LOAD, OUTSIDE),
        (STR, vec![None], STORE, OUTSIDE),
        (LDP, vec![None], LOAD, OUTSIDE),
        (LDP, vec![Some(1), None], LOAD, OUTSIDE + 8),
        (STP, vec![None], STORE, OUTSIDE),
    ] {
        let mut machine = machine(&[raw]);
        for answer in answers {
            assert!(machine.send(answer.map_or(Input::BusError, Input::Answer)));
        }
        // Without a handler the machine stops, and could still be given one.
        let before = machine.clone();
        assert!(matches!(machine.run(1), Stop::Fault(_)), "{raw:#x}");
        assert!(machine == before, "{raw:#x}");
        assert!(machine.take_output().is_empty());

        set_vectors(&mut machine);
        machine.step().unwrap();
        assert_eq!(machine.pc(), VECTORS + 0x200, "{raw:#x}");
        assert_eq!(control(&machine, "esr_el1"), esr, "{raw:#x}");
        assert_eq!(control(&machine, "far_el1"), far, "{raw:#x}");
        assert_eq!((machine.register(2), machine.register(3)), (0, 0));
        // The error is used up.
        machine.set_pc(RAM_BASE);
        let next = machine.run(1);
        assert!(!matches!(next, Stop::Fault(_)) && machine.pc() < VECTORS);
    }
}

#[test]
fn a_device_answers_no_atomic_instruction_and_no_part_of_an_access() {
    let past = OUTSIDE + 0x100 - 8;
    for (raw, addr, esr) in [
        (0xc85f_7c22, OUTSIDE, 0x9600_0010), // ldxr x2, [x1]
        (0xf820_0022, OUTSIDE, 0x9600_0010), // ldadd x0, x2, [x1]
        (LDR, OUTSIDE + 2, 0x9600_0021),
        (LDP, past, 0x9600_0010),
        (STP, past, 0x9600_0050),
    ] {
        let mut machine = machine(&[raw]);
        set_vectors(&mut machine);
        machine.set_register(1, addr);
        assert!(machine.send(Input::Answer(1)));
        let mut step = Step::default();
        machine.run_with(1, &mut step);
        assert_eq!(control(&machine, "esr_el1"), esr, "{raw:#x}");
        assert!(step.accesses.is_empty(), "{raw:#x}");
        // The answer is still there.
        machine.set_register(1, OUTSIDE);
        assert!(machine.write(RAM_BASE, &LDR.to_le_bytes()));
        machine.set_pc(RAM_BASE);
        machine.step().unwrap();
        assert_eq!(machine.register(0), 1);
    }
}

#[test]
fn a_machine_that_has_ended_stays_so_until_it_is_sent_elsewhere() {
    let mut machine = virt("psci");
    assert_eq!(machine.run(100_000), Stop::Halted(0));
    let (end, at) = (machine.position(), machine.pc());
    assert_eq!(machine.run(100), Stop::Halted(0));
    assert_eq!((machine.position(), machine.pc()), (end, at));
    // The step that ended it counts, also when no other was allowed.
    let mut again = virt("psci");
    assert_eq!(again.run(end - 1), Stop::Limit);
    assert_eq!(again.run(1), Stop::Halted(0));
    machine.take_output();
    again.take_output();
    assert!(again == machine);
    machine.set_pc(at + 4);
    assert_eq!(machine.run(100_000), Stop::Halted(1));
    assert!(machine.take_output().starts_with(b"still here\n"));
}

#[test]
fn a_machine_without_firmware_and_debugger_has_no_calls() {
    for raw in [0xd400_0002, 0xd45e_0000] {
        // hvc #0, hlt #0xf000
        let mut machine = machine(&[raw]);
        set_vectors(&mut machine);
        machine.step().unwrap();
        assert_eq!(machine.pc(), VECTORS + 0x200);
        assert_eq!(control(&machine, "esr_el1"), 1 << 25, "undefined");
    }
}

#[test]
fn the_history_knows_what_a_call_read_and_made() {
    let mut run = Execution::new(virt("semihosting"));
    assert_eq!(run.run(100_000), Stop::Halted(42));
    let end = run.position();
    let symbols = Arc::new(Symbols::default());
    let trace = Trace::new(run.recording(), 0..end, symbols).unwrap();
    // Each step that printed counts once, however long the text.
    assert!(trace.outputs().is_sorted_by(|a, b| a < b));
    let first = trace.outputs()[0];
    let mut machine = run.recording().at(first).unwrap();
    let step = Step::take(&mut machine).unwrap();
    let text = step
        .accesses
        .iter()
        .filter(|a| a.kind == AccessKind::Output);
    let text: Vec<u8> = text.map(|access| access.value as u8).collect();
    assert_eq!(text, b"a text for the debugger\n");
    let read = step.accesses.iter().filter(|a| a.kind == AccessKind::Load);
    assert_eq!(
        read.map(|a| u64::from(a.size)).sum::<u64>(),
        text.len() as u64 + 1
    );

    let mut machine = virt("psci");
    let result = loop {
        let step = Step::take(&mut machine).unwrap();
        if step.inst.unwrap().0 == 0xd400_0002 {
            break machine.explain(&step, &|_| None).results;
        }
    };
    let register = |index| Location::Register { hart: 0, index };
    let from = Derivation::Computed(vec![register(0), register(1)]);
    assert_eq!(result, [(register(0), from)]);
}

/// A file for AArch64 with one segment of `size` bytes that is loaded to `addr`,
/// linked for another address and entered at its second instruction.
fn elf(addr: u64, size: u64) -> Vec<u8> {
    const LINKED: u64 = 0xffff_8000_0000_0000;
    let mut file = b"\x7fELF\x02\x01\x01".to_vec();
    file.resize(16, 0);
    file.extend((2u32 | 183 << 16).to_le_bytes());
    file.extend(1u32.to_le_bytes());
    for value in [LINKED + 4, 64, 0] {
        file.extend(value.to_le_bytes());
    }
    file.extend(0u32.to_le_bytes());
    for value in [64u16, 56, 1, 64, 0, 0] {
        file.extend(value.to_le_bytes());
    }
    file.extend(1u32.to_le_bytes());
    file.extend(5u32.to_le_bytes());
    for value in [120, LINKED, addr, 8, size, 4] {
        file.extend(u64::to_le_bytes(value));
    }
    file.extend([0x1f, 0x20, 0x03, 0xd5].repeat(2)); // nop
    file
}

fn source(file: Vec<u8>) -> Source {
    Source {
        name: "program".into(),
        file,
        board: "virt".into(),
        rv64: false,
        memory: None,
        disk: None,
        initrd: None,
        arguments: None,
        harts: 1,
        turns: Default::default(),
    }
}

#[test]
fn a_program_starts_with_the_devicetree_beside_it() {
    const RAM: u64 = 128 << 20;
    const MIB: u64 = 1 << 20;
    let end = RAM_BASE + RAM;
    // A tree of some hundred bytes goes to the start of RAM, or else as near to
    // its end as a multiple of 2 MiB is.
    for (addr, size, tree) in [
        (RAM_BASE + 0x8_0000, 0x1000, RAM_BASE),
        (RAM_BASE, 0x1000, end - 2 * MIB),
        (RAM_BASE + 0x100, 0x1000, end - 2 * MIB),
        (RAM_BASE, RAM - 2 * MIB, end - 2 * MIB),
    ] {
        let (program, machine) = source(elf(addr, size)).machine::<Machine>().unwrap();
        // The entry is a virtual address, and stands for where it is loaded.
        assert_eq!((program.entry, machine.pc()), (addr + 4, addr + 4));
        assert_eq!(machine.register(0), tree, "{addr:#x}");
        let mut magic = [0; 4];
        assert!(machine.read(tree, &mut magic));
        assert_eq!(magic, [0xd0, 0x0d, 0xfe, 0xed]);
        assert!((1..32).all(|register| machine.register(register) == 0));
        assert_eq!(machine.exception_level(), 1);
        assert_eq!(control(&machine, "daif"), 0xf << 6);
        assert_eq!(control(&machine, "nzcv"), 0);
    }
    let refused = |source: Source| source.machine::<Machine>().err().unwrap();
    let error = refused(source(elf(RAM_BASE, RAM)));
    assert!(error.contains("no room for the"), "{error}");
    let error = refused(source(elf(RAM_BASE - 0x1000, 0x2000)));
    assert!(error.contains("are outside RAM"), "{error}");
    // Less than 2 MiB has only one such place.
    let small = |addr| Source {
        memory: Some(MIB),
        ..source(elf(addr, 8))
    };
    assert!(refused(small(RAM_BASE)).contains("no room for the"));
    let (_, machine) = small(RAM_BASE + 0x1_0000).machine::<Machine>().unwrap();
    assert!(machine.read(RAM_BASE + MIB - 1, &mut [0]));
    assert!(!machine.read(RAM_BASE + MIB, &mut [0]));
}

const KIB_4: u64 = 1 << 1;

/// A kernel image of 100 bytes with this header, which does nothing.
fn image(text_offset: u64, image_size: u64, flags: u64) -> Vec<u8> {
    let mut file = 0x1400_0000_u64.to_le_bytes().to_vec(); // b .
    for field in [text_offset, image_size, flags] {
        file.extend(field.to_le_bytes());
    }
    file.resize(56, 0);
    file.extend(b"ARM\x64");
    file.resize(100, 7);
    file
}

#[test]
fn a_kernel_image_is_placed_as_its_header_says() {
    let load = |file: &[u8]| Program::load("Image", file).unwrap();
    // The offset, the size and the flags in the header, and where the kernel is with
    // how much memory. Without a size, the offset has no meaning. The file has 100
    // bytes, and pages of an unknown size are taken for the only ones there are.
    for (offset, size, flags, addr, taken) in [
        (0, 0x1000, KIB_4, RAM_BASE, 0x1000),
        (0x20_0000, 0x1000, 0, RAM_BASE + 0x20_0000, 0x1000),
        (0x1234, 0, KIB_4, RAM_BASE + 0x8_0000, 100),
        (0, 10, KIB_4 | 1 << 3, RAM_BASE, 100),
    ] {
        let file = image(offset, size, flags);
        let program = load(&file);
        assert_eq!(program.instruction_set(), InstructionSet::Aarch64);
        assert_eq!(program.entry, addr);
        let [segment] = &program.segments[..] else {
            panic!("{:?}", program.segments);
        };
        assert_eq!((segment.addr, segment.size), (addr, taken));
        assert_eq!(segment.data, file);
    }
    for (file, reason) in [
        (image(0, 0x1000, KIB_4 | 1), "big-endian"),
        (image(0, 0x1000, 2 << 1), "pages of 16 KiB"),
        (image(0, 0x1000, 3 << 1), "pages of 64 KiB"),
        (image(u64::MAX - 0x1000, 0x1000, KIB_4), "wraps around"),
        (image(0, u64::MAX, KIB_4), "wraps around"),
    ] {
        let error = Program::load("Image", &file).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
    let mut other = image(0, 0x1000, KIB_4);
    other[59] = b'e';
    for file in [&image(0, 0x1000, KIB_4)[..63], &other] {
        assert_eq!(load(file).instruction_set(), InstructionSet::Riscv(None));
    }
    // A saved execution can have the magic number at the same place by chance.
    let mut saved = image(0, 0x1000, KIB_4);
    saved[..4].copy_from_slice(b"LEMU");
    let error = Program::load("Image", &saved).unwrap_err();
    assert!(error.contains("saved execution"), "{error}");
    assert!(!Program::is_kernel(&saved));
}

#[test]
fn a_kernel_image_is_known_by_its_header() {
    let kernel = std::fs::read(file(KERNEL)).unwrap();
    assert!(Program::is_kernel(&kernel));
    // One that the machine cannot run is a kernel, too.
    assert!(Program::is_kernel(&image(0, 0x1000, KIB_4 | 1)));
    assert!(!Program::is_kernel(&kernel[..63]));
    assert!(!Program::is_kernel(&[0; 64]));
    let calls = std::fs::read(file("calls.elf")).unwrap();
    assert!(!Program::is_kernel(&calls));
    let source = source(kernel);
    let run = Execution::new(source.machine::<Machine>().unwrap().1);
    assert!(!Program::is_kernel(&Saved::new(source, &run, 0).to_bytes()));
}

#[test]
fn the_names_of_a_kernel_image_are_those_of_an_elf_file_for_aarch64() {
    let mut program = Program::load("Image", &image(0, 0x1000, KIB_4)).unwrap();
    let symbols = Arc::make_mut(&mut program.symbols);
    assert_eq!(symbols.functions().count(), 0);
    let mut elf = std::fs::read(file("calls.elf")).unwrap();
    symbols.add(&elf, 0).unwrap();
    assert!(symbols.functions().any(|symbol| symbol.name == "main"));
    let mut program = Program::load("Image", &image(0, 0x1000, KIB_4)).unwrap();
    let symbols = Arc::make_mut(&mut program.symbols);
    elf[18] = 243; // RISC-V
    let error = symbols.add(&elf, 0).unwrap_err();
    assert!(error.contains("another instruction set"), "{error}");
}

#[test]
fn a_kernel_image_has_the_start_of_ram_for_itself() {
    let boot = |file, memory| {
        let source = Source {
            memory: Some(memory),
            ..source(file)
        };
        source.machine::<Machine>()
    };
    const MIB: u64 = 1 << 20;
    // The devicetree is near the end, also if there is a gap in front of the kernel.
    for (memory, offset, kernel, tree) in [
        (128 * MIB, 0, 0x4000_0000, 0x47e0_0000),
        (1024 * MIB, 0, 0x4000_0000, 0x7fe0_0000),
        (128 * MIB, MIB, 0x4010_0000, 0x47e0_0000),
    ] {
        let (_, machine) = boot(image(offset, 0x1000, KIB_4), memory).unwrap();
        assert_eq!((machine.pc(), machine.register(0)), (kernel, tree));
        assert!((1..32).all(|register| machine.register(register) == 0));
        assert_eq!(machine.exception_level(), 1);
        assert_eq!(control(&machine, "daif"), 0xf << 6);
    }
    let refused = |file, reason: &str| {
        let error = boot(file, 128 * MIB).err().unwrap();
        assert!(error.contains(reason), "{error}");
    };
    // What the kernel needs behind the file counts.
    boot(image(0, 126 * MIB, KIB_4), 128 * MIB).unwrap();
    refused(image(0, 126 * MIB + 1, KIB_4), "no room for the");
    refused(image(0, 128 * MIB + 1, KIB_4), "are outside RAM");
    refused(image(128 * MIB, 1, KIB_4), "are outside RAM");
    refused(image(2, 0x1000, KIB_4), "not an instruction in RAM");
}

/// The devicetree that a machine has at its start.
fn tree(machine: &Machine) -> Vec<u8> {
    let mut header = [0; 8];
    assert!(machine.read(machine.register(0), &mut header));
    assert_eq!(header[..4], [0xd0, 0x0d, 0xfe, 0xed]);
    let len = u32::from_be_bytes(header[4..].try_into().unwrap());
    let mut tree = vec![0; len as usize];
    assert!(machine.read(machine.register(0), &mut tree));
    tree
}

#[test]
fn a_ram_disk_lies_between_the_kernel_and_the_devicetree() {
    const MIB: u64 = 1 << 20;
    let boot = |file: Vec<u8>, memory, initrd: &[u8]| {
        let source = Source {
            memory: Some(memory),
            initrd: Some(initrd.into()),
            ..source(file)
        };
        source.machine::<Machine>().map(|(_, machine)| machine)
    };
    let linked = elf(RAM_BASE + 100 * MIB, 0x1234);
    for (memory, file, start, disk, place) in [
        (
            128,
            image(0, 0x1000, KIB_4),
            0x4000_0000,
            0x4400_0000,
            0x47e0_0000,
        ),
        (
            128,
            image(0, 0x500_0001, KIB_4),
            0x4000_0000,
            0x4500_1000,
            0x47e0_0000,
        ),
        (
            1024,
            image(0, 0x1000, KIB_4),
            0x4000_0000,
            0x4800_0000,
            0x7fe0_0000,
        ),
        (
            128,
            image(0x10_0000, 0x1000, KIB_4),
            0x4010_0000,
            0x4400_0000,
            0x47e0_0000,
        ),
        (
            128,
            image(0x1234, 0, KIB_4),
            0x4008_0000,
            0x4400_0000,
            0x47e0_0000,
        ),
        // An ELF file leaves the start of RAM to the devicetree.
        (128, linked, 0x4640_0004, 0x4640_2000, RAM_BASE),
    ] {
        let machine = boot(file, memory * MIB, b"abc").unwrap();
        assert_eq!((machine.pc(), machine.register(0)), (start, place));
        let mut found = [0; 5];
        assert!(machine.read(disk - 1, &mut found));
        assert_eq!(found, *b"\0abc\0", "{disk:#x}");
        // The tree has both ends.
        let tree = tree(&machine);
        for value in [disk, disk + 3] {
            let value = value.to_be_bytes();
            assert!(tree.windows(8).any(|bytes| bytes == value), "{disk:#x}");
        }
    }

    let kernel = || image(0, 0x1000, KIB_4);
    let largest = vec![1; 62 << 20];
    let machine = boot(kernel(), 128 * MIB, &largest).unwrap();
    assert_eq!(machine.register(0), 0x47e0_0000);
    let mut last = [0];
    assert!(machine.read(0x47df_ffff, &mut last) && last == [1]);
    let refused = |file, memory, disk: &[u8], reason: &str| {
        let error = boot(file, memory, disk).err().unwrap();
        assert!(error.contains(reason), "{error}");
    };
    let larger = [&largest[..], &[1]].concat();
    refused(kernel(), 128 * MIB, &larger, "of the devicetree");
    let larger = [&largest[..], &largest].concat();
    refused(kernel(), 128 * MIB, &larger, "of the RAM disk");
    let ends_late = elf(RAM_BASE + 127 * MIB, MIB);
    refused(ends_late, 128 * MIB, b"abc", "of the RAM disk");
    refused(kernel(), 128 * MIB, b"", "RAM disk is empty");
}

#[test]
fn a_ram_disk_is_behind_a_program_that_begins_in_another_ram() {
    const MIB: u64 = 1 << 20;
    // The first RAM is the upper one. The two are next to each other, and the
    // program is in both.
    let first = RAM_BASE + 64 * MIB;
    let config = Config {
        ram: vec![(first, 64 * MIB), (RAM_BASE, 64 * MIB)],
        device_tree: true,
        initrd: Some(b"abc".into()),
        ..Config::default()
    };
    let program = Program::load("both", &elf(first - 4 * MIB, 44 * MIB)).unwrap();
    let machine = Machine::with_program(config, &program).unwrap();
    let mut found = [0; 3];
    assert!(machine.read(first + 40 * MIB, &mut found));
    assert_eq!(found, *b"abc");
}

#[test]
fn a_command_line_and_a_ram_disk_need_a_devicetree() {
    let program = Program::load("Image", &image(0, 0x1000, KIB_4)).unwrap();
    let text = |text: &str| Some(text.to_string());
    let with = |config: Config| Machine::with_program(config, &program);
    let machine = with(Config {
        arguments: text("console=ttyAMA0"),
        ..Config::virt()
    });
    let found = tree(&machine.unwrap());
    let there = b"console=ttyAMA0\0";
    assert!(found.windows(there.len()).any(|bytes| bytes == there));
    for (config, reason) in [
        (
            Config {
                arguments: text("a\0b"),
                ..Config::virt()
            },
            "NUL character",
        ),
        (
            Config {
                device_tree: false,
                arguments: text("a"),
                ..Config::virt()
            },
            "only a devicetree",
        ),
        (
            Config {
                device_tree: false,
                initrd: Some(vec![1]),
                ..Config::virt()
            },
            "only a devicetree",
        ),
    ] {
        let error = with(config).err().unwrap();
        assert!(error.contains(reason), "{error}");
    }
    // No board for RISC-V passes them on.
    let riscv = Source {
        file: vec![0x73, 0, 0x10, 0],
        ..source(vec![])
    };
    let initrd = Source {
        initrd: Some(vec![1]),
        ..riscv.clone()
    };
    let arguments = Source {
        arguments: text("a"),
        ..riscv.clone()
    };
    assert!(riscv.machine::<lemu::riscv::Machine>().is_ok());
    for (source, reason) in [
        (initrd, "the board virt takes no RAM disk"),
        (arguments, "the board virt takes no command line"),
    ] {
        let error = source.machine::<lemu::riscv::Machine>().err().unwrap();
        assert_eq!(error, reason);
    }
}

#[test]
fn a_board_refuses_what_it_does_not_have() {
    let program = || source(elf(RAM_BASE + (2 << 20), 8));
    let refused = |source: Source, reason: &str| {
        let error = source.machine::<Machine>().err().unwrap();
        assert!(error.contains(reason), "{error}");
    };
    refused(
        Source {
            harts: 9,
            ..program()
        },
        "1 to 8 harts",
    );
    let memory = Some(u64::MAX);
    refused(
        Source {
            memory,
            ..program()
        },
        "too many",
    );
    let board = "nemu".to_string();
    refused(
        Source { board, ..program() },
        "no board for AArch64 called nemu",
    );
    let riscv = vec![0x73, 0, 0x10, 0];
    refused(source(riscv), "not for AArch64");
    let error = program().machine::<lemu::riscv::Machine>().err().unwrap();
    assert!(error.contains("not for RISC-V"), "{error}");
    // ELF files with addresses of 32 bits are of another ABI.
    let mut narrow = elf(RAM_BASE, 8);
    narrow[4] = 1;
    assert!(Program::load("narrow", &narrow).is_err());
    assert_eq!(Board::find("virt").unwrap().name, Board::ALL[0].name);
}

#[test]
fn inputs_that_nothing_takes_change_nothing() {
    let mut virt = virt("echo");
    let before = virt.clone();
    let key = Input::Key {
        code: 1,
        down: true,
    };
    let interrupt = Input::Interrupt { spi: 64 };
    let turn = Input::Turn { hart: 0, steps: 1 };
    for (input, reason) in [
        (Input::Answer(1), "asks for numbers"),
        (Input::BusError, "asks for numbers"),
        (key, "no keyboard"),
        (interrupt, "interrupts 0 to 63"),
        (turn, "only one hart"),
    ] {
        assert!(!virt.send(input) && virt == before);
        assert!(virt.refusal(&input).contains(reason));
    }
    assert!(virt.has_serial() && virt.disk().is_none());
    let mut bare = machine(&[]);
    assert!(!bare.has_serial() && !bare.send(Input::Serial(1)));
    assert!(bare.refusal(&Input::Serial(1)).contains("no serial line"));
    let interrupt = Input::Interrupt { spi: 1 };
    assert!(!bare.send(interrupt) && bare.refusal(&interrupt).contains("no GIC"));
    virt.run(25 * STEPS_PER_TICK);
    assert_eq!(virt.time(), 25);
}

#[test]
fn a_saved_run_has_the_interrupts_from_outside() {
    let source = source(std::fs::read(file("interrupts.elf")).unwrap());
    let (_, machine) = source.machine::<Machine>().unwrap();
    let mut run = Execution::new(machine);
    // The first one is not enabled and stays pending, and the program takes the
    // second one in between its own.
    for (steps, spi) in [(500, 8), (1500, 31)] {
        run.run(steps);
        assert!(run.send(Input::Interrupt { spi }));
    }
    run.run(1000);
    let expected = "waiting\ninterrupt 3f with the priority = 0x40\n";
    assert_eq!(run.take_output(), expected.as_bytes());
    let saved = Saved::new(source, &run, run.position()).to_bytes();
    let (_, opened) = Saved::from_bytes(&saved)
        .unwrap()
        .open::<Machine>(u64::MAX)
        .unwrap();
    assert!(opened.machine() == run.machine());
}

#[test]
fn a_saved_run_has_the_vector_registers() {
    let mut file = elf(RAM_BASE, 28);
    file.truncate(120);
    for raw in [
        0xd503_201f_u32, // nop
        0xd2a0_0600,     // mov x0, #0x300000
        0xd518_1040,     // msr cpacr_el1, x0
        0x10ff_ffa1,     // adr x1, nop
        0xac40_443f,     // ldnp q31, q17, [x1]
        0xd280_03e0,     // mov x0, #0x1f
        0xd51b_4420,     // msr fpsr, x0
    ] {
        file.extend(raw.to_le_bytes());
    }
    let size = file.len() as u64 - 120;
    file[96..104].copy_from_slice(&size.to_le_bytes());
    let source = source(file);
    let (_, machine) = source.machine::<Machine>().unwrap();
    let mut run = Execution::new(machine);
    assert_eq!(run.run(6), Stop::Limit);
    let edit = Edit::Register {
        hart: 0,
        index: 95,
        value: 9,
    };
    run.edit(edit).unwrap();
    assert_eq!(run.machine().register(95), 9);
    assert_eq!(run.machine().register(94), 0xd2a0_0600_d503_201f);
    assert_eq!(control(run.machine(), "fpsr"), 0x1f);
    let saved = Saved::new(source, &run, run.position()).to_bytes();
    let (_, opened) = Saved::from_bytes(&saved)
        .unwrap()
        .open::<Machine>(u64::MAX)
        .unwrap();
    assert!(opened.machine() == run.machine());
}

#[test]
fn programs_and_saved_runs_work_on_the_board_with_a_gicv3() {
    let source = Source {
        board: "virt-gicv3".into(),
        ..source(std::fs::read(file("calls.elf")).unwrap())
    };
    let (_, machine) = source.machine::<Machine>().unwrap();
    let mut run = Execution::new(machine);
    run.run(100);
    assert!(run.send(Input::Interrupt { spi: 8 }));
    assert_eq!(run.run(1_000_000), Stop::Halted(31));
    assert_eq!(run.take_output(), printed("calls").as_bytes());
    let saved = Saved::new(source, &run, run.position()).to_bytes();
    let saved = Saved::from_bytes(&saved).unwrap();
    assert_eq!(saved.source.board, "virt-gicv3");
    let (_, opened) = saved.open::<Machine>(u64::MAX).unwrap();
    assert!(opened.machine() == run.machine());
}

#[test]
fn a_gicv3_brings_an_interrupt_from_outside_once() {
    const START: [u32; 12] = [
        0x5280_0040, // mov w0, #2
        0xb900_0020, // str w0, [x1] (GICD_CTLR)
        0xb900_145f, // str wzr, [x2, #20] (GICR_WAKER)
        0x5280_2000, // mov w0, #0x100
        0xb900_8420, // str w0, [x1, #132] (GICD_IGROUPR1)
        0xb901_0420, // str w0, [x1, #260] (GICD_ISENABLER1)
        0x5280_1e00, // mov w0, #0xf0
        0xd518_4600, // msr icc_pmr_el1, x0
        0x5280_0020, // mov w0, #1
        0xd518_cce0, // msr icc_igrpen1_el1, x0
        0xd503_42ff, // msr daifclr, #2
        0x1400_0000, // b .
    ];
    const HANDLER: [u32; 4] = [
        0xd538_cc03, // mrs x3, icc_iar1_el1
        0xd518_cc23, // msr icc_eoir1_el1, x3
        0x9100_0484, // add x4, x4, #1
        0xd69f_03e0, // eret
    ];
    let mut machine = Machine::new(Config {
        device_tree: false,
        ..Config::virt_gicv3()
    })
    .unwrap();
    for (addr, code) in [(RAM_BASE, &START[..]), (VECTORS + 0x280, &HANDLER)] {
        let code: Vec<u8> = code.iter().flat_map(|raw| raw.to_le_bytes()).collect();
        assert!(machine.write(addr, &code));
    }
    set_vectors(&mut machine);
    machine.set_register(1, 0x800_0000);
    machine.set_register(2, 0x80a_0000);
    // The first one comes before the program is ready for it.
    for count in 1..4 {
        assert!(machine.send(Input::Interrupt { spi: 8 }));
        assert_eq!(machine.run(100), Stop::Limit);
        assert_eq!((machine.register(3), machine.register(4)), (40, count));
        assert_eq!(machine.pc(), RAM_BASE + 44);
    }
}

#[test]
#[ignore = "needs dtc"]
fn a_compiler_of_devicetrees_has_nothing_to_say() {
    let plain = Config {
        harts: 8,
        ..Config::virt()
    };
    let told = Config {
        initrd: Some(vec![7; 5000]),
        arguments: Some("console=ttyAMA0 quiet".into()),
        ..plain.clone()
    };
    let gicv3 = Config {
        harts: 8,
        ..Config::virt_gicv3()
    };
    for (config, properties) in [
        (plain, &["arm,pl011"][..]),
        (
            gicv3,
            &[
                "compatible = \"arm,gic-v3\";",
                "#redistributor-regions = <0x01>;",
                "reg = <0x00 0x8000000 0x00 0x10000 0x00 0x80a0000 0x00 0x100000>;",
            ],
        ),
        (
            told,
            &[
                "bootargs = \"console=ttyAMA0 quiet\";",
                "linux,initrd-start = <0x00 0x44000000>;",
                "linux,initrd-end = <0x00 0x44001388>;",
            ],
        ),
    ] {
        let machine = Machine::new(config).unwrap();
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("virt.dtb");
        std::fs::write(&path, tree(&machine)).unwrap();
        let dtc = Command::new("dtc")
            .args(["-I", "dtb", "-O", "dts"])
            .arg(&path)
            .output()
            .expect("dtc is installed");
        assert!(dtc.status.success());
        assert_eq!(String::from_utf8(dtc.stderr).unwrap(), "");
        let text = String::from_utf8(dtc.stdout).unwrap();
        for property in properties {
            assert!(text.contains(property), "{property}: {text}");
        }
    }
}
