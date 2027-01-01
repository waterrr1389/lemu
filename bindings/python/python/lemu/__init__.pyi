from collections.abc import Callable, Iterator, Sequence
from os import PathLike
from typing import Literal, final

from typing_extensions import Self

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

BOARDS: dict[str, dict[str, str]]
"""The boards there are for each instruction set, "riscv" and "aarch64", with
what each of them has. `BOARDS[machine.instruction_set]` are those that a
machine could have."""

_Address = int | str
"""A number, or the name of a symbol, as in "main" or "table+0x10"."""

_Range = _Address | tuple[_Address, int]
"""An address, which stands for one byte there, or an address and a size."""

@final
class Machine:
    """A computer that remembers its past.

    `program` is the path of an ELF file for RISC-V or AArch64, of the `Image`
    of a Linux kernel for AArch64, or of a flat image for RISC-V, or its
    contents. The kind of machine follows from it.
    Without a `board`, the one that a RISC-V program seems to be built for is
    taken; for AArch64 it is `virt`, and `virt-gicv3` is the same with a GICv3.
    A board of the other instruction set is refused. `disk` is what the disk of
    the board contains, which `virt` and `virt-gicv3` have a place for; the file
    itself is never changed. `rv64` makes a flat image a 64-bit program.

    `initrd` is the RAM disk that a kernel for AArch64 finds in memory, a path or
    its contents, and `append` its command line, such as "console=ttyAMA0". Any
    program for AArch64 can have them, and the devicetree tells it of both.
    ValueError for RISC-V, for an empty RAM disk, and for a command line with a
    NUL character.

    A machine has 1 to 8 `harts`, which share its memory and take turns, one step
    at a time. `turns` is how many steps a turn has on average, 300 if not given.
    Each `seed` gives another order, and the same one always the same. Those of
    AArch64 but the first are off until the program starts them.

    With several harts, `harts[1].registers` are those of hart 1. What means the
    only hart of a machine, such as `registers` and `pc`, raises ValueError then.
    """

    def __new__(
        cls,
        program: str | PathLike[str] | bytes,
        *,
        name: str | None = None,
        board: str | None = None,
        rv64: bool = False,
        memory: int | None = None,
        disk: str | PathLike[str] | bytes | None = None,
        initrd: str | PathLike[str] | bytes | None = None,
        append: str | None = None,
        harts: int = 1,
        turns: int | None = None,
        seed: int | None = None,
    ) -> Self: ...

    @property
    def name(self) -> str: ...
    @property
    def board(self) -> str: ...
    @property
    def instruction_set(self) -> Literal["riscv", "aarch64"]:
        """What its instructions are, as a saved execution names it. `bits`
        tells how wide its registers are."""
    @property
    def bits(self) -> int:
        """Bits of a register: 32 or 64."""
    @property
    def position(self) -> int:
        """Steps executed so far. A step is one instruction or one interrupt."""
    @property
    def time(self) -> int:
        """The machine's own clock, 10 million ticks per second."""
    @property
    def hart(self) -> int:
        """The number of the hart that makes the next step, unless a turn that
        was scheduled for this position gives it to another."""
    @property
    def harts(self) -> tuple[Hart, ...]:
        """Each hart, by number. A live view of the machine."""
    @property
    def pc(self) -> int: ...
    @pc.setter
    def pc(self, value: _Address) -> None: ...
    @property
    def registers(self) -> Registers:
        """The registers by name: `machine.registers["a0"] = 1`. Those of
        AArch64 are "x0" to "x30" and "sp", and the halves of the vector
        registers: "v0.lo" has the low 64 bits of V0 and "v0.hi" the high ones,
        up to "v31.lo" and "v31.hi"."""
    @property
    def controls(self) -> Registers:
        """The control and status registers by name, such as "mepc", or the
        system registers of AArch64, such as "elr_el1"."""

    def read(self, addr: _Address, size: int) -> bytes:
        """Memory, without side effects. Raises IndexError outside of RAM.

        Addresses of memory are physical, here and everywhere else: see
        `translate`. Those of instructions, such as `pc` and `code`, are the
        program's.
        """
    def translate(self, addr: _Address) -> int | None:
        """The physical address of what the program would load from `addr`
        now, or None if it could not. The two differ under virtual memory."""
    def write(self, addr: _Address, data: bytes) -> None:
        """Changes memory, or nothing if not all of it is RAM."""
    def read_int(self, addr: _Address, size: int = 4) -> int:
        """The unsigned little-endian number of 1 to 8 bytes at an address."""
    def write_int(self, addr: _Address, value: int, size: int = 4) -> None: ...

    def step(self) -> Step:
        """Executes one step and tells what it did. Raises `Stopped` if the
        machine cannot go on."""
    def run(
        self,
        limit: int | None = None,
        *,
        code: _Address | Sequence[_Address] = ...,
        reads: _Range | Sequence[_Range] = ...,
        writes: _Range | Sequence[_Range] = ...,
    ) -> Stop:
        """Runs until the program ends or cannot go on, for at most `limit`
        steps, up to an instruction in `code`, or until memory in `reads` or
        `writes` was accessed. The breakpoint that a run starts at does not
        count. Other threads run meanwhile.

        If the machine sleeps and a hart that stands at a breakpoint is woken, the
        next run with the same places stops there at once. It does not if the `pc`
        of any hart was set in between: that breakpoint is passed over then."""
    def run_until(
        self, condition: Callable[[Machine], object], limit: int | None = None
    ) -> Stop:
        """Runs until `condition(machine)` is true before a step. Calling
        Python for every step is slow; `run` is a hundred times faster."""

    def send_serial(self, data: bytes | str, *, at: int | None = None) -> None:
        """Characters for the serial line, now or at a later position."""
    def send_key(self, name: str, down: bool = True, *, at: int | None = None) -> None:
        """A key is pressed or released, such as "A", "RETURN" or "UP". Raises
        ValueError on a board without a keyboard."""
    def send_interrupt(
        self, cause: int, *, hart: int | None = None, at: int | None = None
    ) -> None:
        """Makes an interrupt pending. For RISC-V `cause` is its number in
        `mip`, such as 7, the machine timer, and with several harts it needs the
        `hart` that gets it. For AArch64 it is a shared peripheral interrupt
        from 0 to 63, such as 1, the serial line: the interrupt controller
        decides which hart gets it, so a `hart` is refused."""
    def give_turn(self, hart: int, steps: int = ..., *, at: int | None = None) -> None:
        """Lets a hart make the next `steps` steps, or go on until it sleeps.
        The turn ends early if the hart sleeps or finds a lock taken. Then the
        others follow as usual. Has no effect on a hart that is asleep."""
    def set_turns(
        self, turns: int | None = None, seed: int | None = None, *, at: int | None = None
    ) -> None:
        """Another order of the harts from here on, as for a new machine. Forks
        of one instant with different seeds have different futures."""
    def answer(self, *values: int) -> None:
        """Values for reads from outside, in the order in which they ask."""

    @property
    def output(self) -> bytes:
        """What the program has printed; of very much output only the end."""
    def screen(self) -> Screen | None:
        """What the screen shows, or None on a board without one."""

    def fork(self, at: int | None = None) -> Machine:
        """An independent machine with the same past, here or at an earlier
        position. What arrived later from outside will arrive there too, at the
        same positions, until `forget_schedule` is called."""
    def snapshot(self) -> Snapshot:
        """This instant, to fork any number of machines from cheaply."""
    def forget_schedule(self) -> None:
        """Forgets everything that would arrive later."""
    def set_snapshot_memory(self, bytes: int) -> None:
        """Lets the snapshots of the past, from which `fork(at=...)` and the
        questions about it start, take this many bytes, 1 GiB at first. With less,
        going back far takes longer and gives the same. The latest snapshot stays
        whatever it takes.

        Every fork and copy has the limit of the machine it comes from, and from
        then on one of its own. A machine from `open` has 1 GiB again."""
    @property
    def snapshot_bytes(self) -> int:
        """Bytes that these snapshots take now. Forks share the ones they have in
        common, which count for each of them."""

    def last_write(
        self,
        place: _Address | tuple[_Address, int],
        before: int | None = None,
        *,
        hart: int | None = None,
    ) -> Write:
        """What gave a register, by name, or memory the value it has at the
        position `before`, or now. With several harts a register needs the `hart`
        that has it. `step_at` tells which hart wrote."""
    def last_hit(
        self,
        *,
        code: _Address | Sequence[_Address] = ...,
        reads: _Range | Sequence[_Range] = ...,
        writes: _Range | Sequence[_Range] = ...,
        before: int | None = None,
    ) -> int | None:
        """The last position before `before`, or before now, at which one of
        these was executed or accessed."""
    def step_at(self, position: int) -> Step:
        """What the step from a past position did."""
    def compare(self, other: Machine) -> Difference:
        """How the present states of two machines with as many harts differ.
        Registers that only one of them has are not listed. Machines of
        different instruction sets or widths are refused."""

    def address(self, name: str) -> int:
        """The address of a symbol. Raises KeyError if there is none."""
    def label(self, addr: int) -> str | None:
        """The symbol at an address, as in "main+0x10"."""
    def disassemble(self, addr: _Address | None = None, count: int = 1) -> list[Instruction]:
        """Instructions in memory from an address on, or those that the program
        would execute next if none of them jumped."""

    def save(self, position: int | None = None) -> bytes:
        """The whole execution as bytes, which the command line and Studio open
        too, there at `position`, and the web page if there is one hart."""
    @staticmethod
    def open(data: bytes, limit: int = ...) -> Machine:
        """Executes a saved execution again. Refuses more than `limit` steps."""

    def __eq__(self, other: object, /) -> bool:
        """Whether the present states are equal, whatever led to them."""
    def __copy__(self) -> Machine: ...
    def __deepcopy__(self, memo: object) -> Machine: ...

