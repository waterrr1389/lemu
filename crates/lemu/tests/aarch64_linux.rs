//! Linux for AArch64, started by its boot protocol with a RAM disk and a command
//! line, here and in QEMU. `aarch64-linux/README.md` says how to build it.

use lemu::{Execution, Saved, Source, Stop, Turns, aarch64::Machine};
use std::{
    fs::File,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const ARGUMENTS: &str = "console=ttyAMA0";
/// The disk has nothing on it. Linux looks for partitions there all the same, for
/// which it needs the interrupt of the disk.
const DISK_SIZE: usize = 1 << 20;
const LIMIT: u64 = 2_000_000_000;

fn built(name: &str) -> PathBuf {
    let folder = std::env::var("LEMU_AARCH64_LINUX").expect("LEMU_AARCH64_LINUX names a folder");
    PathBuf::from(folder).join(name)
}

/// The boards of LeMU, and how QEMU makes the same machine.
const BOARDS: [(&str, &str); 2] = [
    ("virt", "virt,gic-version=2,dtb-randomness=off"),
    (
        "virt-gicv3",
        "virt,gic-version=3,its=off,dtb-randomness=off",
    ),
];

fn source(board: &str, harts: u8) -> Source {
    Source {
        name: "Image".into(),
        file: std::fs::read(built("Image")).unwrap(),
        board: board.into(),
        rv64: false,
        memory: Some(128 << 20),
        disk: Some(vec![0; DISK_SIZE]),
        initrd: Some(std::fs::read(built("initrd.cpio")).unwrap()),
        arguments: Some(ARGUMENTS.into()),
        harts,
        turns: Turns::default(),
    }
}

/// What the kernel finds, which it prints.
struct Found {
    harts: u8,
    breakpoints: u8,
    watchpoints: u8,
    /// How many SPIs a GICv3 has. None if there is another controller.
    spis: Option<u32>,
}

/// What the kernel has to print, in this order.
#[track_caller]
fn check(output: &str, found: Found) {
    let Found {
        harts,
        breakpoints,
        watchpoints,
        spis,
    } = found;
    // From `drivers/irqchip/irq-gic-v3.c`: the number of the core, that of its
    // redistributor, and where this one is.
    let redistributor = |core: u64| {
        let place = 0x80a_0000 + 0x2_0000 * core;
        format!("GICv3: CPU{core}: found redistributor {core} region 0:{place:#018x}")
    };
    let mut controller = vec![];
    if let Some(spis) = spis {
        controller.push(format!("GICv3: {spis} SPIs implemented"));
        controller.push(redistributor(0));
        controller.extend((harts > 1).then(|| redistributor(u64::from(harts) - 1)));
    }
    let processors = if harts == 1 { "CPU" } else { "CPUs" };
    let mut lines = vec![format!("Kernel command line: {ARGUMENTS}")];
    lines.extend(controller);
    lines.extend([
        format!("Brought up 1 node, {harts} {processors}"),
        format!("found {breakpoints} breakpoint and {watchpoints} watchpoint registers"),
    ]);
    let others = [
        "[vda] 2048 512-byte logical blocks",
        "Run /init as init process",
        "Hello from the RAM disk",
        "reboot: Power down",
    ];
    lines.extend(others.map(String::from));
    let mut rest = output;
    for line in &lines {
        let at = rest.find(line);
        let at = at.unwrap_or_else(|| panic!("no {line:?} at its place in: {output}"));
        rest = &rest[at + line.len()..];
    }
    for trouble in [
        "Unhandled",
        "Internal error",
        "WARNING:",
        "Kernel panic",
        // From `fpsimd_init`, when ID_AA64PFR0_EL1 does not tell of them.
        "Floating-point is not implemented",
        "Advanced SIMD is not implemented",
    ] {
        assert!(!output.contains(trouble), "{trouble:?} in: {output}");
    }
    assert_eq!(output.contains("GICv3:"), spis.is_some(), "{output}");
}

fn boot(board: &str, harts: u8) -> (Source, Execution<Machine>) {
    let source = source(board, harts);
    let mut run = Execution::new(source.machine().unwrap().1);
    let start = Instant::now();
    let stop = run.run(LIMIT);
    let output = String::from_utf8(run.take_output()).unwrap();
    assert_eq!(stop, Stop::Halted(0), "{output}");
    println!(
        "{board}, cores: {harts}, steps: {}, seconds: {:.2}",
        run.position(),
        start.elapsed().as_secs_f64()
    );
    let found = Found {
        harts,
        breakpoints: 2,
        watchpoints: 2,
        spis: (board == "virt-gicv3").then_some(64),
    };
    check(&output, found);
    (source, run)
}

#[test]
#[ignore = "needs a Linux that aarch64-linux/build.sh has built"]
fn it_boots_from_an_image_with_a_ram_disk() {
    for (board, _) in BOARDS {
        boot(board, 1);
    }
}

#[test]
#[ignore = "needs a Linux that aarch64-linux/build.sh has built"]
fn it_boots_on_four_cores_and_a_saved_boot_opens_the_same() {
    for (board, _) in BOARDS {
        let (source, run) = boot(board, 4);
        let saved = Saved::new(source.clone(), &run, run.position());
        let read = Saved::from_bytes(&saved.to_bytes()).unwrap();
        assert!(read.source.initrd == source.initrd);
        assert_eq!(read.source.arguments, source.arguments);
        let (_, opened) = read.open::<Machine>(LIMIT).unwrap();
        assert!(opened.machine() == run.machine());
    }
}

/// A process that does not outlive the test.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // It may have ended by itself.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "needs a Linux that aarch64-linux/build.sh has built, and QEMU"]
fn qemu_boots_the_same_files() {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let disk = folder.join("aarch64-linux-disk.img");
    std::fs::write(&disk, vec![0; DISK_SIZE]).unwrap();
    for ((board, machine), harts) in BOARDS
        .into_iter()
        .flat_map(|board| [(board, 1), (board, 4)])
    {
        let log = folder.join(format!("aarch64-linux-{board}-{harts}.log"));
        let output = File::create(&log).unwrap();
        let qemu = Command::new("qemu-system-aarch64")
            .args(["-M", machine])
            .args(["-cpu", "cortex-a57", "-m", "128M"])
            .args(["-smp", &harts.to_string()])
            .arg("-kernel")
            .arg(built("Image"))
            .arg("-initrd")
            .arg(built("initrd.cpio"))
            .args(["-append", ARGUMENTS, "-drive"])
            .arg(format!(
                "if=none,id=disk,format=raw,file={}",
                disk.display()
            ))
            .args(["-device", "virtio-blk-device,drive=disk"])
            .args(["-display", "none", "-serial", "stdio", "-monitor", "none"])
            .args(["-nic", "none", "-no-reboot"])
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .expect("QEMU is installed");
        let mut qemu = Running(qemu);
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = qemu.0.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() > deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let output = std::fs::read_to_string(&log).unwrap();
        let status = status.unwrap_or_else(|| panic!("QEMU does not end: {output}"));
        assert!(status.success(), "{status}: {output}");
        let found = Found {
            harts,
            breakpoints: 6,
            watchpoints: 4,
            spis: (board == "virt-gicv3").then_some(256),
        };
        check(&output, found);
    }
}
