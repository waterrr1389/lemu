import copy
import signal
import threading
from pathlib import Path

import pytest
import lemu
from conftest import MONITOR, SNAKE, SYSTEM, assemble

BASE = 0x8000_0000

COUNT = assemble(
    0x0010_0513,  # li a0, 1
    0x0015_0513,  # addi a0, a0, 1
    0xFFDF_F06F,  # j .-4
)
SUM = assemble(
    0x1000_02B7,  # lui t0, 0x10000
    0x0002_A303,  # lw t1, 0(t0)
    0x0002_A383,  # lw t2, 0(t0)
    0x0073_0533,  # add a0, t1, t2
    0x0010_0073,  # ebreak
)
ILLEGAL = assemble(0xFFFF_FFFF)
# Writes to each of 256 pages again and again, so that every snapshot of its past
# shares none of them with the one before it.
PAGES = assemble(
    0x8010_02B7,  # lui t0, 0x80100
    0x8020_0337,  # lui t1, 0x80200
    0x0000_13B7,  # lui t2, 1
    0x0002_8E13,  # mv t3, t0
    0x00AE_2023,  # sw a0, 0(t3)
    0x0015_0513,  # addi a0, a0, 1
    0x007E_0E33,  # add t3, t3, t2
    0xFE6E_1AE3,  # bne t3, t1, .-12
    0xFEDF_F06F,  # j .-20
)
MIB = 1 << 20
# Saved by `lemu run --harts 2`, and by `lemu gdb` while one hart went on alone.
TWO_HARTS = bytes.fromhex(
    "4c454d55040968617274732e62696e10b7130080130e10002fa0c3016f000000"
    "0562617369630000000205010000c801c80100b8822b832e176532"
)
ONE_ALONE = bytes.fromhex(
    "4c454d55040968617274732e62696e10b7130080130e10002fa0c3016f000000"
    "0562617369630000000205010001000a01ffffffffffffffffff011e1e0024baac27a892af7d"
)


def test_a_program_comes_from_a_path_or_from_bytes():
    from_path = lemu.Machine(SYSTEM, board="nemu")
    from_text = lemu.Machine(str(SYSTEM), board="nemu")
    from_bytes = lemu.Machine(SYSTEM.read_bytes(), board="nemu", name="other")
    assert from_path == from_text == from_bytes
    assert (from_path.name, from_bytes.name) == ("system-nemu.elf", "other")
    assert set(lemu.BOARDS["riscv"]) >= {"basic", "nemu", "npc"}


def test_what_cannot_be_loaded_is_refused():
    with pytest.raises(OSError, match="nowhere"):
        lemu.Machine("/nowhere.elf")
    with pytest.raises(ValueError, match="empty"):
        lemu.Machine(b"")
    with pytest.raises(ValueError, match="toaster"):
        lemu.Machine(COUNT, board="toaster")


def test_registers_are_a_mapping():
    machine = lemu.Machine(COUNT)
    machine.registers["a0"] = -1
    assert machine.registers["a0"] == 0xFFFF_FFFF
    assert dict(machine.registers)["a0"] == 0xFFFF_FFFF
    assert len(machine.registers) == 32 and "a0" in machine.registers
    assert "x99" not in machine.registers and None not in machine.registers
    with pytest.raises(KeyError):
        machine.registers["x99"]
    with pytest.raises(OverflowError):
        machine.registers["a0"] = 1 << 32
    with pytest.raises(ValueError):
        machine.registers["zero"] = 1
    machine.controls["mscratch"] = 5
    assert machine.controls["mscratch"] == 5


def test_64_bit_registers():
    machine = lemu.Machine(COUNT, rv64=True)
    machine.registers["a0"] = (1 << 64) - 1
    assert machine.bits == 64
    assert machine.registers["a0"] == (1 << 64) - 1


