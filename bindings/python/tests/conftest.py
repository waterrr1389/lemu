from pathlib import Path

import pytest

import rvbranch

ROOT = Path(__file__).parents[3]
SYSTEM = ROOT / "web/programs/system-nemu.elf"
SNAKE = ROOT / "web/programs/snake-nemu.elf"
MONITOR = ROOT / "studio/demo/monitor.elf"


@pytest.fixture
def system():
    """A small operating system whose shell waits for a command."""
    machine = rvbranch.Machine(SYSTEM, board="nemu")
    machine.run_until(lambda m: m.output.endswith(b"> "), limit=100_000)
    return machine


def assemble(*words):
    return b"".join(word.to_bytes(4, "little") for word in words)
