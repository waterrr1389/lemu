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

fn source(harts: u8) -> Source {
    Source {
        name: "Image".into(),
        file: std::fs::read(built("Image")).unwrap(),
        board: "virt".into(),
        rv64: false,
        memory: Some(128 << 20),
        disk: Some(vec![0; DISK_SIZE]),
        initrd: Some(std::fs::read(built("initrd.cpio")).unwrap()),
        arguments: Some(ARGUMENTS.into()),
        harts,
        turns: Turns::default(),
    }
}

/// What the kernel has to print, in this order, on a machine with so many cores,
/// breakpoints and watchpoints.
#[track_caller]
fn check(output: &str, harts: u8, breakpoints: u8, watchpoints: u8) {
    let processors = if harts == 1 { "CPU" } else { "CPUs" };
    let mut rest = output;
    for line in [
        &format!("Kernel command line: {ARGUMENTS}"),
        &format!("Brought up 1 node, {harts} {processors}"),
        &format!("found {breakpoints} breakpoint and {watchpoints} watchpoint registers"),
        "[vda] 2048 512-byte logical blocks",
        "Run /init as init process",
        "Hello from the RAM disk",
        "reboot: Power down",
    ] {
        let at = rest.find(line);
        let at = at.unwrap_or_else(|| panic!("no {line:?} at its place in: {output}"));
        rest = &rest[at + line.len()..];
    }
    for trouble in ["Unhandled", "Internal error", "WARNING:", "Kernel panic"] {
        assert!(!output.contains(trouble), "{trouble:?} in: {output}");
    }
}

fn boot(harts: u8) -> (Source, Execution<Machine>) {
    let source = source(harts);
    let mut run = Execution::new(source.machine().unwrap().1);
    let start = Instant::now();
    let stop = run.run(LIMIT);
    let output = String::from_utf8(run.take_output()).unwrap();
    assert_eq!(stop, Stop::Halted(0), "{output}");
    println!(
        "cores: {harts}, steps: {}, seconds: {:.2}",
        run.position(),
        start.elapsed().as_secs_f64()
    );
    check(&output, harts, 2, 2);
    (source, run)
}

#[test]
#[ignore = "needs a Linux that aarch64-linux/build.sh has built"]
fn it_boots_from_an_image_with_a_ram_disk() {
    boot(1);
}

#[test]
#[ignore = "needs a Linux that aarch64-linux/build.sh has built"]
fn it_boots_on_four_cores_and_a_saved_boot_opens_the_same() {
    let (source, run) = boot(4);
    let saved = Saved::new(source.clone(), &run, run.position());
    let read = Saved::from_bytes(&saved.to_bytes()).unwrap();
    assert!(read.source.initrd == source.initrd);
    assert_eq!(read.source.arguments, source.arguments);
    let (_, opened) = read.open::<Machine>(LIMIT).unwrap();
    assert!(opened.machine() == run.machine());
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
    for harts in [1, 4] {
        let log = folder.join(format!("aarch64-linux-{harts}.log"));
        let output = File::create(&log).unwrap();
        let qemu = Command::new("qemu-system-aarch64")
            .args(["-M", "virt,gic-version=2,dtb-randomness=off"])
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
        check(&output, harts, 6, 4);
    }
}
