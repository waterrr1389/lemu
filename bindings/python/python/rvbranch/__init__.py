"""Run, stop, copy, change and replay whole computers as ordinary values.

>>> import rvbranch
>>> machine = rvbranch.Machine("system.elf", board="nemu")
>>> machine.run(code="trap_entry").kind
'breakpoint'

A `Machine` remembers its past: `fork(at=...)` goes back to any position,
`last_write(...)` tells which step gave a register or a word its value.
"""

from ._rvbranch import (
    BOARDS,
    Access,
    Difference,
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
