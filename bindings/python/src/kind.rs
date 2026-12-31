//! What the module knows about each kind of machine, next to what the library
//! tells about any.

use lemu::{Boot, Computer, Inspect, Turns, aarch64, riscv};

/// A kind of machine that a `Machine` of Python may hold.
pub trait Kind: Inspect + Boot {
    /// Why nobody says which hart an interrupt from outside is for, if that is
    /// decided elsewhere.
    const INTERRUPT_WITHOUT_HART: Option<&'static str>;
    /// The number of the control register with this name.
    fn control_number(&self, name: &str) -> Option<u16>;
    /// What a control register is called, if it has a name.
    fn control_name(&self, index: u16) -> Option<String>;
    /// The input that lets the harts take turns in another way.
    fn turns(turns: Turns) -> Self::Input;
}

impl Kind for riscv::Machine {
    const INTERRUPT_WITHOUT_HART: Option<&'static str> = None;

    // These know every control register of the architecture, more than a
    // machine lists.
    fn control_number(&self, name: &str) -> Option<u16> {
        riscv::csr_number(name)
    }

    fn control_name(&self, index: u16) -> Option<String> {
        riscv::csr_name(index)
    }

    fn turns(turns: Turns) -> riscv::Input {
        riscv::Input::Turns(turns)
    }
}

impl Kind for aarch64::Machine {
    const INTERRUPT_WITHOUT_HART: Option<&'static str> = Some(
        "the interrupt controller decides which hart gets a shared peripheral interrupt: \
         give no hart",
    );

    fn control_number(&self, name: &str) -> Option<u16> {
        let mut controls = self.controls().into_iter();
        controls.find(|control| control.1 == name).map(|c| c.0)
    }

    fn control_name(&self, index: u16) -> Option<String> {
        let mut controls = self.controls().into_iter();
        controls.find(|control| control.0 == index).map(|c| c.1)
    }

    fn turns(turns: Turns) -> aarch64::Input {
        aarch64::Input::Turns(turns)
    }
}
