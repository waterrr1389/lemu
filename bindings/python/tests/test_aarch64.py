"""Programs for AArch64, which a `Machine` runs as it runs those for RISC-V."""

import copy

import lemu
import pytest
from conftest import ROOT, SYSTEM

PROGRAMS = ROOT / "crates/lemu/tests/aarch64-programs"
# Prints the sums that calls to `add` give, each through a system call, and ends
# with the last one. The third call gets 10 where 9 is right.
CALLS = PROGRAMS / "calls.elf"
# Copies 16 bytes twice through V0, each time in `copy`, whose first instruction loads it.
COPY = PROGRAMS / "copy.elf"
FIRST = {"v0.lo": 0x1122334455667788, "v0.hi": 0x99AABBCCDDEEFF00}
SECOND = {"v0.lo": 0x0123456789ABCDEF, "v0.hi": 0xFEDCBA9876543210}
# Prints what a boot loader has passed on: for these two what `image.txt` has.
KERNEL = PROGRAMS / "image.bin"
INITRD = b"a text from the RAM disk\nand its last line\n"
COMMAND_LINE = 'console=ttyAMA0 name="two words"'
XV6 = ROOT / "crates/lemu/tests/aarch64-xv6"
# The class of an exception, in bits 31 to 26 of its cause, that `SVC` has.
SYSTEM_CALL = 0x15
# The serial line: the shared peripheral interrupt 1, whose INTID is greater by 32.
SERIAL = 1


def function(machine, addr):
    """The name of the function that an address is in."""
    return machine.label(addr).partition("+")[0]


def at_the_wrong_call():
    """At the third call of `add`."""
    machine = lemu.Machine(CALLS)
    for _ in range(3):
        assert machine.run(code="add").kind == "breakpoint"
    assert machine.pc == machine.address("add")
    assert machine.registers["x0"] == 10
    return machine


def system_call_before(machine):
    """The last step before the present that took an exception."""
    position = machine.position
    while machine.step_at(position - 1).trap is None:
        position -= 1
    return machine.step_at(position - 1)


def test_the_kind_of_machine_follows_from_the_program():
    machine = lemu.Machine(CALLS)
    assert machine.instruction_set == "aarch64"
    assert lemu.Machine(SYSTEM).instruction_set == "riscv"
    assert set(lemu.BOARDS) == {"aarch64", "riscv"}
    assert list(lemu.BOARDS["aarch64"]) == ["virt", "virt-gicv3"]
    assert set(lemu.BOARDS["riscv"]) >= {"basic", "nemu", "npc", "virt"}
    assert machine.board == "virt" and machine.board in lemu.BOARDS[machine.instruction_set]
    assert machine.bits == 64
    names = [f"x{number}" for number in range(31)] + ["sp"]
    names += [f"v{number}.{half}" for number in range(32) for half in ("lo", "hi")]
    assert list(machine.registers) == names
    assert machine.name == "calls.elf" and "calls.elf" in repr(machine)
    assert lemu.Machine(CALLS.read_bytes(), board="virt", name="calls.elf") == machine
    gicv3 = lemu.Machine(CALLS, board="virt-gicv3")
    assert gicv3.board == "virt-gicv3" and gicv3 != machine
    assert "icc_pmr_el1" in gicv3.controls and "icc_pmr_el1" not in machine.controls


def test_a_program_runs_to_its_end():
    machine = lemu.Machine(CALLS)
    stop = machine.run()
    assert (stop.kind, stop.code) == ("ended", 31)
    assert machine.output == (PROGRAMS / "calls.txt").read_bytes() == b"1 5 15 31\n"
    with pytest.raises(lemu.Stopped):
        machine.step()


def test_a_step_is_taken_back():
    machine = lemu.Machine(CALLS)
    machine.run(100)
    before = copy.copy(machine)
    step = machine.step()
    assert step.position == before.position and step.pc == before.pc
    assert machine != before
    assert machine.fork(at=machine.position - 1) == before
    assert machine.step_at(step.position) == step


