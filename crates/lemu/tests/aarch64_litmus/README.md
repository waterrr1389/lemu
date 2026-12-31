# Litmus tests for AArch64

`published/` has programs from
[herdtools7](https://github.com/herd/herdtools7),
`herd/tests/instructions/AArch64`, with their licence. Next to each is what herd7
computed for it from the memory model of the architecture. They run with
`cargo test`, in every order of their steps, and have to show exactly these results.

## Which programs are here

LeMU executes one instruction after the other, so it shows what sequential
consistency allows. The architecture allows more, unless a program orders its
accesses. The programs here are those in which several cores access the same
variable, and any two accesses of a core that follow each other

- are ordered by a barrier, a release store or a dependency, or
- are to the same place.

This was decided from the text of the programs, not from what LeMU shows.

| Program | What orders the accesses of a core |
| --- | --- |
| `A181`, `A182` | the address of the second is read by the first |
| `A44`, `L031` | one place, with an exclusive load and store |
| `A264` | one place, with `SWP` |
| `L056`, `L057` | one place, with `CASP` and a store to half of it |
| `AK001` | `STLR`; one place, then a branch before a store |
| `AK002` | `STLR`; one place, then a branch and `ISB` before a load |
| `L002` | `DMB SY`; a branch and `ISB` before a load |
| `L027` | `DMB ST`; a branch and `ISB` before a load |
| `L041` | `DSB ST` |

## All programs

The other programs have one core, or may show more than LeMU does. For all that the
parser can read, a second test checks that nothing is shown that the model forbids.
It takes some seconds, from the same commit:

```sh
git init /tmp/herdtools7
git -C /tmp/herdtools7 fetch --depth 1 \
    https://github.com/herd/herdtools7 \
    e7dcf86ddfb724aa3b4f9463c1e89e36648c9f73
git -C /tmp/herdtools7 checkout FETCH_HEAD
LEMU_LITMUS_AARCH64=/tmp/herdtools7/herd/tests/instructions/AArch64 \
    cargo test --release -p lemu-emulator --test aarch64_litmus -- --ignored --nocapture
```

It prints the names of the programs that it cannot read: those with instructions
that LeMU or the assembler of the test does not have, with other variants of the
model, or with a notation that few of them use. `L024` is left out because it has
2.7 million orders.