def test_memory():
    machine = lemu.Machine(COUNT)
    assert machine.read(BASE, len(COUNT)) == COUNT
    machine.write(BASE + 0x100, b"abc")
    assert machine.read_int(BASE + 0x100, 2) == 0x6261
    machine.write_int(BASE + 0x100, -2)
    assert machine.read_int(BASE + 0x100) == 0xFFFF_FFFE
    for addr, size in [(0, 1), (BASE - 1, 2), (BASE, 1 << 40), ((1 << 64) - 1, 2)]:
        with pytest.raises(IndexError):
            machine.read(addr, size)
    with pytest.raises(IndexError):
        machine.write(0, b"x")
    with pytest.raises(OverflowError):
        machine.write_int(BASE, 256, 1)


def test_a_step_tells_what_it_did(system):
    system.send_serial("rename 1 other\r")
    system.run(1_000_000, code="rename")
    step = system.step()
    assert step.pc == system.address("rename")
    assert step.text.startswith("lbu")
    [access] = step.accesses
    assert (access.kind, access.size) == ("load", 1)
    assert step.registers == {"a2": access.value}
    assert step.next == system.pc
    assert system.step_at(step.position) == step


def test_why_a_run_ends():
    machine = lemu.Machine(COUNT)
    assert machine.run(10).kind == "limit"
    assert machine.position == 10
    assert machine.run(code=BASE + 4).kind == "breakpoint"
    # The breakpoint it stands on does not stop it again at once.
    before = machine.position
    machine.run(code=BASE + 4)
    assert machine.position == before + 2

    stop = lemu.Machine(ILLEGAL).run(100)
    assert stop.kind == "fault" and "illegal instruction" in str(stop)
    with pytest.raises(lemu.Stopped) as stopped:
        lemu.Machine(ILLEGAL).step()
    assert stopped.value.args[0].kind == "fault"


def test_answers_go_to_reads_in_order():
    machine = lemu.Machine(SUM)
    stop = machine.run()
    assert (stop.kind, stop.access.addr, stop.access.size) == ("answer", 0x1000_0000, 4)
    machine.answer(40, 2)
    stop = machine.run()
    assert (stop.kind, stop.code) == ("ended", 42)


def test_a_condition_may_look_at_the_machine():
    machine = lemu.Machine(COUNT)
    assert machine.run_until(lambda m: m.registers["a0"] == 7).kind == "condition"
    assert machine.registers["a0"] == 7
    assert machine.run_until(lambda m: False, limit=5).kind == "limit"

    def broken(_):
        raise RuntimeError("no")

    with pytest.raises(RuntimeError, match="no"):
        machine.run_until(broken)
    assert machine.run(1).kind == "limit"


def test_input_the_machine_cannot_take_is_refused():
    machine = lemu.Machine(COUNT, board="basic")
    with pytest.raises(ValueError, match="basic"):
        machine.send_serial("x")
    with pytest.raises(ValueError, match="no key"):
        lemu.Machine(SNAKE, board="nemu").send_key("ANY")


def test_forks_are_independent(system):
    snapshot = system.snapshot()
    futures = []
    for command in ["echo one\r", "echo two\r"]:
        machine = snapshot.fork()
        machine.send_serial(command)
        machine.run(20_000)
        futures.append(machine)
    one, two = futures
    assert b"one" in one.output and b"two" in two.output
    assert system == snapshot.fork() == copy.copy(system) == copy.deepcopy(system)
    assert one != two and one != "one"


def test_a_fork_of_the_past_repeats_it_until_told_otherwise(system):
    before = system.position
    system.send_serial("echo one\r")
    system.run(20_000)
    again = system.fork(at=before)
    assert again.position == before and b"\none\n" not in again.output
    again.run(20_000)
    assert again == system

    other = system.fork(at=before)
    other.forget_schedule()
    other.send_serial("echo two\r", at=before + 100)
    other.run(20_000)
    assert b"\ntwo\n" in other.output and b"\none\n" not in other.output
    with pytest.raises(IndexError):
        system.fork(at=system.position + 1)
    with pytest.raises(ValueError, match="past"):
        system.send_serial("x", at=0)


