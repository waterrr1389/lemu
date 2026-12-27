# RVBranch for Python

Whole computers as Python values: run them, copy them hundreds of times, change
them, compare them, and ask what happened in their past.

```sh
pip install ./bindings/python      # needs a Rust toolchain; Python 3.10 or newer
```

```python
import rvbranch

machine = rvbranch.Machine("web/programs/system.elf", board="nemu")
machine.run(1_000_000)
machine.send_serial("rename 1 primefinder\r")
stop = machine.run()                              # <Stop ended: ... exit code 1 ...>
print(machine.output.decode())                    # ... kernel panic: exception 5 ...

pointer = machine.address("tasks+0x101c")         # the pointer that was broken
write = machine.last_write((pointer, 4))
print(machine.step_at(write.position))            # the instruction that broke it

other = machine.fork(at=write.position - 100)     # the same past, another future
other.registers["a0"] = 0
print(machine.compare(other))
```

- A `Machine` always remembers its past. `fork(at=position)` goes back;
  what arrived later arrives there again, unless `forget_schedule()` is called.
- `run()` stops at breakpoints (`code=`) and at accesses to memory (`reads=`,
  `writes=`). It does not hold the interpreter lock, so threads run machines in
  parallel, and Ctrl-C works.
- `save()` gives bytes that `Machine.open()` and the web page open.

All of it is described in
[`__init__.pyi`](python/rvbranch/__init__.pyi). `examples/fuzz.py` forks 400
machines from one instant and finds out why some of them panic.

To work on the bindings: `maturin develop` in a virtual environment, then
`pytest`.
