"""Machines with several harts."""

import lemu
import pytest
from conftest import assemble
from test_machine import BASE, COUNT, ONE_ALONE, SUM, TWO_HARTS

COUNTER = BASE + 0x100
# Each hart adds 1 to a word 100 times, without a lock, and sleeps.
RACE = assemble(
    0x8000_02B7,  # lui t0, 0x80000
    0x0640_0313,  # li t1, 100
    0x1002_A383,  # 1: lw t2, 0x100(t0)
    0x0013_8393,  # addi t2, t2, 1
    0x1072_A023,  # sw t2, 0x100(t0)
    0xFFF3_0313,  # addi t1, t1, -1
    0xFE03_18E3,  # bnez t1, 1b
    0x1050_0073,  # 2: wfi
    0xFFDF_F06F,  # j 2b
)
LOAD, STORE = BASE + 8, BASE + 16


def race(**options):
    machine = lemu.Machine(RACE, harts=2, **options)
    assert machine.run(100_000).kind == "asleep"
    return machine


def test_a_race_is_found_and_followed_back():
    start = lemu.Machine(RACE, harts=2, turns=5).snapshot()
    results = {}
    for seed in range(20):
        fork = start.fork()
        fork.set_turns(5, seed)
        assert fork.run(100_000).kind == "asleep"
        results[seed] = fork.read_int(COUNTER)
        assert fork.read_int(COUNTER) <= 200
    assert len(set(results.values())) > 1
    machine = race(turns=5, seed=min(results, key=results.__getitem__))
    assert machine.read_int(COUNTER) == min(results.values()) < 200

    # Back to a store that did not make the number larger: it lost what the store
    # before it had added.
    writes = (COUNTER, 4)
    store = machine.step_at(machine.last_hit(writes=writes))
    while True:
        before = machine.step_at(machine.last_hit(writes=writes, before=store.position))
        if store.accesses[0].value <= before.accesses[0].value:
            break
        store = before
    assert store.pc == before.pc == STORE and store.hart != before.hart
    # Its hart had loaded the number before the other one stored.
    load = machine.step_at(machine.last_write("t2", store.position, hart=store.hart).position)
    while load.pc != LOAD:
        load = machine.step_at(
            machine.last_write("t2", load.position, hart=store.hart).position
        )
    assert load.hart == store.hart and load.position < before.position
    assert load.accesses[0].value + 1 == store.accesses[0].value


def test_the_same_seed_gives_the_same_run():
    assert race(turns=7, seed=3) == race(turns=7, seed=3)
    # The usual ones, whether they are named or not.
    assert race() == race(turns=300) == race(seed=0) == race(turns=300, seed=0)

    def order(seed):
        machine = lemu.Machine(COUNT, harts=3, turns=2, seed=seed)
        return [machine.step().hart for _ in range(50)]

    assert order(1) == order(1) != order(2)
    assert set(order(1)) == {0, 1, 2}


def test_each_hart_has_its_own_registers():
    machine = lemu.Machine(COUNT, harts=3)
    assert [hart.number for hart in machine.harts] == [0, 1, 2]
    for next in range(3):
        machine.give_turn(next, 1)
        assert machine.hart == next
        for number, hart in enumerate(machine.harts):
            hart.registers["a0"] = 10 * next + number
            hart.controls["mscratch"] = 20 * next + number
            hart.pc = BASE + 4 * number
        for number, hart in enumerate(machine.harts):
            assert hart.registers["a0"] == 10 * next + number
            assert dict(hart.registers.items())["a0"] == 10 * next + number
            assert hart.controls["mscratch"] == 20 * next + number
            assert hart.controls["mhartid"] == number
            assert hart.pc == BASE + 4 * number
            assert hart.disassemble()[0].addr == hart.pc
            assert hart.privilege == 3 and not hart.asleep
            assert hart.translate(BASE) == BASE


def test_who_does_not_name_the_hart_gets_no_answer():
    machine = lemu.Machine(COUNT, harts=2)
    for question in [
        lambda: machine.pc,
        lambda: setattr(machine, "pc", BASE),
        lambda: machine.registers,
        lambda: machine.controls,
        lambda: machine.translate(BASE),
        lambda: machine.disassemble(),
        lambda: machine.send_interrupt(7),
        lambda: machine.last_write("a0"),
        lambda: machine.compare(machine).registers,
        lambda: machine.compare(machine).controls,
    ]:
        with pytest.raises(ValueError, match="2 harts: say which one"):
            question()
    # For what is the same for all, there is no need to.
    assert machine.disassemble(BASE)[0].text == "li a0, 1"
    with pytest.raises(IndexError, match="no hart 2"):
        machine.send_interrupt(7, hart=2)
    with pytest.raises(IndexError, match="no hart 2"):
        machine.last_write("a0", hart=2)
    with pytest.raises(ValueError, match="same memory"):
        machine.last_write(BASE, hart=1)


def test_a_register_was_written_by_its_hart():
    machine = lemu.Machine(COUNT, harts=2, turns=3)
    machine.run(100)
    for number in range(2):
        write = machine.last_write("a0", hart=number)
        step = machine.step_at(write.position)
        assert step.hart == number
        assert step.registers == {"a0": machine.harts[number].registers["a0"]}


def test_a_hart_gets_the_turn():
    machine = lemu.Machine(COUNT, harts=3, turns=4)
    machine.give_turn(2, 9)
    machine.give_turn(1, 5, at=9)
    assert [machine.step().hart for _ in range(14)] == [2] * 9 + [1] * 5
    machine.give_turn(0)
    assert {machine.step().hart for _ in range(200)} == {0}
    # A fork of the past gives the same turns.
    again = machine.fork(at=0)
    again.run(machine.position)
    assert again == machine


