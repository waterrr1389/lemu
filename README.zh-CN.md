# LeMU

[English](README.md) · [日本語](README.ja.md) · **简体中文**

一个可以倒流、可以分叉的 RISC-V 模拟器。

LeMU 的核心是一个库。在这个库里，一台计算机就是一个普通的值：可以随时停下、复制、
修改，让各个副本继续运行，再比较它们的结果。命令行、桌面程序、网页和 Python
用的都是同一个库。

- **状态完全开放。** 在任何一条指令处，都能读写寄存器、CSR、内存、设备和时间。
- **复制很便宜。** 内存在写入之前一直共享，从同一时刻分叉出几百台机器很平常。
- **严格可重复。** 执行不受宿主机的时钟和文件影响，相同的输入总是得到逐位相同的结果。
- **过去可以追查。** 回到任意一条指令，查出某个值最后是谁写的，再从那里换一种走法。
- **以规范为准。** 其他模拟器自己的约定，由你通过选择机器类型来启用。

支持 RV32 / RV64 IMAFDC，M / S / U 模式，Sv32 / Sv39 和 PMP，可以运行 xv6、Linux 和
Alpine Linux。

> **当前状态**：库、命令行、网页和 Studio 都已可用，接口还会变动。目前只在 x86-64
> Linux 上测试过。

## 快速开始

需要 Rust 1.95 或更新的版本。

```sh
cargo install --path crates/lemu-cli
lemu run program.elf
```

终端就是这台机器的控制台。仓库里自带 xv6：

```sh
lemu run web/programs/xv6/kernel --disk web/programs/xv6/fs.img
```

磁盘是机器的一部分，所以原来的文件不会被改动。

也可以在浏览器里试：

```sh
rustup target add wasm32-unknown-unknown
web/build.sh
python3 -m http.server --directory web 8000
```

然后打开 <http://localhost:8000>。

## 倒回去找原因

`lemu debug` 会记录整个运行过程，既能前进，也能后退。下面的例子里，内核崩溃了：
先查出是哪条指令写坏了指针，再回到那一刻改好它，然后接着运行，不用从头再来。

```text
$ lemu debug web/programs/system-nemu.elf
(main at 0) continue 1M
(main at 1,000,000) send rename 1 primefinder\n
(main at 1,000,000) continue
kernel panic: exception 5 at 0x800002f4, address 0x00726570
(main at 1,001,342) last *(tasks+0x101c)           最后是谁写的？
At 1,000,726: 0x80000d38 <rename+0x8>            sb a2, 0(a0)
wrote 0x0 to 0x8000201f (1 byte)
(main at 1,001,342) goto 1000727                   回到刚写坏的时候
(main at 1,000,727 of 1,001,342) set *(tasks+0x101c) = 0x80003028
This is another future now. The one before the change is `main.2`.
(main at 1,000,727) continue 1M                    系统继续运行
```

`blickwinkel` 把所有机器的时间线画在一起，标出它们在哪里分开。`help` 列出全部命令。

## 接下来看什么

详细文档目前只有英文版。

| 想做的事 | 文档 |
| --- | --- |
| 作为库使用 | [README（英文）](README.md#use-it-as-a-library) |
| 在 Python 里使用 | [bindings/python](bindings/python/README.md) |
| 逐条指令检查自己的处理器（DiffTest） | [crates/lemu-difftest](crates/lemu-difftest/README.md) |
| 代替 NEMU 运行 AM 程序，用于 ysyx 或 ICS | [workbench](workbench/README.md) |
| 让脚本或 AI agent 操作 | [README（英文）](README.md#let-a-program-or-an-agent-do-it) |
| 使用桌面程序 Studio | [README（英文）](README.md#studio) |
| 运行 Alpine Linux | [tests/alpine](crates/lemu/tests/alpine/README.md) |
| 了解设计 | [docs/architecture.md](docs/architecture.md) |

目前还不支持网卡、多个 hart 和向量指令。

## 许可证

[MIT](LICENSE-MIT) 或 [Apache 2.0](LICENSE-APACHE)，任选其一。

## 名字的由来

LeMU（レミュウ）是游戏《Ever17》里的海底主题乐园。那是一个关于时间和视角的故事，
而这个名字又正好以 emulator 的 emu 结尾。命令 `blickwinkel` 是德语的"视角"。
本项目与游戏制作方没有任何关系。
