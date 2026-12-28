# LeMU

[English](README.md) · **日本語** · [简体中文](README.zh-CN.md)

**時間を巻き戻し、別の未来を選ぶ。** 実行を逆向きにたどり、時間軸を分岐できる RISC-V エミュレータです。

本体はライブラリで、コンピュータ一台をふつうの値として扱えます。走らせ、好きなところで止め、複製し、書き換え、それぞれの続きを走らせて、結果を比べられます。コマンドライン、デスクトップアプリ、Web ページ、Python は、どれも同じライブラリを使っています。

- **状態のすべてに手が届く。** レジスタ、制御レジスタ、メモリ、デバイス、時刻を、どの命令の時点でも読み書きできます。グローバルな状態を持たないので、一つのプロセスで何百台もの独立したマシンを扱えます。
- **複製が軽い。** メモリは、どれかのマシンが書き込むまで共有されます。一つの時点から三百通りの未来を分岐させるのも、特別なことではありません。
- **正確に再現できる。** 実行を決めるのはマシンの状態と与えた入力だけで、ホストの時計やファイルには左右されません。同じ入力なら、最後の 1 ビットまで同じ実行になります。
- **過去を使える。** わずかなコストで履歴を残せます。どの命令にでも戻り、ある値を最後に書いたのは誰かを調べ、そこから違う続きを試せます。
- **仕様が第一。** ほかのエミュレータの慣習は、あとから気づく食い違いではなく、自分で選ぶマシンとして用意されています。

最初に対応したアーキテクチャは RISC-V です。RV32 と RV64、IMAFDC と Zicsr、Zifencei、マシンモード、スーパーバイザモード、ユーザモード、Sv32 と Sv39 のアドレス変換、物理メモリ保護、トラップと割り込みを備えています。