def test_snapshots_take_no_more_memory_than_they_may():
    machine = lemu.Machine(PAGES)
    texts = [instruction.text for instruction in machine.disassemble(count=9)]
    assert texts[4] == "sw a0, 0(t3)" and texts[7:] == ["bne t3, t1, 0x80000010", "j 0x8000000c"]
    machine.run(60_000_000)
    assert machine.snapshot_bytes > 8 * MIB
    early, late = machine.fork(at=9_000_000), machine.fork(at=59_000_000)
    step = machine.step_at(30_000_000)

    machine.set_snapshot_memory(3 * MIB)
    assert MIB < machine.snapshot_bytes <= 3 * MIB
    machine.run(60_000_000)
    assert MIB < machine.snapshot_bytes <= 3 * MIB
    # Several snapshots fit, and a write to every page between two of them.
    assert machine.snapshot_bytes > 2 * 256 * 4096
    assert machine.fork(at=9_000_000) == early and machine.fork(at=59_000_000) == late
    assert str(machine.step_at(30_000_000)) == str(step)
    assert machine.last_write("t2").position == 2

    # The latest one stays, to go back a little from.
    machine.set_snapshot_memory(0)
    assert 0 < machine.snapshot_bytes < 2 * MIB
    machine.run(20_000_000)
    assert 0 < machine.snapshot_bytes < 2 * MIB
    assert machine.fork(at=9_000_000) == early and machine.fork(at=59_000_000) == late
    with pytest.raises(OverflowError):
        machine.set_snapshot_memory(-1)


def test_a_fork_has_the_limit_of_its_origin_until_it_gets_its_own():
    machine = lemu.Machine(PAGES)
    assert machine.snapshot_bytes == 0
    machine.set_snapshot_memory(3 * MIB)
    machine.run(30_000_000)
    snapshot = machine.snapshot()
    forks = [machine.fork(), machine.fork(at=10_000_000), snapshot.fork(), copy.copy(machine)]
    for fork in forks:
        fork.run(60_000_000)
        assert MIB < fork.snapshot_bytes <= 3 * MIB

    fork = forks[0]
    held = machine.snapshot_bytes
    fork.set_snapshot_memory(0)
    assert fork.snapshot_bytes < machine.snapshot_bytes == held
    fork.set_snapshot_memory(1 << 40)
    fork.run(60_000_000)
    assert fork.snapshot_bytes > 8 * MIB
    machine.run(60_000_000)
    assert machine.snapshot_bytes <= 3 * MIB

    # A saved execution does not tell what its machine was allowed.
    assert lemu.Machine.open(machine.save()).snapshot_bytes > 8 * MIB


def test_a_panic_is_traced_back_to_its_cause(system):
    system.send_serial("rename 1 primefinder\r")
    stop = system.run()
    assert (stop.kind, stop.code) == ("ended", 1)
    assert b"kernel panic: exception 5" in system.output

    pointer = system.address("tasks+0x101c")
    assert system.read(pointer, 4) == b"der\0"
    write = system.last_write((pointer, 4))
    assert write.kind == "step"
    step = system.step_at(write.position)
    assert system.label(step.pc).startswith("rename")
    assert step.accesses[0].addr == pointer + 3
    assert system.last_hit(writes=(pointer, 4)) == write.position
    # The function starts with its loop. Go back to the first time around.
    call = system.last_hit(code="rename")
    while call - (earlier := system.last_hit(code="rename", before=call)) < 10:
        call = earlier
    assert call < write.position

    fixed = system.fork(at=call)
    fixed.forget_schedule()
    fixed.write(fixed.registers["a1"] + 7, b"\0")
    assert fixed.run(1_000_000).kind != "ended"
    fixed.send_serial("ps\r")
    fixed.run(100_000)
    assert b"primefi\n" in fixed.output


