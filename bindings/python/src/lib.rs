//! The Python module. `python/lemu/__init__.pyi` documents what it offers.

mod arguments;
mod inner;
mod kind;
mod machine;
mod results;

use lemu::{Boot, aarch64, riscv};
use pyo3::prelude::*;
use std::collections::BTreeMap;

#[pymodule]
fn _lemu(module: &Bound<'_, PyModule>) -> PyResult<()> {
    // By instruction set, since boards of different ones may share a name.
    type Boards = BTreeMap<&'static str, &'static str>;
    let riscv = riscv::Board::ALL
        .iter()
        .map(|board| (board.name, board.about));
    let aarch64 = aarch64::Board::ALL.iter().map(|b| (b.name, b.about));
    let boards = BTreeMap::from([
        (riscv::Machine::INSTRUCTION_SET, riscv.collect::<Boards>()),
        (aarch64::Machine::INSTRUCTION_SET, aarch64.collect()),
    ]);
    module.add("BOARDS", boards)?;
    module.add("Stopped", module.py().get_type::<results::Stopped>())?;
    module.add_class::<machine::Machine>()?;
    module.add_class::<machine::Hart>()?;
    module.add_class::<machine::Registers>()?;
    module.add_class::<machine::Snapshot>()?;
    module.add_class::<results::Access>()?;
    module.add_class::<results::Difference>()?;
    module.add_class::<results::HartDifference>()?;
    module.add_class::<results::Instruction>()?;
    module.add_class::<results::Screen>()?;
    module.add_class::<results::Step>()?;
    module.add_class::<results::Stop>()?;
    module.add_class::<results::Write>()
}
