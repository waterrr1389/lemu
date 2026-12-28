# Litmus tests

`published/` has 30 small programs from
[litmus-tests-riscv](https://github.com/litmus-tests/litmus-tests-riscv) with
their licence, and in `herd.logs` the results that are published for them. They
run with `cargo test`.

All programs that have results, but for a few that the test names, run in about
half a minute from a checkout of the same commit:

```sh
git init /tmp/litmus
git -C /tmp/litmus fetch --depth 1 \
    https://github.com/litmus-tests/litmus-tests-riscv \
    08728edcd99c7e1819d2d4c6789df6d5299ccb69
git -C /tmp/litmus checkout FETCH_HEAD
LEMU_LITMUS=/tmp/litmus cargo test --release -p lemu-emulator --test litmus -- --ignored
```

`LEMU_LITMUS` has to be an absolute path, since tests run in the directory of
their package.
