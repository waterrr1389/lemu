//! The Python module. `python/lemu/__init__.pyi` documents what it offers.

mod arguments;
mod machine;
mod results;

use pyo3::prelude::*;

#[pymodule]
fn _lemu(module: &Bound<'_, PyModule>) -> PyResult<()> {
    let boards = lemu::riscv::Board::ALL;
    let boards: std::collections::BTreeMap<_, _> = boards
        .iter()
        .map(|board| (board.name, board.about))
        .collect();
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