def test_a_step_over_a_load_of_a_vector_register_is_taken_back():
    def halves(machine):
        return {name: machine.registers[name] for name in FIRST}

    machine = lemu.Machine(COPY)
    for _ in range(2):
        assert machine.run(code="copy").kind == "breakpoint"
    assert halves(machine) == FIRST
    before = copy.copy(machine)
    step = machine.step()
    assert step.text == "ldr q0, [x1]"
    assert halves(machine) == SECOND == step.registers
    earlier = machine.fork(at=machine.position - 1)
    assert halves(earlier) == FIRST and earlier == before
    write = machine.last_write("v0.hi")
    assert (write.kind, write.position) == ("step", step.position)


def test_a_kernel_gets_a_ram_disk_and_a_command_line(tmp_path):
    def printed(machine):
        stop = machine.run()
        assert (stop.kind, stop.code) == ("ended", 0)
        return machine.output

    path = tmp_path / "initrd"
    path.write_bytes(INITRD)
    expected = (PROGRAMS / "image.txt").read_bytes()
    for initrd in (INITRD, path, str(path)):
        machine = lemu.Machine(KERNEL, initrd=initrd, append=COMMAND_LINE)
        assert (machine.instruction_set, machine.board) == ("aarch64", "virt")
        assert printed(machine) == expected
        opened = lemu.Machine.open(machine.save())
        assert opened == machine and opened.output == expected
    alone = printed(lemu.Machine(KERNEL))
    assert b"bootargs = none\n" in alone and b"no RAM disk\n" in alone


def test_a_ram_disk_and_a_command_line_that_cannot_be_are_refused(tmp_path):
    for program, options, message in [
        (SYSTEM, {"board": "nemu", "initrd": INITRD}, "the board nemu takes no RAM disk"),
        (SYSTEM, {"board": "nemu", "append": "x"}, "the board nemu takes no command line"),
        (KERNEL, {"initrd": b""}, "the RAM disk is empty"),
        (KERNEL, {"append": "a\0b"}, "a command line cannot have a NUL character"),
    ]:
        with pytest.raises(ValueError, match=message):
            lemu.Machine(program, **options)
    with pytest.raises(OSError, match="missing"):
        lemu.Machine(KERNEL, initrd=tmp_path / "missing")


def test_a_wrong_argument_is_followed_back_and_corrected():
    machine = at_the_wrong_call()
    write = machine.last_write("x0")
    assert write.kind == "step"
    step = machine.step_at(write.position)
    assert function(machine, step.pc) == "handle_exception"
    assert step.registers == {"x0": 10}

    other = machine.fork()
    other.registers["x0"] = 9
    difference = machine.compare(other)
    assert difference.registers == {"x0": (10, 9)}
    assert not difference.controls and not difference.memory
    stop = other.run()
    assert (stop.kind, stop.code, other.output) == ("ended", 30, b"1 5 14 30\n")
    stop = machine.run()
    assert (stop.kind, stop.code, machine.output) == ("ended", 31, b"1 5 15 31\n")


def test_an_execution_is_saved_and_opened():
    machine = at_the_wrong_call()
    opened = lemu.Machine.open(machine.save())
    assert opened == machine and opened.position == machine.position
    assert (opened.instruction_set, opened.board) == ("aarch64", "virt")
    assert opened.run().code == 31
    earlier = lemu.Machine.open(machine.save(100))
    assert earlier == machine.fork(at=100)


def test_instructions_have_four_bytes():
    machine = at_the_wrong_call()
    add = machine.address("add")
    instructions = machine.disassemble("add", 8)
    assert [i.size for i in instructions] == [4] * 8
    assert [i.addr for i in instructions] == [add + 4 * number for number in range(8)]
    assert machine.disassemble(count=2) == instructions[:2] == machine.harts[0].disassemble(2)
    first = instructions[0]
    assert machine.read(add, 4) == first.raw.to_bytes(4, "little")
    assert machine.step().text == first.text == str(first)
    # The step that made the call names where it goes.
    assert machine.step_at(machine.position - 2).text == "bl add"