def test_a_turn_that_was_scheduled_decides_who_makes_the_step():
    machine = lemu.Machine(COUNT, harts=3, turns=4)
    machine.give_turn(2, 9)
    machine.give_turn(1, 5, at=9)
    machine.harts[1].pc = BASE + 4
    machine.run(9)
    # The condition is asked about the hart that makes the step.
    looking, stepping = machine.fork(), machine.fork()
    assert looking.run_until(lambda m: m.hart == 1).position == 9
    step = stepping.step()
    assert (step.hart, step.pc) == (1, BASE + 4)
    assert step.next == stepping.harts[1].pc
    assert stepping.step_at(9) == step


def test_an_interrupt_is_for_one_hart():
    machine = race()
    assert [hart.asleep for hart in machine.harts] == [True, True]
    machine.harts[1].controls["mie"] = 1 << 7
    machine.send_interrupt(7, hart=0)
    assert [hart.asleep for hart in machine.harts] == [True, True]
    machine.send_interrupt(7, hart=1)
    assert [hart.asleep for hart in machine.harts] == [True, False]
    assert machine.step().hart == 1


def test_harts_and_turns_that_cannot_be_are_refused():
    for harts in [0, 9]:
        with pytest.raises(ValueError, match="harts"):
            lemu.Machine(COUNT, harts=harts)
    for options in [{"turns": 5}, {"seed": 5}]:
        with pytest.raises(ValueError, match="several harts"):
            lemu.Machine(COUNT, **options)
    with pytest.raises(ValueError, match="at least one step"):
        lemu.Machine(COUNT, harts=2, turns=0)
    one, two = lemu.Machine(COUNT), lemu.Machine(COUNT, harts=2)
    for call in [lambda: one.give_turn(0), lambda: one.set_turns(5)]:
        with pytest.raises(ValueError, match="several harts"):
            call()
    with pytest.raises(IndexError, match="no hart 2"):
        two.give_turn(2)
    for call in [lambda: two.give_turn(1, 0), lambda: two.set_turns(0)]:
        with pytest.raises(ValueError, match="at least one step"):
            call()


def test_machines_are_compared_hart_by_hart():
    a = lemu.Machine(COUNT, harts=2)
    b = a.fork()
    assert not a.compare(b) and not any(a.compare(b).harts)
    b.harts[1].registers["a0"] = 5
    b.harts[1].controls["mscratch"] = 6
    difference = a.compare(b)
    assert difference and [bool(hart) for hart in difference.harts] == [False, True]
    assert difference.harts[1].registers == {"a0": (1, 5)}
    assert difference.harts[1].controls == {"mscratch": (0, 6)}
    assert "hart 1" in repr(difference)
    b = a.fork()
    b.set_turns(5, 5)
    assert a.compare(b).other
    with pytest.raises(ValueError, match="numbers of harts"):
        a.compare(lemu.Machine(COUNT))


def test_executions_of_several_harts_are_saved_and_opened():
    machine = race(turns=5, seed=8)
    opened = lemu.Machine.open(machine.save(position=50))
    assert opened.position == 50
    opened.run(100_000)
    assert opened == machine
    # What `lemu run` and `lemu gdb` have saved. In the second one a hart was told
    # to go on alone.
    together, alone = lemu.Machine.open(TWO_HARTS), lemu.Machine.open(ONE_ALONE)
    assert [len(m.harts) for m in (together, alone)] == [2, 2]
    for opened in (together, alone):
        assert lemu.Machine.open(opened.save()) == opened


def test_harts_can_be_printed():
    machine = lemu.Machine(COUNT, harts=2, name="count")
    machine.give_turn(1, 1)
    assert repr(machine) == "<Machine count at 0, hart 1 at 0x80000000>"
    assert repr(machine.harts[1]) == "<Hart 1 at 0x80000000>"
    difference = machine.compare(machine)
    for result in [difference, difference.harts[0], machine.harts[0].registers]:
        assert "object at 0x" not in repr(result)
    assert repr(lemu.Machine(SUM, name="sum")) == "<Machine sum at 0, 0x80000000>"


def test_a_hart_that_is_woken_at_a_breakpoint_stops_there():
    # Each hart sleeps at a place of its own: wfi; j to it.
    code = assemble(*[0x1050_0073, 0xFFDF_F06F] * 2)
    after = BASE + 12
    for at in [None, 10**6]:
        machine = lemu.Machine(code, harts=2)
        machine.harts[1].pc = BASE + 8
        machine.harts[1].controls["mie"] = 1 << 7
        # Hart 1 arrives there first, but hart 0 makes the next step.
        machine.give_turn(1, 1)
        stop = machine.run(100, code=after)
        assert (stop.kind, stop.position, machine.hart) == ("asleep", 2, 0)
        machine.send_interrupt(7, hart=1, at=at)
        for fork in [machine.fork(), machine]:
            stop = fork.run(100, code=after)
            assert (stop.kind, stop.position, fork.hart) == ("breakpoint", 2, 1)
            # Running on from there makes progress.
            assert fork.run(100, code=after).position > 2


def test_a_breakpoint_where_a_hart_was_put_does_not_count():
    # wfi; 1: nop; j 1b
    code = assemble(0x1050_0073, 0x0000_0013, 0xFFDF_F06F)
    for harts in [1, 2]:
        machine = lemu.Machine(code, harts=harts)
        assert machine.run(100, code=BASE + 8).kind == "asleep"
        for hart in machine.harts:
            hart.pc = BASE + 8
        assert machine.run(100, code=BASE + 8).position > harts
