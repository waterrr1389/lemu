//! Programs that come with Studio.

use super::demo;

pub struct Example {
    pub title: &'static str,
    pub about: &'static str,
    /// File name, for those who look for the source in `demo/`.
    pub name: &'static str,
    pub file: &'static [u8],
    /// Name of the [`Board`](rvbranch::riscv::Board) it runs on.
    pub board: &'static str,
    /// Numbers it will ask for.
    pub answers: fn() -> Vec<u64>,
}

pub const EXAMPLES: &[Example] = &[Example {
    title: "Overflow",
    about: "A sensor monitor whose last check fails. One frame announced a sample too many, \
            and something else was overwritten long before anybody noticed.",
    name: "monitor.elf",
    file: demo::ELF,
    board: "basic",
    answers: demo::faulty_inputs,
}];