def test_a_system_call_is_an_exception_of_its_class():
    machine = at_the_wrong_call()
    step = system_call_before(machine)
    assert function(machine, step.pc) == "process"
    assert step.text.startswith("svc")
    kind, cause, _ = step.trap
    assert kind == "exception" and cause >> 26 == SYSTEM_CALL
    assert {"esr_el1", "elr_el1", "spsr_el1"} <= set(step.controls)
    assert step.controls["esr_el1"] == cause
    # The system call returns to the instruction after it.
    assert step.controls["elr_el1"] == step.pc + 4

    write = machine.last_write("x0")
    handler = machine.fork(at=write.position)
    assert function(handler, handler.pc) == "handle_exception"
    assert handler.controls["esr_el1"] == cause
    assert "esr_el1" in handler.controls and "mepc" not in handler.controls
    with pytest.raises(KeyError, match="mepc"):
        handler.controls["mepc"]

    process = machine.fork(at=step.position)
    assert function(process, process.pc) == "process"
    assert process.harts[0].privilege == 0
    assert machine.harts[0].privilege == 1
    assert not machine.harts[0].asleep


def test_what_the_board_cannot_take_is_refused():
    machine = at_the_wrong_call()
    assert machine.screen() is None
    with pytest.raises(ValueError, match="virt"):
        machine.send_key("A")
    with pytest.raises(ValueError, match="RISC-V"):
        lemu.Machine(CALLS, rv64=True)
    with pytest.raises(ValueError, match="give no hart"):
        machine.send_interrupt(SERIAL, hart=0)
    # More shared peripheral interrupts than the board has.
    with pytest.raises(ValueError, match="virt"):
        machine.send_interrupt(64)
    riscv = lemu.Machine(SYSTEM, board="nemu")
    for one, other in [(machine, riscv), (riscv, machine)]:
        with pytest.raises(ValueError, match="cannot be compared"):
            one.compare(other)
        assert one != other
    # A board of the other instruction set.
    with pytest.raises(ValueError, match="no board for AArch64 called nemu"):
        lemu.Machine(CALLS, board="nemu")
    with pytest.raises(ValueError, match="toaster"):
        lemu.Machine(CALLS, board="toaster")
    # Nothing of this has changed the machine.
    assert machine == at_the_wrong_call()


def test_one_hart_takes_no_turns():
    machine = lemu.Machine(CALLS)
    assert len(machine.harts) == 1 and machine.hart == 0
    for call in [lambda: machine.give_turn(0), lambda: machine.set_turns(5)]:
        with pytest.raises(ValueError, match="several harts"):
            call()
    for options in [{"turns": 5}, {"seed": 5}]:
        with pytest.raises(ValueError, match="several harts"):
            lemu.Machine(CALLS, **options)


def test_memory_and_registers_are_read_and_changed():
    machine = at_the_wrong_call()
    calls = [machine.last_hit(code="add")]
    while calls[-1] is not None:
        calls.append(machine.last_hit(code="add", before=calls[-1]))
    assert len(calls) == 3 and machine.fork(at=calls[0]).registers["x0"] == 4

    snapshot = machine.snapshot()
    stack = machine.registers["sp"] - 0x100
    machine.write_int(stack, -2, 8)
    assert machine.read_int(stack, 8) == 2**64 - 2 and machine.read(stack, 2) == b"\xfe\xff"
    assert machine.compare(snapshot.fork()).memory == [(stack, 8)]
    assert machine.last_write((stack, 8)).kind == "edit"
    with pytest.raises(IndexError, match="not RAM"):
        machine.read(0, 4)
    # Without translation an address is its own.
    assert machine.translate("add") == machine.address("add")

    machine.registers["x5"] = -1
    assert machine.registers["x5"] == 2**64 - 1
    machine.controls["elr_el1"] = 0x1234
    assert machine.harts[0].controls["elr_el1"] == 0x1234
    machine.pc = "square"
    assert machine.step().pc == machine.address("square")
    stop = snapshot.fork().run_until(lambda m: function(m, m.pc) == "square")
    assert stop.kind == "condition"