> **開発状況** ライブラリ、コマンドライン、Web ページ、Studio は現在使えますが、インターフェースはまだ変わります。[まだないもの](#まだないもの)もご覧ください。

## ブラウザで試す

```sh
rustup target add wasm32-unknown-unknown
web/build.sh
python3 -m http.server --directory web 8000
```

<http://localhost:8000> を開きます。最初のプログラムは、シェルとバグを一つずつ持つ小さなシステムです。`rename 1 primefinder` と入力するとカーネルパニックが起きるので、タスクリストを壊した命令を探してみてください。Snake では、一時停止してピクセルをクリックすると、それを描いた命令がわかります。xv6 では、コマンドをいくつか入力してから、コンソールの上に並ぶコマンドの一つをクリックしてみてください。入力する前に戻って別のコマンドを打つことができ、どちらの未来も残ります。[Web ページの詳しい説明](web/README.md)

## プログラムを実行する

```sh
cargo install --path crates/lemu-cli      # Rust 1.95 or newer
lemu run program.elf
```

端末がそのままマシンのコンソールになり、終了コードはプログラムのものになります。マシンの種類はファイルから決まります。`--machine` で別のものを選ぶこともでき、一覧は `lemu run --help` で確認できます。

[Abstract Machine](https://github.com/NJU-ProjectN/abstract-machine) 向けのプログラムはそのまま動きます。キーボードも画面も端末の中です。

```sh
lemu run snake-riscv32-nemu.elf --screen
lemu run litenes-riscv32-nemu.elf --limit 400M --screenshot litenes.png
```

オペレーティングシステムは `virt` で動きます。QEMU の同名のマシンと同じデバイスとアドレスを持つマシンです。[xv6](https://github.com/mit-pdos/xv6-riscv) が付属しており、約 1 秒でシェルが使えるようになります。

```sh
lemu run web/programs/xv6/kernel --disk web/programs/xv6/fs.img
```

ディスクはマシンの一部なので、元のファイルは変わりません。分岐したマシンも、過去のどの時点も、それぞれ自分のディスクを持ちます。

Linux も、ディストリビューションまで含めて動きます。[Alpine](crates/lemu/tests/alpine/README.md) では、Python や SQLite といった Alpine 自身のパッケージも使えます。カーネルとディスクはこのリポジトリにはなく、スクリプトで作成します。

`lemu nemu` は NEMU のオプションを受け付けるので、AM の Makefile から NEMU の代わりに呼び出せます。

## 何が起きたのかを突き止める

`lemu debug` では、コマンドで操作しながらプログラムを実行します。Ctrl+C で一時停止できます。実行はすべて記録されるので、前にも後ろにも進めます。次の例では、Web ページにもある小さなシステムのバグを、最初からやり直すことなく見つけて直します。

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

`stack` はそこに至るまでの呼び出しを、`origin` は値がどこから来たのかをコピー一回ごとに示します。`save FILE` は実行全体を保存するので、あとで見直したり、ほかの人に渡したりできます。`blickwinkel` は、すべてのマシンと、それぞれがどこで分かれたのかを上から眺めます。コマンドの一覧は `help` で表示されます。`lemu run --debug` はプログラムが終わるとデバッガを開き、`lemu run --save FILE` はデバッガで開けるように実行を保存します。`lemu nemu` も、`--batch` を付けなければデバッガを開きます。NEMU のデバッガのコマンドも使えます。

オペレーティングシステムとその上のプログラムの名前は、別のファイルから読み込みます。

```sh
lemu debug linux.elf --disk disk.img --symbols vmlinux --user-symbols init
```

これで `break start_kernel` や `break init:main` が使えるようになり、`stack` はディスクのドライバからシステムコールを通って、それを呼んだプログラムまでたどれます。プログラムどうしは同じアドレスを使うので、あるプログラムの名前が有効なのは、そのコードがメモリにあるプロセスの中だけです。それ以外の場所では、アドレスのまま表示されます。詳しくは `help add-symbols` をご覧ください。

## プログラムやエージェントに任せる

`lemu serve` は、読み込み、実行、停止、調査、変更、巻き戻し、分岐、比較という同じ機能をプログラムに提供します。JSON のリクエストを一行ずつ読み、それぞれに一行で答えます。

```text
{"id": 1, "method": "load", "params": {"path": "program.elf"}}
{"id": 2, "method": "run", "params": {"stops": ["watch *counter"]}}
{"id": 3, "method": "origin", "params": {"location": "a0"}}
```

ほかのメソッドは `help` メソッドで調べられます。[Model Context Protocol](https://modelcontextprotocol.io) のサーバにもなるので、エージェントの設定にこのコマンドを書けば、ツールとして使えます。

```json
{"mcpServers": {"lemu": {"command": "lemu", "args": ["serve"]}}}
```

## Python から使う

```sh
pip install ./bindings/python
python bindings/python/examples/fuzz.py
```

この例は、一つの時点から 400 台のマシンを分岐させて別々の入力を送り、パニックを起こしたマシンの原因となった命令を約 1 秒で示します。[Python バインディングの詳しい説明](bindings/python/README.md)

## RISC-V の設計を検証する

`crates/lemu-difftest` は、シミュレーション中の設計と並べて動かすリファレンスです。NEMU や Spike の共有ライブラリと置き換えられます。独自のインターフェースを使うと、設計がデバイスから読んだ値や受けた割り込みを入力として受け取り、ほかのリファレンスなら飛ばしてしまう命令も含めて、すべて実行し検査します。[差分テストの詳しい説明](crates/lemu-difftest/README.md)

## ライブラリとして使う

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

このライブラリは何にも依存せず、`unsafe` なコードもありません。`Observer` を使うと、すべての命令、レジスタへの書き込み、メモリアクセス、トラップを知ることができます。使わない実行では、そのためのコストはかかりません。

## 検証の方法

`cargo test --workspace` は、スーパーバイザモードと仮想メモリのものを含めて、両方のレジスタ幅で [riscv-tests](https://github.com/riscv-software-src/riscv-tests) のプログラムを実行します。時間のかかる検査は、指定したときだけ実行されます。

```sh
# random programs against QEMU after every step; needs qemu-system-riscv32 and 64
cargo test --release --test lockstep -- --ignored
# the devices of `virt` against QEMU's
cargo test --release --test devices -- --ignored
# a pointer broken a billion steps before the panic, found and repaired
cargo test --release --test long_run -- --ignored --nocapture
```

## まだないもの

- ベクトル命令。必要とする Linux ディストリビューションもあります。[Alpine](crates/lemu/tests/alpine/README.md) は必要とせず、自身のパッケージで動きます。
- ネットワークカード。
- 複数の hart。
- 二つ目のアーキテクチャ。次は AArch64 です。

## Studio

`studio/` は、動いているマシンを操作するデスクトップアプリです。実行、一時停止、ステップ実行、入力、書き換えができ、動かし続けたまま過去を振り返り、過去の好きな時点から分岐させて、それぞれの結果を比べられます。

```sh
cd studio
cargo run --release --locked                      # choose an example, such as xv6
cargo run --release --locked -- path/to/prog.elf
cargo run --release --locked -- kernel fs.img      # an operating system and its disk
cargo run --release --locked -- linux.elf disk.img --symbols vmlinux --user-symbols init
```

最後の行は、別のファイルが読み込むカーネルの名前と、そのカーネルが動かすプログラムの名前を追加します。そのようなプログラムに置いたブレークポイントは、そのプログラムのプロセスの中でだけ止まります。

Linux では Vulkan のドライバが必要です。macOS ではまだ試していません。

## さらに詳しく

- [アーキテクチャ](docs/architecture.md): すべての土台になっている規則。
- [履歴](docs/history.md): 記録、巻き戻し、そして答えの意味。
- [コントリビューション](CONTRIBUTING.md)
- [変更履歴](CHANGELOG.md)

ライセンスは [MIT](LICENSE-MIT) と [Apache 2.0](LICENSE-APACHE) のどちらかを選べます。

## 名前について

LeMU（レミュウ）は、ビジュアルノベル『Ever17』に登場する海洋テーマパークです。時間と視点をめぐる物語であること、そして名前の終わりが *emulator* の始まりと重なることから選びました。*Blickwinkel* はドイツ語で「視点」を意味します。本プロジェクトは独立したもので、ゲームの制作元とは関係ありません。