@final
class Hart:
    """One hart of a machine. A live view."""

    @property
    def number(self) -> int: ...
    @property
    def pc(self) -> int: ...
    @pc.setter
    def pc(self, value: _Address) -> None: ...
    @property
    def registers(self) -> Registers: ...
    @property
    def controls(self) -> Registers: ...
    @property
    def privilege(self) -> int:
        """0 for user mode, 1 for supervisor mode, 3 for machine mode. For
        AArch64 the exception level, 0 or 1."""
    @property
    def asleep(self) -> bool:
        """Whether it makes no steps: it waits for an interrupt or, on AArch64,
        for an event, or is off."""
    def translate(self, addr: _Address) -> int | None:
        """As `Machine.translate`, for what this hart would load."""
    def disassemble(self, count: int = 1) -> list[Instruction]:
        """Instructions that it would execute next if none of them jumped."""

@final
class Registers:
    """Registers by name. A live view of the machine."""

    def __getitem__(self, name: str, /) -> int: ...
    def __setitem__(self, name: str, value: int, /) -> None: ...
    def __iter__(self) -> Iterator[str]: ...
    def __len__(self) -> int: ...
    def __contains__(self, name: object, /) -> bool: ...
    def keys(self) -> list[str]: ...
    def items(self) -> list[tuple[str, int]]: ...

