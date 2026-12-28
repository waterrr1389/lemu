# RISC-V test programs

`bin` holds programs built by `build.sh` from
[riscv-tests](https://github.com/riscv-software-src/riscv-tests) at commit
`d11abcf43810c3f3abcb3e033d4b7de165cd07e7`: the groups ui, um, ua, uf, ud, uc, mi and si for both register widths. They are
covered by [LICENSE](LICENSE). `cargo test --test riscv_tests` runs them.
