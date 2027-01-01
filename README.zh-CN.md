# LeMU

[English](/README.md) · [日本語](/README.ja.md) · **简体中文**

支持反向执行与时间线分支的 RISC-V 与 AArch64 模拟器。

LeMU 是一个将计算机表示为普通值的库。机器可以在任意指令处停止，并可检查、修改、复制、回退，以及与其他机器比较。命令行工具、桌面应用、网页和 Python 绑定均基于同一个库构建。

## 特性

- **完整的状态访问。** 可在任意指令处读取和修改寄存器、控制寄存器、内存、设备与时间。不存在全局状态，单个进程可容纳数百台相互独立的机器。
- **低开销分支。** 内存在写入之前由各机器共享。
- **确定性执行。** 运行结果仅取决于机器状态与输入，不受宿主机时钟和文件的影响。相同的输入产生完全一致的运行过程。
- **反向执行。** 对于已记录的运行，可返回任意指令，查找某个值的最后一次写入，并以不同的输入或状态从该处继续执行。
- **多个 hart。** 最多八个 hart 轮流执行，执行顺序是机器状态的一部分。hart 之间的竞争在每次重放中都会在同一条指令处重现。
- **遵循规范。** 行为以架构规范为准。其他模拟器的约定以独立的机器配置提供。

RISC-V 的支持范围：RV32 与 RV64；IMAFDC、Zicsr 与 Zifencei；机器模式、监管模式与用户模式；Sv32 与 Sv39 地址转换；物理内存保护；异常与中断；最多八个 hart。可运行 xv6、Linux 和 Alpine Linux，单个或多个 hart 均可。

AArch64 的支持范围：Armv8.0 的整数指令以及 CRC32 与 LSE；Armv8.0 的浮点与 Advanced SIMD；EL0 与 EL1；4 KiB 页的地址转换；异常、Generic Timer 与 GICv2 或 GICv3 的中断；最多八个 hart。可运行 xv6 的移植版、[一个小型 Linux](/crates/lemu/tests/aarch64-linux/README.md) 和 [Alpine Linux](/crates/lemu/tests/aarch64-alpine/README.md)，单个或多个 hart 均可。

