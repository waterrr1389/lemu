//! Alpine Linux for AArch64 from its own packages, on both boards.
//! `aarch64-alpine/README.md` says how to build it.

use lemu::{Source, Turns, aarch64::Machine};

#[path = "alpine/session.rs"]
mod session;

const ARGUMENTS: &str = "console=ttyAMA0 root=/dev/vda rw";

/// A machine on each board, with one core and with four.
fn sources() -> impl Iterator<Item = Source> {
    let folder = std::env::var("LEMU_AARCH64_ALPINE").expect("LEMU_AARCH64_ALPINE names a folder");
    let read = move |name: &str| std::fs::read(format!("{folder}/{name}")).unwrap();
    let machines = [
        ("virt", 1),
        ("virt", 4),
        ("virt-gicv3", 1),
        ("virt-gicv3", 4),
    ];
    machines.into_iter().map(move |(board, harts)| Source {
        name: "Image".into(),
        file: read("Image"),
        board: board.into(),
        rv64: false,
        memory: None,
        disk: Some(read("disk.img")),
        initrd: None,
        arguments: Some(ARGUMENTS.into()),
        harts,
        turns: Turns::default(),
    })
}

#[test]
#[ignore = "needs an Alpine Linux that aarch64-alpine/build.sh has built"]
fn a_distribution_boots_works_and_keeps_its_files() {
    for source in sources() {
        let (board, harts) = (source.board.clone(), source.harts);
        let printed = session::it_works_and_keeps_its_files::<Machine>(source, "aarch64");

        let first = &printed[0];
        let features = first.lines().filter(|line| line.starts_with("Features"));
        let with_vectors = features.filter(|line| line.contains(" fp asimd "));
        assert_eq!(with_vectors.count(), usize::from(harts), "{first}");
        let arguments = format!("Kernel command line: {ARGUMENTS}\r\n");
        assert!(first.contains(&arguments), "{first}");
        if board == "virt-gicv3" {
            assert!(first.contains("GICv3: 64 SPIs implemented"), "{first}");
        } else {
            assert!(!first.contains("GICv3:"), "{first}");
        }
        for output in &printed {
            for trouble in [
                "Unhandled",
                "Internal error",
                // OpenRC also begins lines with the first word.
                "WARNING: CPU:",
                "Kernel panic",
                "Illegal instruction",
            ] {
                assert!(!output.contains(trouble), "{trouble:?} in: {output}");
            }
        }
    }
}

#[test]
#[ignore = "needs an Alpine Linux that aarch64-alpine/build.sh has built"]
fn a_copied_and_observed_machine_boots_the_same_way() {
    for source in sources() {
        // The slowest shell is there after 722 million steps. Python needs up to 320
        // million more, of which Linux spends up to 200 on making random numbers.
        session::a_copied_and_observed_machine_boots_the_same_way::<Machine>(&source, 30, 16);
    }
}
