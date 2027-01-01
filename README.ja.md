# LeMU

[English](/README.md) · **日本語** · [简体中文](/README.zh-CN.md)

**時間を巻き戻し、別の未来を選ぶ。** 逆方向の実行とタイムラインの分岐に対応した、RISC-V と AArch64 のエミュレータです。

LeMU は、コンピュータを通常の値として表現するライブラリです。マシンは任意の命令で停止でき、状態の確認、変更、複製、巻き戻し、ほかのマシンとの比較が可能です。コマンドライン、デスクトップアプリケーション、Web ページ、Python バインディングは、すべて同じライブラリの上に構築されています。

## 特長

- **状態への完全なアクセス。** レジスタ、制御レジスタ、メモリ、デバイス、時刻を、任意の命令の時点で読み書きできます。グローバルな状態を持たないため、一つのプロセスで数百台の独立したマシンを扱えます。
- **低コストの分岐。** メモリは、書き込まれるまでマシン間で共有されます。
- **決定的な実行。** 実行結果はマシンの状態と入力のみで決まり、ホストの時計やファイルの影響を受けません。同じ入力からは、同一の実行が得られます。
- **逆方向の実行。** 記録した実行では、任意の命令に戻り、値への最後の書き込みを検索し、異なる入力や状態でそこから実行を続けられます。
- **複数の hart。** 最大 8 つの hart が交代で実行され、その順序もマシンの状態の一部です。hart 間の競合は、実行を再生するたびに同じ命令で再現されます。
- **仕様への準拠。** 動作はアーキテクチャの仕様に従います。ほかのエミュレータの慣習は、独立したマシン構成として提供します。

RISC-V の対応範囲は、RV32 と RV64、IMAFDC、Zicsr、Zifencei、マシンモード、スーパーバイザモード、ユーザモード、Sv32 と Sv39 のアドレス変換、物理メモリ保護、トラップと割り込み、最大 8 つの hart です。xv6、Linux、Alpine Linux が、1 つまたは複数の hart で動作します。

AArch64 の対応範囲は、Armv8.0 の整数命令と CRC32、LSE、Armv8.0 の浮動小数点と Advanced SIMD、EL0 と EL1、4 KiB ページのアドレス変換、例外、Generic Timer、GICv2 または GICv3 の割り込み、最大 8 つの hart です。xv6 の移植版、[小さな Linux](/crates/lemu/tests/aarch64-linux/README.md)、[Alpine Linux](/crates/lemu/tests/aarch64-alpine/README.md) が、1 つまたは複数の hart で動作します。