@pytest.fixture(scope="module")
def xv6():
    """xv6 on two harts, up to the prompt of its shell, and the position from which
    hart 1 has made its first step. The tests fork it."""
    machine = lemu.Machine(XV6 / "kernel", disk=XV6 / "fs.img", harts=2)
    first = start_hart_1(machine)
    enter(machine, "")
    return machine, first


def start_hart_1(machine):
    """Runs until hart 1 has made its first step, and gives the position of that step.
    It is off until the kernel starts it, where the kernel itself has started."""
    assert [hart.asleep for hart in machine.harts] == [False, True]
    entry = machine.harts[0].pc
    assert machine.run(code=entry).kind == "breakpoint"
    position = machine.position
    assert (machine.hart, machine.harts[1].pc) == (1, entry)
    assert machine.step().hart == 1
    return position


def enter(machine, line):
    """Types a line and runs until the shell asks for the next one."""
    machine.send_serial(line)
    for _ in range(5000):
        assert machine.run(200_000).kind == "limit"
        if machine.output.endswith(b"\n$ "):
            return
    raise AssertionError(machine.output)


def order(machine, steps=300):
    """The harts that make the next steps."""
    return [machine.step().hart for _ in range(steps)]


def test_xv6_boots_on_two_harts(xv6):
    machine, first = xv6
    assert (machine.instruction_set, machine.board, len(machine.harts)) == ("aarch64", "virt", 2)
    assert b"hart 1 starting\n" in machine.output
    assert b"init: starting sh\n" in machine.output
    assert machine.step_at(0).hart == 0
    assert machine.step_at(first).hart == 1
    with pytest.raises(ValueError, match="2 harts: say which one"):
        machine.pc
    # The kernel runs at addresses that its page tables give it.
    hart = machine.harts[machine.hart]
    physical = hart.translate(hart.pc)
    assert physical is not None and physical != hart.pc
    assert machine.read(physical, 4) == hart.disassemble()[0].raw.to_bytes(4, "little")


def test_the_seed_decides_the_order_of_the_harts():
    def started(seed):
        machine = lemu.Machine(XV6 / "kernel", disk=XV6 / "fs.img", harts=2, turns=5, seed=seed)
        start_hart_1(machine)
        return machine

    one, same, other = started(1), started(1), started(2)
    assert one == same
    orders = [order(machine) for machine in (one, same, other)]
    assert set(orders[0]) == {0, 1}
    assert orders[0] == orders[1] and one == same
    assert orders[0] != orders[2]


def test_turns_are_given_and_changed(xv6):
    machine, first = xv6
    start = machine.fork(at=first + 1).snapshot()

    fork = start.fork()
    hart = 1 - fork.hart
    fork.give_turn(hart, 1)
    assert fork.step().hart == hart

    forks = [start.fork() for _ in range(3)]
    for fork, seed in zip(forks, [1, 2, 1], strict=True):
        fork.set_turns(5, seed)
    orders = [order(fork) for fork in forks]
    assert orders[0] != orders[1]
    assert orders[0] == orders[2] and forks[0] == forks[2]
    with pytest.raises(IndexError, match="no hart 2"):
        start.fork().give_turn(2)


def test_the_shell_takes_a_line_and_an_interrupt(xv6):
    machine = xv6[0].fork()
    enter(machine, "ls\n")
    listed = machine.output.decode().split("$ ls\n")[1]
    assert "\nREADME " in listed

    with pytest.raises(ValueError, match="give no hart"):
        machine.send_interrupt(SERIAL, hart=0)
    machine.send_interrupt(SERIAL)
    for _ in range(1_000_000):
        trap = machine.step().trap
        if trap is not None and trap[:2] == ("interrupt", 32 + SERIAL):
            break
    else:
        pytest.fail("the interrupt of the serial line was not taken")


def test_an_execution_of_two_harts_is_saved_and_opened(xv6):
    machine = xv6[0]
    opened = lemu.Machine.open(machine.save())
    assert len(opened.harts) == 2
    assert opened == machine and opened.position == machine.position
    assert opened.output == machine.output
