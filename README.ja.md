# LeMU

[English](README.md) · **日本語** · [简体中文](README.zh-CN.md)

**時間を巻き戻し、別の未来を選ぶ。**

LeMU（レミュウ）は、実行を巻き戻し、好きな時点から分岐できる RISC-V
エミュレータです。本体はライブラリで、コンピュータ一台をふつうの値として扱えます。
どこでも止められ、複製でき、中身を書き換えて走らせ、結果を比べられます。
コマンドライン、デスクトップアプリ、Web ページ、Python は、どれも同じライブラリを
使っています。

- **状態はすべて見えて、変えられる。** レジスタ、CSR、メモリ、デバイス、時刻を、
  どの命令の時点でも読み書きできます。
- **複製が軽い。** メモリは書き込まれるまで共有されるので、ひとつの時点から
  何百台も分岐させられます。
- **必ず再現する。** 実行はホストの時計やファイルに左右されません。同じ入力からは、
  最後の 1 ビットまで同じ結果になります。
- **過去をたどれる。** 任意の命令まで戻り、ある値を最後に書いた命令を調べ、そこから
  違う展開を試せます。
- **仕様が基準。** ほかのエミュレータ独自の慣習は、マシンの種類として明示的に選びます。

対応しているのは RV32 / RV64 の IMAFDC、M / S / U モード、Sv32 / Sv39、PMP です。
xv6、Linux、Alpine Linux が起動します。

> **開発状況** ライブラリ、コマンドライン、Web ページ、Studio は使えますが、API は
> まだ変わります。動作を確かめているのは x86-64 の Linux だけです。

## 使ってみる

Rust 1.95 以降が必要です。

```sh
cargo install --path crates/lemu-cli
lemu run program.elf
```

端末がそのままマシンのコンソールになります。付属の xv6 は次のように起動します。

```sh
lemu run web/programs/xv6/kernel --disk web/programs/xv6/fs.img
```

ディスクはマシンの一部なので、元のファイルは書き換わりません。

ブラウザで試すこともできます。

```sh
rustup target add wasm32-unknown-unknown
web/build.sh
python3 -m http.server --directory web 8000
```

<http://localhost:8000> を開いてください。

## 原因までさかのぼる

`lemu debug` は実行をすべて記録するので、前にも後ろにも進めます。次の例では、
カーネルパニックの原因になったポインタを誰が壊したのかを調べ、その場で直して、
最初からやり直さずに続きを走らせます。

```text
$ lemu debug web/programs/system-nemu.elf
(main at 0) continue 1M
(main at 1,000,000) send rename 1 primefinder\n
(main at 1,000,000) continue
kernel panic: exception 5 at 0x800002f4, address 0x00726570
(main at 1,001,342) last *(tasks+0x101c)           最後に書いたのは？
At 1,000,726: 0x80000d38 <rename+0x8>            sb a2, 0(a0)
wrote 0x0 to 0x8000201f (1 byte)
(main at 1,001,342) goto 1000727                   その直後へ戻る
(main at 1,000,727 of 1,001,342) set *(tasks+0x101c) = 0x80003028
This is another future now. The one before the change is `main.2`.
(main at 1,000,727) continue 1M                    システムは動き続ける
```

`blickwinkel` は、すべてのマシンの時間軸と分岐点をまとめて表示します。コマンドの一覧は
`help` で見られます。

## 目的別の案内

くわしい文書は英語です。

| やりたいこと | 文書 |
| --- | --- |
| ライブラリとして使う | [README（英語）](README.md#use-it-as-a-library) |
| Python から使う | [bindings/python](bindings/python/README.md) |
| 自作 CPU を一命令ずつ検証する（DiffTest） | [crates/lemu-difftest](crates/lemu-difftest/README.md) |
| NEMU の代わりに AM のプログラムを動かす | [workbench](workbench/README.md) |
| スクリプトや AI エージェントから操作する | [README（英語）](README.md#let-a-program-or-an-agent-do-it) |
| デスクトップアプリ Studio を使う | [README（英語）](README.md#studio) |
| Alpine Linux を動かす | [tests/alpine](crates/lemu/tests/alpine/README.md) |
| 設計を知る | [docs/architecture.md](docs/architecture.md) |

ネットワークカード、複数の hart、ベクトル命令にはまだ対応していません。

## ライセンス

[MIT](LICENSE-MIT) と [Apache 2.0](LICENSE-APACHE) のどちらかを選んで利用できます。

## 名前について

LeMU（レミュウ）は、ゲーム『Ever17』に登場する海洋テーマパークの名前です。時間と視点を
めぐる物語であること、そして綴りが emulator の emu で終わることから選びました。
コマンド名の `blickwinkel` は、ドイツ語で「視点」を意味します。本プロジェクトは独立した
もので、ゲームの制作元とは関係ありません。
