//! Alpine Linux for RISC-V from its own packages. `alpine/README.md` says how to
//! build it.

use lemu::{Source, Turns, riscv::Machine};
use std::process::Command;

#[path = "alpine/session.rs"]
mod session;

fn source(harts: u8) -> Source {
    let folder = std::env::var("LEMU_ALPINE").expect("LEMU_ALPINE names a folder");
    let read = |name: &str| std::fs::read(format!("{folder}/{name}")).unwrap();
    Source {
        name: "linux.elf".into(),
        file: read("linux.elf"),
        board: "virt".into(),
        rv64: false,
        memory: None,
        disk: Some(read("disk.img")),
        initrd: None,
        arguments: None,
        harts,
        turns: Turns::default(),
    }
}

#[test]
#[ignore = "needs python3 and openssl"]
fn the_recipe_refuses_forged_packages() {
    let test = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/alpine/test_verify.py");
    let output = Command::new("python3").args(["-I", test]).output().unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
}

#[test]
#[ignore = "needs an Alpine Linux that alpine/build.sh has built"]
fn a_distribution_boots_works_and_keeps_its_files() {
    for harts in [1, 4] {
        session::it_works_and_keeps_its_files::<Machine>(source(harts), "riscv64");
    }
}

#[test]
#[ignore = "needs an Alpine Linux that alpine/build.sh has built"]
fn a_copied_and_observed_machine_boots_the_same_way() {
    for harts in [1, 4] {
        // The slower shell is there after 930 million steps.
        session::a_copied_and_observed_machine_boots_the_same_way::<Machine>(
            &source(harts),
            36,
            20,
        );
    }
}
