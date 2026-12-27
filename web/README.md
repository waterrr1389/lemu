# RVBranch in a browser

A page that runs RISC-V programs, goes back in their past, and shares an
instant as a link. Nothing is sent to a server; the link holds the program and
everything that was typed.

```sh
rustup target add wasm32-unknown-unknown      # once
web/build.sh
python3 -m http.server --directory web 8000   # or any other static server
```

Then open <http://localhost:8000>. Four programs are included; ELF files, flat
images and saved executions can be opened or dropped on the page. An ELF file and
a second file together are a program and what its disk contains.

- **Small system with a bug** has three tasks, a timer and a shell. Type
  `rename 1 primefinder`: the kernel panics a little later. *Find the cause*
  goes to the instruction that failed. From there, *Follow it to* leads from the
  bad address to the pointer it was read from, and to the instruction that
  overwrote the pointer.
- **xv6** is the teaching Unix of MIT, with a shell and a disk. Try `ls`, or
  `echo hello > note` and `cat note`. The disk belongs to the machine: go back to
  before the file was written, and it is not there. Under *Disk*, enter `"hello"`
  to find the text there, and follow it back to where it came from.
- **Snake** draws on the screen and is played with the arrow keys. Pause it and
  click a pixel to find the instruction that drew it.
- **Sensor monitor** waits for numbers. Its source is in `studio/demo`.

Linux runs here too. It is not included; `crates/rvbranch/tests/linux` says how
to build one. Open `linux.elf` and `disk.img` together, with `kernel/vmlinux` and
`init` for the names, and press *Run*.

| Key | |
| --- | --- |
| space | run or pause |
| `←` `→` | one instruction back or forward |
| `Home` `End` | start and end of the execution |

Selecting a register or a word of memory, or going to an address, shows what
wrote it. In a run of billions of instructions that can take a while; the rest
of the page can be used meanwhile, and *Cancel* gives up.

Each line that was typed can be clicked, to go back to right before it. What is
typed or changed there starts another future; the one that was left is kept, and
*Go to the other future* switches between the two. Enter a function above the
instructions, such as `sys_open`, to go to its last run or to stop at its next.
*Calls* tells which calls led to the present instruction; each of them leads to
where it was made. That executes the whole past again.

The programs on a disk of xv6 are read from it, so their functions have names
where they run. For other systems, open the ELF files that have the names
together with the rest.

While the console or the screen has the focus, keys go to the program.

`node web/test.mjs` checks the page in a headless Chromium, with Linux too if
`RVBRANCH_LINUX` names the folder in which it was built. The programs' sources
and the Makefile that builds them are in `programs/`, except those of xv6:
`programs/xv6/build.sh` fetches and builds it.
