# Contributing

Bug reports, programs that behave differently here than on hardware, and
patches are all welcome.

## Reporting a problem

The most useful report is a program and a position: the file, the command line,
the inputs, and the step at which something goes wrong. Execution is
deterministic, so this is enough to see exactly what you saw.

If a machine disagrees with its specification, name the section, or a reference
that behaves differently (QEMU, Spike, hardware) and how you ran it.

## Building and testing

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Studio is a package of its own with its own toolchain; run the same commands in
`studio/`.

## Before you change something

[docs/architecture.md](docs/architecture.md) states the rules the rest of the
code relies on. The ones broken most easily:

- A machine never looks at the host. Time, input and randomness arrive as
  inputs, or runs stop being repeatable.
- An instruction is defined in one place. An analysis that needs to know what
  an instruction does asks the definition instead of decoding it again.
- The specification decides. Behaviour that another emulator made popular
  belongs in a machine's configuration.

## Changes

- One logical change for each commit, with a
  [Conventional Commits](https://www.conventionalcommits.org) message that says
  why, not only what.
- A fix comes with a test that failed before it. Prefer an independent
  reference over an expectation derived from the code.
- Comments explain intent, constraints and limits. What the code used to be, or
  how it came about, belongs in the commit message.
- A new dependency has to earn its place. The core library has none.
- Test programs from elsewhere keep their licence next to them.
- The README exists in three languages. Change all of them, then run
  `python3 docs/check_translations.py --write`; CI notices a language that was
  left behind. Corrections by native speakers are very welcome.

Contributions are licensed under both the [MIT](LICENSE-MIT) and the
[Apache 2.0](LICENSE-APACHE) licence, as the project is.
