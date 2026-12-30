//! Calls that GDB makes in the past, as for `print f(x)`.
//!
//! Nothing in the protocol says that something is a call: GDB writes registers
//! and memory, lets the machine run, and writes the registers back. In the past
//! the first write begins another future. For a call that future is only a
//! detour, which is left when the registers are as they were.

use super::registers::Remote;
use lemu::OnHart;
use std::ops::Range;

/// Another future that a change in the past has begun, and that may be for a
/// call.
pub struct Detour {
    /// The hart that is changed. Another one may be looked at, or stop, meanwhile.
    pub hart: u8,
    /// The machine that the change left behind, and where it was.
    pub kept: String,
    pub position: u64,
    before: Vec<u64>,
    stack: u64,
    /// Where memory was written before the machine ran.
    written: Vec<Range<u64>>,
    /// Where the call returns to, once the machine has run.
    returns: Option<u64>,
    /// Whether it has got there. GDB writes the registers back before anything
    /// moves again.
    returned: bool,
    told: bool,
}

/// What GDB saves before a call and writes back after it, but for the flags of
/// floating point: it writes those last, when the others have shown already
/// that the call is over.
fn registers<C: Remote>(machine: OnHart<C>) -> Vec<u64> {
    let registers = 0..machine.isa().registers.len() as u8;
    let registers = registers.map(|register| machine.register(register));
    registers.chain([machine.pc()]).collect()
}

fn stack<C: Remote>(machine: OnHart<C>) -> u64 {
    machine.register(machine.isa().stack_pointer)
}

impl Detour {
    /// To be made before the change that leaves `machine` behind as `kept`.
    pub fn new<C: Remote>(machine: OnHart<C>) -> Self {
        Self {
            hart: machine.hart(),
            kept: String::new(),
            position: machine.position(),
            before: registers(machine),
            stack: stack(machine),
            written: vec![],
            returns: None,
            returned: false,
            told: false,
        }
    }

    /// The machine as the hart sees it that makes the call.
    fn own<'a, C: Remote>(&self, machine: OnHart<'a, C>) -> OnHart<'a, C> {
        OnHart::new(machine.computer(), self.hart)
    }

    /// Notes that GDB has written memory.
    pub fn wrote(&mut self, addr: u64, size: u64) {
        if self.returns.is_none() {
            self.written.push(addr..addr.saturating_add(size));
        }
    }

    /// To be asked before the machine runs: whether what was written is for a
    /// call. GDB makes room on the stack for every call, and writes nothing
    /// elsewhere. It lets the call return to a place in that room, or for AArch64 to
    /// the entry point of the program, and has a breakpoint there, which `stops`
    /// knows. So a change that the user made before the call is no part of it. A
    /// register that was changed before shows only when the call has returned and
    /// the registers are not as they were.
    pub fn is_call<C: Remote>(&mut self, machine: OnHart<C>, stops: impl Fn(u64) -> bool) -> bool {
        let machine = self.own(machine);
        if self.returns.is_none() {
            let room = stack(machine)..self.stack;
            let returns = C::return_address(machine);
            let inside = |part: &Range<u64>| room.start <= part.start && part.end <= room.end;
            let back = room.contains(&returns) || !room.is_empty() && stops(returns);
            if back && self.written.iter().all(inside) {
                self.returns = Some(returns);
            }
        }
        self.returns.is_some() && !self.returned
    }

    /// Whether the machine has run for a call.
    pub fn has_run(&self) -> bool {
        self.returns.is_some()
    }

    /// Whether the machine has run and GDB has given it all registers back.
    pub fn is_over<C: Remote>(&self, machine: OnHart<C>) -> bool {
        self.has_run() && registers(self.own(machine)) == self.before
    }

    /// To be asked when the machine has stopped: true once, if that is within the
    /// call. The user may stay there, and has to know in which future that is.
    pub fn stopped_inside<C: Remote>(&mut self, machine: OnHart<C>) -> bool {
        self.returned = self.returns == Some(self.own(machine).pc());
        let inside = self.returns.is_some() && !self.returned;
        inside && !std::mem::replace(&mut self.told, true)
    }
}
