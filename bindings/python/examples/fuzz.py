"""Finds out which names break the small system in web/programs.

Hundreds of machines are forked from one instant, in which the shell waits for
a command. Each gets another name to give to a task. The ones that panic are
then asked which instruction caused it.

    python examples/fuzz.py
"""

import os
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import rvbranch

SYSTEM = Path(__file__).parents[3] / "web/programs/system-nemu.elf"
FORKS = 400


def main() -> None:
    machine = rvbranch.Machine(SYSTEM, board="nemu")
    machine.run_until(lambda m: m.output.endswith(b"> "))
    prompt = machine.snapshot()
    print(f"{machine} waits for a command")

    def attempt(number: int) -> tuple[int, rvbranch.Machine, rvbranch.Stop]:
        length = 1 + number % 20
        fork = prompt.fork()
        # Not all at once: the timer interrupts each of them somewhere else.
        fork.run(number * 7)
        fork.send_serial(f"rename 1 {'x' * length}\r")
        return length, fork, fork.run(2_000_000)

    # Runs release the interpreter lock, so threads use all processors.
    with ThreadPoolExecutor(os.cpu_count()) as pool:
        attempts = list(pool.map(attempt, range(FORKS)))

    panics = [(length, fork) for length, fork, stop in attempts if stop.code == 1]
    lengths = sorted({length for length, _ in panics})
    print(f"{len(panics)} of {FORKS} forks panicked, with names of {lengths} letters")

    pointer = machine.address("tasks+0x101c")
    causes: Counter[str] = Counter()
    for _, fork in panics:
        step = fork.step_at(fork.last_write((pointer, 4)).position)
        causes[f"{fork.label(step.pc)}: {step.text}"] += 1
    print("The pointer to the next task was last written by")
    for cause, count in causes.most_common():
        print(f"  {count:4}  {cause}")

    healthy = next(fork for length, fork, stop in attempts if stop.code is None)
    difference = healthy.compare(panics[0][1])
    print(f"A healthy and a broken one: {difference}")


if __name__ == "__main__":
    main()
