# LeMU

[English](README.md) · [日本語](README.ja.md) · **简体中文**

一个可以倒流、可以分叉时间线的 RISC-V 模拟器。

它是一个库。在这个库里，一台计算机就是一个普通的值：可以运行，可以在任何地方停下，可以复制、修改，让各个副本继续运行，再比较它们各自变成了什么样。命令行、桌面窗口、网页和 Python 用的都是同一个库。

- **完整的状态都在你手里。** 在任何一条指令处，都能读取和修改寄存器、控制寄存器、内存、设备和时间。没有全局状态，所以一个进程里可以有几百台互不相干的机器。
- **复制很便宜。** 机器之间共享内存，直到其中一台写入为止。从同一时刻分叉出三百个未来是很平常的事。
- **严格可重复。** 执行只取决于机器的状态和送给它的输入，与宿主机的时钟和文件无关。相同的输入得到逐位相同的运行过程。
- **过去可以追查。** 保留历史的代价很小。可以回到任意一条指令，问某个值最后是谁写的，再从那里换一种走法继续。
- **以规范为准。** 其他模拟器的约定做成了现成的机器，由你来选，而不是用着用着才发现的偏差。

RISC-V 是第一个支持的架构：RV32 和 RV64，IMAFDC 以及 Zicsr 和 Zifencei，机器模式、监管模式和用户模式，Sv32 和 Sv39 地址转换，物理内存保护，异常和中断。

