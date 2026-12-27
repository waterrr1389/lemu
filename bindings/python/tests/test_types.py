"""The type hints describe what the module really has, and the example obeys them."""

import subprocess
import sys
from pathlib import Path

import pytest

pytest.importorskip("mypy")
PACKAGE = Path(__file__).parents[1]


@pytest.mark.parametrize("command", [["mypy.stubtest", "rvbranch"], ["mypy", "--strict", "examples"]])
def test_type_hints(command):
    done = subprocess.run(
        [sys.executable, "-m", *command], cwd=PACKAGE, capture_output=True, text=True, check=False
    )
    assert done.returncode == 0, done.stdout + done.stderr