> **開発状況。** すべてのコンポーネントが利用可能です。1.0 より前はインターフェースが変更される場合があります。ライブラリとコマンドラインは Linux と macOS で、その他のコンポーネントは Linux のみでテストしています。[制限事項](#制限事項)を参照してください。

## クイックスタート

コマンドラインをインストールし、付属の xv6 を起動します。

```sh
cargo install --path crates/lemu-cli      # Rust 1.95 or newer
lemu run web/programs/xv6/kernel --disk web/programs/xv6/fs.img
```

Web ページをビルドして使うこともできます。

```sh
rustup target add wasm32-unknown-unknown
web/build.sh
python3 -m http.server --directory web 8000
```

その後、<http://localhost:8000> を開きます。詳細は [web/README.md](/web/README.md) を参照してください。

## プログラムの実行

`lemu run` は端末をマシンのコンソールに接続し、プログラムの終了コードを返します。

```sh
lemu run program.elf
lemu run snake-riscv32-nemu.elf --screen
lemu run litenes-riscv32-nemu.elf --limit 400M --screenshot litenes.png
lemu run kernel/kernel --disk fs.img --harts 4 --save run.lemu
```

`--harts` は hart の数を指定し、`--turns` と `--seed` は hart が実行される順序を変えます。`--save` は実行全体をファイルに保存します。このファイルは `lemu run`、`lemu debug`、`lemu gdb`、Studio で再び開けます。

マシンはファイルに応じて選択されます。`--machine` で指定することもできます。利用可能なマシンは `lemu run --help` で確認できます。

- `nemu` と `npc` は、[Abstract Machine](https://github.com/NJU-ProjectN/abstract-machine) 向けにビルドされたプログラムを実行します。
- `virt` は、QEMU の同名のマシンと同じデバイスとメモリマップを備え、[xv6](https://github.com/mit-pdos/xv6-riscv) や Linux などのオペレーティングシステムを実行します。ディスクはマシンの一部です。イメージファイルは変更されず、分岐したマシンはそれぞれ独自のディスクを持ちます。

AArch64 向けのプログラムは、ELF ファイルまたは Linux カーネルの `Image` です。マシンは `virt` で、QEMU の AArch64 向けの同名のマシンと同じデバイスとメモリマップを備えます。`virt-gicv3` は、GICv2 の代わりに GICv3 を備えた同じマシンです。`lemu run`、`lemu debug`、`lemu serve`、`lemu gdb` は、RISC-V 向けのプログラムと同じようにこれを受け付け、`--disk`、`--harts`、`--save` も使用できます。カーネルの RAM ディスクは `--initrd` で、コマンドラインは `--append` で指定します。

```sh
lemu run Image --initrd initrd.cpio --append console=ttyAMA0
```

RISC-V 向けの [Linux](/crates/lemu/tests/linux/README.md) と [Alpine Linux](/crates/lemu/tests/alpine/README.md)、および AArch64 向けの [Linux](/crates/lemu/tests/aarch64-linux/README.md) と [Alpine Linux](/crates/lemu/tests/aarch64-alpine/README.md) をビルドするスクリプトが含まれています。`lemu nemu` は NEMU のオプションを受け付け、AM の Makefile で NEMU の代わりに使用できます。詳細は [workbench/README.md](/workbench/README.md) を参照してください。

## デバッグ

`lemu debug` は実行全体を記録し、順方向と逆方向のどちらにも移動できます。次の例では、ポインタを破壊した命令を特定し、ポインタを修復して、再起動せずに実行を続けます。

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

| コマンド | 機能 |
| --- | --- |
| `last` | 値への最後の書き込みを検索する |
| `origin` | コピーをたどって値の出所を調べる |
| `stack` | 現在の呼び出しスタックを表示する |
| `goto` | 実行中の任意の位置に移動する |
| `fork`、`compare` | マシンを複製する、二台のマシンを比較する |
| `blickwinkel` | すべてのマシンのタイムラインと分岐点を表示する |
| `save` | 実行全体をファイルに保存する |

すべてのコマンドは `help` で確認できます。カーネルとユーザプログラムのシンボルは、別のファイルから読み込みます。

```sh
lemu debug linux.elf --disk disk.img --symbols vmlinux --user-symbols init
```

ユーザプログラムのシンボルは、そのプログラムを実行しているプロセスでのみ有効です。詳細は `help add-symbols` を参照してください。

### GDB を使う

`lemu gdb` は、QEMU のサーバの代わりに GDB が接続するサーバです。ソースコード、変数、型は GDB が把握し、LeMU は過去に戻る機能を加えます。GDB の逆方向のコマンドはすべて使用できます。ウォッチポイントを設定して `reverse-continue` を実行すると、その値を最後に書き込んだ場所で停止します。

```sh
lemu gdb kernel/kernel --disk fs.img
riscv64-linux-gnu-gdb kernel/kernel -ex 'target remote :1234'      # in another terminal
```

AArch64 向けのプログラムには、`aarch64-linux-gnu-gdb` など、そのアーキテクチャ向けの GDB を接続します。

過去の状態を変更すると、別の未来が始まります。`monitor` は、`last` や `origin` などのコマンドを LeMU に渡します。GDB がどのように終了しても、`kill` の場合でも、マシンとその過去は次の GDB のために保持されます。`monitor quit` は LeMU を終了します。

`--harts` を指定した場合や、複数の hart の実行を保存したファイルを開いた場合、各 hart は GDB のスレッドになります。逆方向に実行するとすべての hart が一緒に戻るため、パニックから、競合の相手となった hart までたどれます。

[GDB による xv6 のデバッグ](/docs/xv6.md)は MIT 6.1810 の受講者向けのガイド（英語）で、[VS Code での xv6](/docs/vscode.md) にはエディタの設定（英語）があります。

## 自動化

`lemu serve` は、同じ機能をほかのプログラムに提供します。一行ごとに JSON のリクエストを読み取り、一行で応答します。

```text
{"id": 1, "method": "load", "params": {"path": "program.elf"}}
{"id": 2, "method": "run", "params": {"stops": ["watch *counter"]}}
{"id": 3, "method": "origin", "params": {"location": "a0"}}
```

利用できるメソッドは `help` メソッドで確認できます。このコマンドは [Model Context Protocol](https://modelcontextprotocol.io) のサーバとしても動作します。

```json
{"mcpServers": {"lemu": {"command": "lemu", "args": ["serve"]}}}
```

[MCP Registry](https://registry.modelcontextprotocol.io) には `mcp-name: io.github.waterrr1389/lemu` として登録されています。

## Python バインディング

```sh
pip install ./bindings/python
python bindings/python/examples/fuzz.py
```

この例では、同じ位置から 400 台のマシンを分岐させ、それぞれに異なる入力を送り、障害の原因となった命令を報告します。マシンは、プログラムに応じて RISC-V 用または AArch64 用になります。AArch64 向けの Linux カーネルもプログラムとして開け、RAM ディスクは `initrd`、コマンドラインは `append` で渡します。詳細は [bindings/python/README.md](/bindings/python/README.md) を参照してください。

## 差分テスト

`crates/lemu-difftest` は、シミュレーション中の RISC-V プロセッサを検証するためのリファレンスモデルです。NEMU や Spike の共有ライブラリの代わりに使用できます。独自のインターフェースでは、検証対象によるデバイスの読み取り結果と割り込みを入力として受け取るため、デバイスにアクセスする命令も省略されずに検査されます。詳細は [crates/lemu-difftest/README.md](/crates/lemu-difftest/README.md) を参照してください。

## ライブラリ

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

このライブラリに外部依存はなく、`unsafe` なコードも含まれていません。`Observer` は、すべての命令、レジスタへの書き込み、メモリアクセス、トラップを受け取ります。`Observer` を使用しない実行に、そのためのオーバーヘッドはありません。

## Studio

`studio/` は、実行中のマシンを操作し、その状態、履歴、分岐を表示するデスクトップアプリケーションです。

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

最後のコマンドは、別のファイルが読み込むカーネルと、ユーザプログラムのシンボルを追加します。AArch64 向けのプログラムと保存された実行も、同じように開けます。その一つ前のコマンドは、AArch64 向けのカーネルを RAM ディスクとコマンドラインを指定して起動します。Linux では Vulkan ドライバが必要です。

## テスト

`cargo test --workspace` には、両方のレジスタ幅の [riscv-tests](https://github.com/riscv-software-src/riscv-tests) と、QEMU での出力を期待値とする AArch64 向けのプログラムが含まれます。時間のかかるテストは個別に実行します。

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

## 制限事項

- RISC-V のベクトル拡張には対応していません。
- ネットワークデバイスには対応していません。
- Web ページで使える hart は 1 つだけです。
- AArch64 では、Armv8.0 で任意とされている機能とそれ以降のバージョンの機能のうち、CRC32 と LSE のみに対応しています。そのため、暗号命令、半精度の算術演算、SVE はありません。
- `lemu nemu` と差分テストは RISC-V のみに対応しています。
- Windows には対応していません。

## ドキュメント

- [アーキテクチャ](/docs/architecture.md)
- [記録と履歴](/docs/history.md)
- [GDB による xv6 のデバッグ](/docs/xv6.md)
- [VS Code での xv6](/docs/vscode.md)
- [コントリビューションガイド](/CONTRIBUTING.md)
- [変更履歴](/CHANGELOG.md)

## ライセンス

[MIT](/LICENSE-MIT) または [Apache 2.0](/LICENSE-APACHE) のいずれかを選択して利用できます。