> **当前状态。** 库、命令行、网页和 Studio 现在都能用，接口还会变动。另见[还没有的功能](#还没有的功能)。

## 在浏览器里试试

```sh
rustup target add wasm32-unknown-unknown
web/build.sh
python3 -m http.server --directory web 8000
```

打开 <http://localhost:8000>。第一个程序是一个带 shell 的小系统，里面有一个 bug：输入 `rename 1 primefinder`，看着内核崩溃，再找出是哪条指令弄坏了它的任务链表。在贪吃蛇里，暂停后点一个像素，就能看到它是谁画的。在 xv6 里，先输入几条命令，再点控制台上方的某一条：你会回到输入它之前，可以改输别的，而两个未来都会保留。[网页的详细说明](web/README.md)。

## 运行程序

```sh
cargo install --path crates/lemu-cli      # Rust 1.95 or newer
lemu run program.elf
```

终端就是这台机器的控制台，退出码就是程序的退出码。用哪种机器由文件决定；`--machine` 可以另选一种，`lemu run --help` 会列出全部。

为 [Abstract Machine](https://github.com/NJU-ProjectN/abstract-machine) 编写的程序可以直接运行，键盘和屏幕都在终端里：

```sh
lemu run snake-riscv32-nemu.elf --screen
lemu run litenes-riscv32-nemu.elf --limit 400M --screenshot litenes.png
```

操作系统运行在 `virt` 上，这种机器的设备和地址与 QEMU 的相同。仓库自带 [xv6](https://github.com/mit-pdos/xv6-riscv)，大约一秒就能进入 shell：

```sh
lemu run web/programs/xv6/kernel --disk web/programs/xv6/fs.img
```

磁盘属于机器本身，所以原来的文件不会改变，每个分叉、过去的每个位置也都有自己的磁盘。

Linux 也能运行，直到完整的发行版：[Alpine](crates/lemu/tests/alpine/README.md) 可以使用自己的软件包，例如 Python 和 SQLite。内核和磁盘不在仓库里，由脚本构建。

`lemu nemu` 接受 NEMU 的命令行选项，所以 AM 的 Makefile 可以用它代替 NEMU。

## 查明发生了什么

`lemu debug` 用命令来控制程序的运行，按 Ctrl+C 可以暂停。每次运行都会被记录，所以既能前进，也能后退。下面是网页上那个小系统的 bug，不用重新开始就能找到并修好：

```text
$ lemu debug web/programs/system-nemu.elf
(main at 0) continue 1M
(main at 1,000,000) print *(tasks+0x101c)          the pointer to the next task
0x80003028 = 2147495976 = -2147471320 <tasks+0x2028>
(main at 1,000,000) send rename 1 primefinder\n
(main at 1,000,000) continue
kernel panic: exception 5 at 0x800002f4, address 0x00726570
(main at 1,001,342) last *(tasks+0x101c)           who wrote it last?
At 1,000,726: 0x80000d38 <rename+0x8>            sb a2, 0(a0)
wrote 0x0 to 0x8000201f (1 byte)
(main at 1,001,342) goto 1000727
(main at 1,000,727 of 1,001,342) set *(tasks+0x101c) = 0x80003028
This is another future now. The one before the change is `main.2`.
(main at 1,000,727) continue 1M                    and the system lives on
```

`stack` 显示一路走到这里的调用，`origin` 逐次追溯一个值从哪里复制而来，`save FILE` 把整个运行过程存下来，以后再看或交给别人。`blickwinkel` 从上方俯瞰所有机器，以及它们从哪里分开。`help` 列出所有命令。`lemu run --debug` 在程序结束后打开调试器，`lemu run --save FILE` 则把运行过程存下来供它使用。不带 `--batch` 时，`lemu nemu` 也会打开它，而且它认识 NEMU 调试器的命令。

操作系统和它的程序，名字放在另外的文件里：

```sh
lemu debug linux.elf --disk disk.img --symbols vmlinux --user-symbols init
```

这样 `break start_kernel` 和 `break init:main` 就能用了，`stack` 也能从磁盘驱动经过系统调用，一直追到发起它的程序。不同程序会使用相同的地址，所以一个程序的名字只在内存里装着它的代码的进程中有效；在别处，地址就只显示为地址。详见 `help add-symbols`。

## 交给程序或 agent 操作

`lemu serve` 把同样的功能提供给程序：加载、运行、停止、查看、修改、后退、分叉、比较。它逐行读取 JSON 请求，每个请求回复一行：

```text
{"id": 1, "method": "load", "params": {"path": "program.elf"}}
{"id": 2, "method": "run", "params": {"stops": ["watch *counter"]}}
{"id": 3, "method": "origin", "params": {"location": "a0"}}
```

`help` 方法会介绍其余的方法。它同时也是一个 [Model Context Protocol](https://modelcontextprotocol.io) 服务器，只要在 agent 的配置里写上这条命令，agent 就能使用这些工具：

```json
{"mcpServers": {"lemu": {"command": "lemu", "args": ["serve"]}}}
```

## 在 Python 里使用

```sh
pip install ./bindings/python
python bindings/python/examples/fuzz.py
```

这个例子从同一时刻分叉出 400 台机器，给每台不同的输入，再指出是哪条指令让其中一些崩溃，全程大约一秒。[Python 接口的详细说明](bindings/python/README.md)。

## 检查 RISC-V 处理器设计

`crates/lemu-difftest` 是一个参考模型，在仿真中与你的设计并排运行。它可以代替 NEMU 或 Spike 的动态库。通过它自己的接口，设计从设备读到的值和收到的中断会成为输入，每条指令仍然照常执行和检查，而别的参考模型会跳过这些指令。[差分测试的详细说明](crates/lemu-difftest/README.md)。

## 作为库使用

```rust,no_run
use lemu::{Computer, Input, Program, Stop};

let program = Program::load("kernel.elf", &std::fs::read("kernel.elf")?)?;
let schedule = program.symbols.find("schedule").ok_or("no such symbol")?.addr;

// Run to an interesting instant and set it aside.
let mut machine = program.machine()?;
let stop = machine.run_until(10_000_000, |m| m.pc() == schedule);
assert_eq!(stop, Stop::Met);
let past = machine.snapshot();

// Two futures of the same past.
let (mut timer, mut external) = (past.fork(), past.fork());
assert!(timer.send(Input::Interrupt(7)));
assert!(external.send(Input::Interrupt(11)));
timer.run(1_000_000);
external.run(1_000_000);
println!("{:#x} {:#x}", timer.pc(), external.pc());

// Neither touched the past, nor the other.
assert!(machine == past.fork());
# Ok::<(), Box<dyn std::error::Error>>(())
```

这个库没有任何依赖，也没有 `unsafe` 代码。`Observer` 可以得知每一条指令、每一次寄存器写入、内存访问和异常；不用它的运行也不必为它付出代价。

## 如何检验

`cargo test --workspace` 会运行两种寄存器宽度的 [riscv-tests](https://github.com/riscv-software-src/riscv-tests)，包括监管模式和虚拟内存的部分。较慢的检查需要单独运行：

```sh
# random programs against QEMU after every step; needs qemu-system-riscv32 and 64
cargo test --release --test lockstep -- --ignored
# the devices of `virt` against QEMU's
cargo test --release --test devices -- --ignored
# a pointer broken a billion steps before the panic, found and repaired
cargo test --release --test long_run -- --ignored --nocapture
```

## 还没有的功能

- 向量指令，有些 Linux 发行版需要它。[Alpine](crates/lemu/tests/alpine/README.md) 不需要，用自己的软件包就能运行。
- 网卡。
- 一个以上的 hart。
- 第二种架构，下一个是 AArch64。

## Studio

`studio/` 是一个桌面窗口，操作的是一台活的机器：运行、暂停、单步，向它输入，修改它，在它继续运行时回看过去，从过去的任何一点分出新的分支，再比较各个分支的结果。

```sh
cd studio
cargo run --release --locked                      # choose an example, such as xv6
cargo run --release --locked -- path/to/prog.elf
cargo run --release --locked -- kernel fs.img      # an operating system and its disk
cargo run --release --locked -- linux.elf disk.img --symbols vmlinux --user-symbols init
```

最后一行加上了由另一个文件加载的内核的名字，以及它所运行的一个程序的名字。在这种程序里设的断点，只会在它自己的进程中停下。

在 Linux 上需要 Vulkan 驱动。还没有在 macOS 上试过。

## 更多

- [架构](docs/architecture.md)：其他一切所依赖的规则。
- [历史](docs/history.md)：记录、后退，以及各种回答的含义。
- [参与贡献](CONTRIBUTING.md)
- [更新日志](CHANGELOG.md)

以 [MIT](LICENSE-MIT) 或 [Apache 2.0](LICENSE-APACHE) 许可发布，任选其一。

## 名字的由来

LeMU（レミュウ）是视觉小说《Ever17》里的海底主题乐园。那是一个关于时间和视角的故事，而这个名字的结尾又与 *emulator* 的开头相同。*Blickwinkel* 是德语的“视角”。本项目是独立项目，与游戏制作方没有任何关系。