def test_edits_are_part_of_the_past(system):
    system.registers["s11"] = 77
    write = system.last_write("s11")
    assert (write.kind, write.position) == ("edit", system.position)
    assert system.last_write("s11", before=0).kind == "start"


def test_watching_memory(system):
    stop = system.fork().run(1_000_000, writes="uptime")
    assert (stop.kind, stop.access.kind) == ("watch", "store")
    assert stop.access.addr == system.address("uptime")


def test_comparison(system):
    a, b = system.fork(), system.fork()
    assert not a.compare(b)
    b.registers["a0"] = a.registers["a0"] ^ 1
    b.write("primes_found", b"\1\2")
    difference = a.compare(b)
    assert difference
    assert list(difference.registers) == ["a0"]
    assert difference.memory == [(system.address("primes_found"), 2)]
    b = system.fork()
    b.send_serial("x")
    difference = a.compare(b)
    assert difference and difference.other
    with pytest.raises(ValueError):
        a.compare(lemu.Machine(COUNT, rv64=True))


def test_saved_executions(system):
    here = system.position
    system.send_serial("ps\r")
    system.run(20_000)
    data = system.save(position=here)
    opened = lemu.Machine.open(data)
    assert opened == system.fork(at=here)
    opened.run(system.position - here)
    assert opened == system
    with pytest.raises(ValueError):
        lemu.Machine.open(data[:-1])
    with pytest.raises(ValueError, match="steps"):
        lemu.Machine.open(data, limit=10)


@pytest.mark.parametrize("saved", [TWO_HARTS, ONE_ALONE], ids=["all", "alone"])
def test_a_saved_execution_is_no_program(saved, tmp_path):
    path = tmp_path / "harts.lemu"
    path.write_bytes(saved)
    for program in [saved, path]:
        for board in [None, "virt"]:
            with pytest.raises(ValueError, match="saved execution"):
                lemu.Machine(program, board=board)


def test_saving_keeps_what_has_not_arrived():
    machine = lemu.Machine(SUM)
    machine.answer(40, 2)
    machine.run(1)
    opened = lemu.Machine.open(machine.save())
    assert opened.run().code == 42


def test_a_disk():
    programs = Path(__file__).parents[3] / "web" / "programs" / "xv6"
    machine = lemu.Machine(programs / "kernel", disk=programs / "fs.img")
    assert machine.board == "virt"
    machine.run(60_000_000)
    machine.send_serial("cat README\n")
    machine.run(10_000_000)
    assert b"xv6 is a re-implementation" in machine.output
    # The kernel is mapped to where it is.
    main = machine.translate("main")
    assert main is not None and machine.translate(main) == main
    assert machine.translate(0x4000_0000) is None
    with pytest.raises(ValueError, match="disk"):
        lemu.Machine(SUM, board="basic", disk=b"x")


def test_the_screen():
    machine = lemu.Machine(SNAKE, board="nemu")
    while machine.screen().frames < 2:
        machine.run(100_000)
    screen = machine.screen()
    assert (screen.width, screen.height) == (400, 300)
    assert len(screen.pixels) == 3 * 400 * 300
    assert screen.pixels[:3] == bytes([0x2A, 0x32, 0x3A])
    machine.send_key("UP")
    before = screen.pixels
    machine.run(200_000)
    assert machine.screen().pixels != before
    assert lemu.Machine(COUNT, board="basic").screen() is None


def test_disassembly():
    machine = lemu.Machine(MONITOR)
    [first, second] = machine.disassemble("read_input", 2)
    assert (first.text, first.size) == ("lui a0, 0x10000", 4)
    assert second.addr == first.addr + 4
    assert machine.disassemble()[0].addr == machine.pc
    with pytest.raises(IndexError):
        machine.disassemble(0)
    with pytest.raises(KeyError):
        machine.address("nothing")