> **状态。** 各组件均已可用。1.0 之前接口可能变更。库和命令行工具已在 Linux 和 macOS 上经过测试，其他组件仅在 Linux 上经过测试。参见[限制](#限制)。

## 快速开始

安装命令行工具，并启动仓库自带的 xv6：

```sh
cargo install --path crates/lemu-cli      # Rust 1.95 or newer
lemu run web/programs/xv6/kernel --disk web/programs/xv6/fs.img
```

也可以构建网页版：

```sh
rustup target add wasm32-unknown-unknown
web/build.sh
python3 -m http.server --directory web 8000
```

然后打开 <http://localhost:8000>。参见 [web/README.md](/web/README.md)。

## 运行程序

`lemu run` 将终端连接到机器的控制台，并返回程序的退出码：

```sh
lemu run program.elf
lemu run snake-riscv32-nemu.elf --screen
lemu run litenes-riscv32-nemu.elf --limit 400M --screenshot litenes.png
lemu run kernel/kernel --disk fs.img --harts 4 --save run.lemu
```

`--harts` 指定 hart 的数量，`--turns` 和 `--seed` 改变各 hart 的执行顺序。`--save` 将完整的运行过程写入文件，可由 `lemu run`、`lemu debug`、`lemu gdb` 和 Studio 重新打开。

机器类型根据文件自动选择，也可通过 `--machine` 指定。`lemu run --help` 列出可用的机器：

- `nemu` 与 `npc` 用于运行为 [Abstract Machine](https://github.com/NJU-ProjectN/abstract-machine) 构建的程序。
- `virt` 提供与 QEMU 同名机器一致的设备和内存布局，用于运行 [xv6](https://github.com/mit-pdos/xv6-riscv)、Linux 等操作系统。磁盘是机器的一部分：映像文件不会被修改，每个分支拥有各自的磁盘。

AArch64 程序为 ELF 文件或 Linux 内核的 `Image`。其机器为 `virt`，提供与 QEMU 的 AArch64 同名机器一致的设备和内存布局；`virt-gicv3` 与之相同，但以 GICv3 代替 GICv2。`lemu run`、`lemu debug`、`lemu serve` 和 `lemu gdb` 像接受 RISC-V 程序一样接受它，`--disk`、`--harts` 和 `--save` 同样可用。`--initrd` 指定内核的 RAM 磁盘，`--append` 指定内核的命令行：

```sh
lemu run Image --initrd initrd.cpio --append console=ttyAMA0
```

仓库提供 RISC-V 的 [Linux](/crates/lemu/tests/linux/README.md) 和 [Alpine Linux](/crates/lemu/tests/alpine/README.md)，以及 AArch64 的 [Linux](/crates/lemu/tests/aarch64-linux/README.md) 和 [Alpine Linux](/crates/lemu/tests/aarch64-alpine/README.md) 的构建脚本。`lemu nemu` 接受 NEMU 的命令行选项，可在 AM 的 Makefile 中替代 NEMU，参见 [workbench/README.md](/workbench/README.md)。

## 调试

`lemu debug` 记录完整的运行过程，支持正向与反向移动。以下会话定位破坏指针的指令，修复该指针，并在不重新启动的情况下继续执行：

```text
$ lemu debug web/programs/system-nemu.elf
(main at 0) continue 1M
(main at 1,000,000) print *(tasks+0x101c)
0x80003028 = 2147495976 = -2147471320 <tasks+0x2028>
(main at 1,000,000) send rename 1 primefinder\n
(main at 1,000,000) continue
kernel panic: exception 5 at 0x800002f4, address 0x00726570
(main at 1,001,342) last *(tasks+0x101c)
At 1,000,726: 0x80000d38 <rename+0x8>            sb a2, 0(a0)
wrote 0x0 to 0x8000201f <tasks+0x101f> (1 byte)
(main at 1,001,342) goto 1000727
(main at 1,000,727 of 1,001,342) set *(tasks+0x101c) = 0x80003028
This is another future now. The one before the change is `main.2`.
(main at 1,000,727) continue 1M
```

| 命令 | 功能 |
| --- | --- |
| `last` | 查找某个值的最后一次写入 |
| `origin` | 沿每次复制追溯值的来源 |
| `stack` | 显示当前的调用栈 |
| `goto` | 移动到运行过程中的任意位置 |
| `fork`、`compare` | 复制机器；比较两台机器 |
| `blickwinkel` | 显示所有机器的时间线及其分叉位置 |
| `save` | 将完整的运行过程写入文件 |

`help` 列出全部命令。内核及其用户程序的符号从单独的文件加载：

```sh
lemu debug linux.elf --disk disk.img --symbols vmlinux --user-symbols init
```

用户程序的符号仅在运行该程序的进程中有效。参见 `help add-symbols`。

### 使用 GDB

`lemu gdb` 是供 GDB 连接的服务端，用来代替 QEMU 的服务端。GDB 了解源代码、变量和类型，LeMU 则提供回到过去的能力。GDB 的所有反向命令均可使用；设置观察点后执行 `reverse-continue`，会停在最后一次写入该值的位置：

```sh
lemu gdb kernel/kernel --disk fs.img
riscv64-linux-gnu-gdb kernel/kernel -ex 'target remote :1234'      # in another terminal
```

对于 AArch64 程序，请连接面向该架构的 GDB，例如 `aarch64-linux-gnu-gdb`。

在过去修改状态会产生新的时间线分支，原有的分支会保留。`monitor` 将 `last`、`origin` 等命令交给 LeMU 执行。无论 GDB 以何种方式退出，即使是 `kill`，机器及其历史都会保留，供下一个 GDB 连接；`monitor quit` 会结束 LeMU。

使用 `--harts`，或打开包含多个 hart 的运行记录时，每个 hart 对应 GDB 的一个线程。反向执行时所有 hart 一同后退，因此可以从 panic 一直追溯到参与竞争的另一个 hart。

[使用 GDB 调试 xv6](/docs/xv6.md) 是面向 MIT 6.1810 学生的指南（英文），[在 VS Code 中调试 xv6](/docs/vscode.md) 提供编辑器的配置（英文）。

## 自动化接口

`lemu serve` 向其他程序提供相同的功能。每行读取一个 JSON 请求，并以一行作为响应：

```text
{"id": 1, "method": "load", "params": {"path": "program.elf"}}
{"id": 2, "method": "run", "params": {"stops": ["watch *counter"]}}
{"id": 3, "method": "origin", "params": {"location": "a0"}}
```

`help` 方法说明所有可用的方法。该命令同时是 [Model Context Protocol](https://modelcontextprotocol.io) 服务器：

```json
{"mcpServers": {"lemu": {"command": "lemu", "args": ["serve"]}}}
```

它以 `mcp-name: io.github.waterrr1389/lemu` 登记在 [MCP Registry](https://registry.modelcontextprotocol.io) 中。

## Python 绑定

```sh
pip install ./bindings/python
python bindings/python/examples/fuzz.py
```

该示例从同一位置创建 400 个分支，分别发送不同的输入，并报告导致故障的指令。机器是 RISC-V 的还是 AArch64 的，取决于其程序。AArch64 的 Linux 内核同样可以作为程序打开，RAM 磁盘由 `initrd` 给出，命令行由 `append` 给出。参见 [bindings/python/README.md](/bindings/python/README.md)。

## 差分测试

`crates/lemu-difftest` 是用于 RISC-V 处理器仿真的参考模型，可替代 NEMU 或 Spike 的动态库。其自有接口将被测设计的设备读取结果和中断作为输入，因此访问设备的指令同样会被检查，而不是被跳过。参见 [crates/lemu-difftest/README.md](/crates/lemu-difftest/README.md)。

## 库

```rust,no_run
use lemu::{Computer, Program, Stop, riscv::Input};

let program = Program::load("kernel.elf", &std::fs::read("kernel.elf")?)?;
let schedule = program.symbols.find("schedule").ok_or("no such symbol")?.addr;

// Run to an interesting instant and set it aside.
let mut machine = program.machine()?;
let stop = machine.run_until(10_000_000, |m| m.pc() == schedule);
assert_eq!(stop, Stop::Met);
let past = machine.snapshot();

// Two futures of the same past.
let (mut timer, mut external) = (past.fork(), past.fork());
assert!(timer.send(Input::Interrupt { hart: 0, cause: 7 }));
assert!(external.send(Input::Interrupt { hart: 0, cause: 11 }));
timer.run(1_000_000);
external.run(1_000_000);
println!("{:#x} {:#x}", timer.pc(), external.pc());

// Neither touched the past, nor the other.
assert!(machine == past.fork());
# Ok::<(), Box<dyn std::error::Error>>(())
```

该库没有外部依赖，也不包含 `unsafe` 代码。`Observer` 可接收每条指令、寄存器写入、内存访问和异常；未使用 `Observer` 的运行不产生相应开销。

## Studio

`studio/` 是一个桌面应用，用于控制运行中的机器，并显示其状态、历史与分支：

```sh
cd studio
cargo run --release --locked                      # choose an example, such as xv6
cargo run --release --locked -- path/to/prog.elf
cargo run --release --locked -- kernel fs.img      # an operating system and its disk
cargo run --release --locked -- --harts 4 kernel fs.img
cargo run --release --locked -- failed.lemu         # a run that `lemu run --save` wrote
cargo run --release --locked -- Image --initrd initrd.cpio --append console=ttyAMA0
cargo run --release --locked -- linux.elf disk.img --symbols vmlinux --user-symbols init
```

最后一条命令添加由另一文件加载的内核以及用户程序的符号。AArch64 的程序和保存的运行记录以同样的方式打开；倒数第二条命令启动 AArch64 的内核，并指定其 RAM 磁盘和命令行。在 Linux 上需要 Vulkan 驱动。

## 测试

`cargo test --workspace` 包含两种寄存器宽度的 [riscv-tests](https://github.com/riscv-software-src/riscv-tests)，以及以 QEMU 的输出为期望结果的 AArch64 程序。耗时较长的测试需单独运行：

```sh
# random programs against QEMU after every step; needs qemu-system-riscv32 and 64
cargo test --release --test lockstep -- --ignored
# the devices of `virt` and `virt-gicv3` against QEMU's; needs qemu-system-riscv64 and aarch64
cargo test --release --test devices -- --ignored
# random programs for AArch64 against QEMU after every step; needs qemu-system-aarch64
cargo test --release --test aarch64_lockstep -- --ignored
# a pointer broken a billion steps before the panic, found and repaired
cargo test --release --test long_run -- --ignored --nocapture
```

## 限制

- 不支持 RISC-V 的向量扩展。
- 不支持网络设备。
- 网页只支持一个 hart。
- 在 Armv8.0 的可选特性和后续版本的特性中，AArch64 只支持 CRC32 与 LSE，因此没有加密指令、半精度算术运算和 SVE。
- `lemu nemu` 和差分测试仅支持 RISC-V。
- 不支持 Windows。

## 文档

- [架构](/docs/architecture.md)
- [记录与历史](/docs/history.md)
- [使用 GDB 调试 xv6](/docs/xv6.md)
- [在 VS Code 中调试 xv6](/docs/vscode.md)
- [贡献指南](/CONTRIBUTING.md)
- [更新日志](/CHANGELOG.md)

## 许可证

本项目采用 [MIT](/LICENSE-MIT) 或 [Apache 2.0](/LICENSE-APACHE) 许可证，可任选其一。
