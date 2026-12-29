"""Run, stop, copy, change and replay whole computers as ordinary values.

>>> import lemu
>>> machine = lemu.Machine("system-nemu.elf")
>>> machine.run(code="trap_entry").kind
'breakpoint'

A `Machine` remembers its past: `fork(at=...)` goes back to any position,
`last_write(...)` tells which step gave a register or a word its value.
"""

from ._lemu import (
    BOARDS,
    Access,
    Difference,
    Hart,
    HartDifference,
    Instruction,
    Machine,
    Registers,
    Screen,
    Snapshot,
    Step,
    Stop,
    Stopped,
    Write,
)

__all__ = [
    "BOARDS",
    "Access",
    "Difference",
    "Hart",
    "HartDifference",
    "Instruction",
    "Machine",
    "Registers",
    "Screen",
    "Snapshot",
    "Step",
    "Stop",
    "Stopped",
    "Write",
]