def test_machines_run_in_parallel_threads():
    machines = [lemu.Machine(COUNT) for _ in range(4)]
    threads = [threading.Thread(target=m.run, args=(3_000_000,)) for m in machines]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    assert len({m.registers["a0"] for m in machines}) == 1


@pytest.mark.skipif(not hasattr(signal, "setitimer"), reason="needs a timer signal")
def test_an_endless_run_can_be_interrupted():
    def interrupt(*_):
        raise KeyboardInterrupt

    machine = lemu.Machine(COUNT)
    old = signal.signal(signal.SIGALRM, interrupt)
    signal.setitimer(signal.ITIMER_REAL, 0.2)
    try:
        with pytest.raises(KeyboardInterrupt):
            machine.run()
    finally:
        signal.signal(signal.SIGALRM, old)
    position = machine.position
    assert position > 0
    machine.run(1)
    assert machine.position == position + 1


def test_every_result_can_be_printed(system):
    results = [system, system.snapshot(), system.registers, system.step(), system.run(1)]
    results += [system.last_write("sp"), system.disassemble()[0], system.screen()]
    results += [system.compare(system), system.controls]
    for result in results:
        assert "object at 0x" not in repr(result)


def test_floating_point_registers_have_64_bits_on_every_machine():
    machine = lemu.Machine(MONITOR, board="virt")
    assert machine.bits == 32
    machine.registers["fa0"] = 0x3FF8_0000_0000_0000
    assert machine.registers["fa0"] == 0x3FF8_0000_0000_0000
    machine.registers["fa0"] = -1
    assert machine.registers["fa0"] == (1 << 64) - 1


def test_machines_with_different_registers_are_compared_by_name():
    virt = lemu.Machine(MONITOR, board="virt")
    basic = lemu.Machine(MONITOR, board="basic")
    virt.registers["s1"] = basic.registers["s1"] + 1
    virt.controls["mscratch"] = 5
    virt.pc = virt.pc + 4
    difference = virt.compare(basic)
    assert difference.registers["s1"] == (virt.registers["s1"], basic.registers["s1"])
    assert difference.registers["pc"] == (virt.pc, basic.pc)
    for name, values in difference.controls.items():
        assert values == (virt.controls[name], basic.controls[name])
    assert difference.controls["mscratch"] == (5, 0)
    assert "ft0" not in difference.registers


def test_the_next_instruction_is_found_under_virtual_memory():
    machine = lemu.Machine(assemble(0x3020_0073), board="virt", rv64=True)  # mret
    large_page = (BASE >> 12 << 10 | 0xCF).to_bytes(8, "little")
    machine.write(BASE + 0x1000 + 8, large_page)
    # c.nop, and li a0, 5 in two pages
    machine.write(BASE + 0x2FFC, bytes.fromhex("0100 1305 5000"))
    for name, value in {
        "pmpaddr0": -1,
        "pmpcfg0": 0x1F,
        "satp": 8 << 60 | (BASE + 0x1000) >> 12,
        "mstatus": 1 << 11,
        "mepc": 0x4000_2FFC,
    }.items():
        machine.controls[name] = value
    machine.step()
    assert machine.pc == 0x4000_2FFC
    texts = [str(instruction) for instruction in machine.disassemble(count=2)]
    assert texts == ["nop", "li a0, 5"]
    assert [machine.step().text for _ in range(2)] == texts


def test_a_stop_tells_where_the_machine_is():
    # lui t0, 0x100; li t1, 0x5555; sw t1, 0(t0), which switches the machine off
    program = assemble(0x0010_02B7, 0x0000_5337, 0x5553_0313, 0x0062_A023)
    runs = [lemu.Machine(program, board="virt") for _ in range(3)]
    by_condition = runs[0].run_until(lambda _: False)
    assert (by_condition.kind, by_condition.position) == ("ended", runs[0].position)
    assert runs[1].run() == by_condition
    runs[2].run(3)
    with pytest.raises(lemu.Stopped) as stopped:
        runs[2].step()
    assert stopped.value.args[0] == by_condition