@final
class Snapshot:
    """An instant of a machine. It cannot run or change."""

    @property
    def position(self) -> int: ...
    def fork(self) -> Machine: ...

@final
class Stop:
    """Why a run ended."""

    @property
    def kind(
        self,
    ) -> Literal[
        "limit", "breakpoint", "watch", "condition", "ended", "answer", "asleep", "fault"
    ]: ...
    @property
    def code(self) -> int | None:
        """The program's exit code, if it ended."""
    @property
    def access(self) -> Access | None:
        """The access to watched memory, or the read that waits for an answer."""
    @property
    def position(self) -> int:
        """Where the machine is, or for "watch" the step that made the access.
        With several harts, `machine.hart` is the one at a breakpoint, and
        `step_at(position).hart` the one that made the access."""

@final
class Stopped(Exception):
    """The machine cannot execute another step. `args[0]` is the `Stop`."""

@final
class Step:
    """What one step did."""

    @property
    def position(self) -> int: ...
    @property
    def hart(self) -> int:
        """The hart that made it."""
    @property
    def pc(self) -> int: ...
    @property
    def text(self) -> str | None:
        """The instruction, or None if an interrupt came before it."""
    @property
    def registers(self) -> dict[str, int]:
        """Registers that got a value, perhaps the one they had."""
    @property
    def controls(self) -> dict[str, int]:
        """Control registers that got a value. One without a name has its
        number, as in "0x7c0"."""
    @property
    def accesses(self) -> list[Access]: ...
    @property
    def trap(self) -> tuple[Literal["exception", "interrupt"], int, int] | None:
        """What was trapped: its kind, cause and further value. For AArch64
        the cause of an exception is the whole `esr_el1`, whose bits 31 to 26
        are its class, and that of an interrupt its INTID."""
    @property
    def next(self) -> int:
        """Where execution continues."""

@final
class Access:
    @property
    def addr(self) -> int: ...
    @property
    def size(self) -> int: ...
    @property
    def value(self) -> int: ...
    @property
    def kind(
        self,
    ) -> Literal[
        "load",
        "store",
        "device load",
        "device store",
        "input",
        "output",
        "page table",
        "transfer",
    ]: ...

@final
class Write:
    """What gave a place its value: a step, an edit from outside, or nothing
    since the start."""

    @property
    def kind(self) -> Literal["step", "edit", "start"]: ...
    @property
    def position(self) -> int: ...

@final
class Instruction:
    @property
    def addr(self) -> int: ...
    @property
    def size(self) -> int: ...
    @property
    def raw(self) -> int: ...
    @property
    def text(self) -> str: ...

@final
class Screen:
    @property
    def width(self) -> int: ...
    @property
    def height(self) -> int: ...
    @property
    def frames(self) -> int:
        """Pictures completed so far."""
    @property
    def pixels(self) -> bytes:
        """Red, green and blue of each pixel, row by row."""

@final
class HartDifference:
    """How a hart of one machine differs from the same one of another. False if
    it does not."""

    @property
    def registers(self) -> dict[str, tuple[int, int]]:
        """Values in the first and the second machine, "pc" included."""
    @property
    def controls(self) -> dict[str, tuple[int, int]]: ...
    def __bool__(self) -> bool: ...

@final
class Difference:
    """How two machines differ. False if they do not."""

    @property
    def harts(self) -> list[HartDifference]:
        """For each hart, by number."""
    @property
    def registers(self) -> dict[str, tuple[int, int]]:
        """Those of the only hart. Raises ValueError if there are several."""
    @property
    def controls(self) -> dict[str, tuple[int, int]]: ...
    @property
    def memory(self) -> list[tuple[int, int]]:
        """_Address and size of each range that differs."""
    @property
    def other(self) -> bool:
        """Whether only something else differs: devices, the clock, the position
        or the order of the harts."""
    def __bool__(self) -> bool: ...
