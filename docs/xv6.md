# Debugging xv6 with GDB, backwards

For students of MIT 6.1810 and everyone else who debugs
[xv6](https://github.com/mit-pdos/xv6-riscv) with GDB. `lemu gdb` takes the
place of QEMU. GDB, its commands and xv6 stay what they are, but the machine
remembers everything, so GDB can also go back: from a panic to the instruction
that caused it, in the same run.

## Start

Build xv6 as always, together with the `.gdbinit` that its Makefile makes. Then
start LeMU instead of `make qemu-gdb`:

```sh
make kernel/kernel fs.img .gdbinit
lemu gdb kernel/kernel --disk fs.img --port $(make -s print-gdbport)
```

This terminal is the console of xv6, where its shell will wait for commands.
Start GDB in the same directory in another one, by the name it has on your
system:

```sh
riscv64-linux-gnu-gdb        # or gdb-multiarch, riscv64-elf-gdb, gdb
```

It reads `.gdbinit`, which connects it and loads the kernel. If GDB says that
auto-loading has been declined, allow it once, in the directory of your xv6:

```sh
echo "add-auto-load-safe-path $PWD" >> ~/.gdbinit
```

If you have a `~/.config/gdb/gdbinit`, put the line there instead: GDB then
ignores `~/.gdbinit`.

From here on everything is GDB: `break`, `continue`, `backtrace`, `print *p`,
`layout src`. A few things differ from QEMU:

- `lemu gdb` has one hart if you do not say `--harts`, as QEMU has with
  `make CPUS=1 qemu-gdb`. `CPUS` is only for QEMU; the kernel is the same. A bug that
  needs two harts shows only with `--harts 2` or more. Each hart is a thread of GDB
  then, as with QEMU.
- `fs.img` is never changed. Files that xv6 writes are gone with the machine.
- However GDB leaves, by `quit`, `detach` or even `kill`, the machine stays where
  it is, with its past, for the next GDB. `monitor quit` in GDB ends it, and so
  does Ctrl+C in the terminal of the console. Ctrl+C in GDB interrupts xv6, as
  always.
- To begin again you need no new start: `monitor goto start` and `stepi`, or
  `reverse-continue` without breakpoints.
- The past is fixed. However often you go back and forward again, the same
  happens at the same place, what you typed included. After a new start it may
  not, because you type at another moment.

In VS Code it works differently: see [xv6 in VS Code](vscode.md), and do not use
`.gdbinit` there.

## The labs

The branches of the labs of 2026 were built and debugged this way as MIT hands
them out, without solutions. They work, except for two:

- `net` needs a network card on a PCI bus. LeMU has neither, and the kernel of
  this branch panics in `pci_init` before the shell starts.
- `lock` needs four harts, so `--harts 4`. With one, the first test of `kalloctest`
  says OK before anything is solved, and `rwlktest` waits for harts that are not
  there. Its tests take long, so run them with [`lemu run`](#the-lock-lab).

One hart is enough while you work on the others, and the quickest. The course runs
them on three, except for `fs`, and many mistakes in locking show only with more than
one. So when a lab works, run its tests and `usertests -q` once more with several harts,
and save the run:

```sh
lemu run --harts 3 --save run.lemu --disk fs.img kernel/kernel
```

This matters most in `cow`, where harts share the counts of who uses a page. `usertests`
takes about a third more work than with one hart, and two and a half times as much in
`pgtbl` and `fs`, where harts without work do not sleep. Passing is no proof;
`make grade` on QEMU is what counts. But if a test fails, end the machine with Ctrl+C,
and you can [go back through that run](#example-two-harts-and-one-list).

`make grade` starts QEMU itself, on the same port as here. End `lemu gdb` first,
or it says that QEMU appears to be running already. It also begins with
`make clean`, so build the kernel, `fs.img` and `.gdbinit` again before you go
on here.

### The lock lab

```sh
printf 'rwlktest\n' > input.txt
lemu run --harts 4 --disk fs.img --input input.txt kernel/kernel
```

The shell of xv6 reads the command from the file. Ctrl+C ends the machine. The
tests come out as on QEMU: `kalloctest` and `rwlktest` fail before the lab is
solved, and a correct solution passes them and `usertests -q`. They take longer,
since LeMU does the work of all harts one after the other: `rwlktest` about 20
seconds, the other two about ten minutes each. The kernel of this lab makes that worse:
as soon as a third process exists, a hart without work searches the process table again
and again instead of sleeping with `wfi`.

Passing is no proof, here or on QEMU. QEMU runs the harts at the same time and
finds a mistake in locking at least as often in one run, and `make grade` uses it,
so run the tests there too. What LeMU adds is that you can choose the order and
repeat it.

So save each run while you look for a mistake. That costs no time:

```sh
lemu run --harts 4 --save run.lemu --disk fs.img kernel/kernel
```

Type your commands, and end the machine with Ctrl+C. `run.lemu` then holds
everything that happened, what you typed included, in a few megabytes. The next
run with this name replaces it, so if something went wrong, rename the file first,
say to `lost.lemu`. `lemu run lost.lemu` goes through the same run again, with the
same mistake at the same step, and xv6 goes on from there. Opening it takes about as
long as the run did without the pauses in which nothing happened, so about ten
minutes for a whole `kalloctest`, and tells how long is left. Use the same version of
LeMU; another one may refuse the file. `lemu debug` and `lemu gdb` open it too;
there is an [example](#example-two-harts-and-one-list) below. So does LeMU Studio, whose
history shows when each hart had its turn.

A mistake shows here only if the harts change at the wrong moment. If the tests
pass but you doubt your code, let the harts change more often, and in other orders:

```sh
lemu run --harts 4 --turns 100 --seed 1 --disk fs.img --input input.txt kernel/kernel
```

`--turns` is how many steps a hart makes on average before the next one goes on, 300
if you do not say. A hart that finds a lock taken ends its turn there. Try 100 and 30,
each with several seeds. The same seed with the same input file gives the same run
again. What you type yourself arrives at another moment each time, and then only a
saved run brings it back.

To try seeds until one fails, and keep only that run, put this into a file `seeds.sh`,
`kalloctest` into `input.txt`, and start `bash seeds.sh`:

```sh
for seed in $(seq 20); do
  lemu run --harts 4 --seed $seed --save seed$seed.lemu --limit 150G \
    --disk fs.img --input input.txt kernel/kernel > seed$seed.txt &
  while kill -0 $! 2>/dev/null && ! grep -qE 'panic|FAIL|test4 OK' seed$seed.txt; do
    sleep 1
  done
  kill -INT $! 2>/dev/null; wait $!
  if grep -qE 'panic|FAIL' seed$seed.txt || ! grep -q 'test4 OK' seed$seed.txt; then
    echo "seed $seed failed: seed$seed.lemu"; break
  fi
  rm seed$seed.lemu seed$seed.txt
done
```

`test4 OK` is what `kalloctest` prints last if all went well. For `rwlktest` write
`4/4 CPUs` instead, and `--limit 10G`. The limit, in steps, ends a run that hangs.
If the text of the run has neither `FAIL` nor `panic`, it hung, or needed more steps;
`rwlktest` says `3/4 CPUs` or less when it fails.

With the lock forgotten in the `kfree` of a finished lab, about every other seed failed,
so one or two tries were enough, of about five minutes each. If your solution is right,
all 20 take more than three hours, so start with fewer, say `seq 5`. `lemu gdb` opens the
run that failed.

A deadlock shows in few runs, on QEMU as well: with one that we tried, `kalloctest` hung
in 2 of 11 runs there, and in 1 of 7 here. So if a test hangs, do not just start it again.
Ctrl+C ends the loop and keeps the run, and `lemu gdb` shows where each hart waits:
`info threads`, or `thread apply all backtrace` for the way there.

Two mistakes can stay hidden, because a hart sees at once what another one has
stored: a missing memory barrier, which shows only if the compiler has moved
something, and a missing `sfence.vma` on another hart, which never shows.

## Going back

| Forward | Back |
| --- | --- |
| `continue` | `reverse-continue`, `rc` |
| `next` | `reverse-next`, `rn` |
| `step` | `reverse-step`, `rs` |
| `stepi` | `reverse-stepi`, `rsi` |
| `finish`: to the caller, after the call | `reverse-finish`: to the caller, before the call |

Breakpoints and watchpoints work in both directions. The most useful pair is a
watchpoint on a wrong value and `reverse-continue`: it stops at the instruction
that wrote it last. The program is just before that write then, so GDB shows as
*New value* what was there earlier.

Use `watch -l` for something behind a pointer or in a local variable, such as
`watch -l p->state`. It watches the place, also when `p` goes out of scope.

## Example: a page that is freed too early

The lab on copy-on-write asks for a `uvmcopy` that shares pages between parent
and child. Without counting who uses a page, the first one to free it takes it
from the other. xv6 starts, `ls` works, and then the shell is gone:

```text
$ ls
...
usertrap(): unexpected scause 0x2 pid=2
            sepc=0x1000 stval=0x2000
```

An illegal instruction, in the program of the shell, which has not changed. The
bug happened earlier, in another process. Stop where the shell is killed, and
look at the page the instruction is in:

```text
(gdb) break setkilled
(gdb) continue
Breakpoint 1, setkilled (p=p@entry=0x80012950 <proc+360>) at kernel/proc.c:626
(gdb) up
78          setkilled(p);
(gdb) set $pa = walkaddr(p->pagetable, $sepc)
(gdb) print/x *(int *)$pa
$1 = 0x87f42000
```

That is an address, not an instruction. Who wrote it?

```text
(gdb) watch *(int *)$pa
(gdb) reverse-continue
Hardware watchpoint 2: *(int *)$pa

Old value = -2014044160
New value = 16843009
60        r->next = kmem.freelist;
(gdb) backtrace
#0  0x0000000080000abe in kfree (pa=0x87f3f000) at kernel/kalloc.c:60
#1  0x000000008000128a in uvmunmap (..., npages=npages@entry=21, ...) at kernel/vm.c:209
#2  0x0000000080001412 in uvmfree (...) at kernel/vm.c:288
#3  0x0000000080001ac4 in proc_freepagetable (...) at kernel/proc.c:214
#4  0x0000000080004ac6 in kexec (path=path@entry=0x3fffff9ef0 "ls", ...) at kernel/exec.c:138
(gdb) print myproc()->pid
$2 = 3
```

Process 3 runs `ls` and frees its old memory, as it has to, but process 2, the
shell, still uses this page. So `uvmcopy` has to count its users.

### Trying a repair before writing it

What if that page had not been freed? Go back to where `uvmunmap` begins, and
change its argument. The number of pages is the one in your backtrace; it depends on the
size of `ls`:

```text
(gdb) delete
(gdb) tbreak uvmunmap if do_free && npages == 21
(gdb) reverse-continue
(gdb) set variable do_free = 0
(gdb) continue
lemu: This is another future now. The one before the change is kept as `main.2`; `monitor switch main.2` returns to it.
```

`ls` runs as before, and this time the shell prints its prompt afterwards. The
idea is right, and nothing had to be compiled or started again. Only this one
page table was spared, though: the next command you type frees shared pages
again and brings the bug back. That is what the counting in the kernel is for.

## Example: two harts and one list

Take the kernel of the lock lab as it is handed out, and forget the lock in `kfree`:

```c
  r = (struct run *)pa;
  r->next = kmem.freelist;
  kmem.freelist = r;
```

Start it with `lemu run --harts 4 --save lost.lemu --disk fs.img kernel/kernel`.
`kalloctest` does not get far:

```text
$ kalloctest
start test1
scause=0xd sepc=0x80000110 stval=0x505050505050505
panic: kerneltrap
```

The instruction at `sepc` is in `kalloc`. It takes `r` from the free list and reads
`r->next`, but this `r` is no address: 0x05 is the junk that `kalloc` fills a page with.
So a page was on the list and in use at once. The next run may end differently, but this
one is saved. End it with Ctrl+C, and open it:

```sh
lemu gdb lost.lemu --port $(make -s print-gdbport)
```

Start GDB in another terminal, as above. It is at the end of the run. `kfree` reads the
head of the list and replaces it one line later. Did another hart come in between? GDB
can ask that at the second line. Going back, GDB would find the last time, which may be
a consequence of an earlier one. So go to the start, and forward to the first:

```text
(gdb) reverse-continue
Reached end of recorded history; stopping.
(gdb) break kalloc.c:60 if kmem.freelist != r->next
(gdb) continue
Thread 3 hit Breakpoint 1, kfree (pa=0x87f44000) at kernel/kalloc.c:60
60        kmem.freelist = r;
(gdb) print r->next
$1 = (struct run *) 0x87f46000
(gdb) print kmem.freelist
$2 = (struct run *) 0x87f43000
```

This `continue` may take half a minute; [some conditions](#limits) take much longer.
Hart 2 has read `0x87f46000`, but that is no longer the head. Who changed it?

```text
(gdb) watch -l kmem.freelist
(gdb) reverse-continue
Thread 4 hit Hardware watchpoint 2: -location kmem.freelist

Old value = (struct run *) 0x87f43000
New value = (struct run *) 0x87f46000
kfree (pa=0x87f43000) at kernel/kalloc.c:60
60        kmem.freelist = r;
(gdb) info threads
  Id   Target Id         Frame
  1    Thread 1 (hart 0) scheduler () at kernel/proc.c:453
  2    Thread 2 (hart 1) 0x0000000080005eac in holding (...) at kernel/spinlock.c:479
  3    Thread 3 (hart 2) kfree (pa=0x87f44000) at kernel/kalloc.c:60
* 4    Thread 4 (hart 3) kfree (pa=0x87f43000) at kernel/kalloc.c:60
```

Going back, GDB shows the later value as the old one. Hart 3 was freeing a page at the
same moment. When hart 2 goes on, it puts its own page before `0x87f46000`, and
`0x87f43000` is on no list any more: it is lost. If the hart in between takes a page
instead, that page comes back to the list while it is in use, and the panic is near.

`kalloc` reads the head and replaces it, too, and loses a page that is freed in between.
If a test says `losing pages` and `kfree` was never disturbed, ask there, at the
instruction that stores the new head. `disassemble kalloc` shows it, and which register
holds `r`. Here it is:

```text
(gdb) break *0x80000116 if kmem.freelist != $s1
```

The same question works for other mistakes in locking: stop where a hart writes what it
has worked out, on the condition that what it had read is no longer true.

## Another future

A change in the past, by `set variable`, `return` or `jump`, begins another
future from there. The old one is kept under a name of its own. It costs little,
so try things.

A function that GDB calls, as in `print myproc()->pid`, is different. In the
past, what it changes is undone when it returns, and you are still in the same
run as before. Only when you have changed something there yourself do its effects
stay, as they do at the present, where a call works as in every GDB.

If the function stops at a breakpoint inside, LeMU says that this call runs in a
future of its own. `finish` ends the call and leaves that future.

## Asking LeMU

`monitor` passes a command to LeMU. `monitor help` lists them all. LeMU does not
know the types of C, but GDB can fill in an address with `eval`:

```text
(gdb) eval "monitor last u32[%p]", &np->pid
(gdb) eval "monitor origin u32[%p]", &np->pid
```

| Command | Answer |
| --- | --- |
| `monitor last` | the last write of a value, without going there |
| `monitor origin` | where a value came from, back through every copy |
| `monitor goto last` | go to what `last` has found |
| `monitor mark NAME`, `monitor goto NAME` | remember a place, and return to it |
| `monitor machines` | all futures, and how much of the past they share |
| `monitor compare main.2` | the first step in which two of them differ |
| `monitor switch main.2` | go to another future |

GDB does not notice by itself that `goto` or `switch` has led elsewhere, and
shows the old place until it moves. Type `stepi` after them: it does not execute
anything then, but ends exactly at the new place.

## User programs

The kernel's symbols do not cover the programs. Add those of the one you want,
when it is about to run, because all programs begin at address 0 and a
breakpoint would stop in the others, too. This waits for a program whose name
begins with `l`:

```text
(gdb) break kexec if path[0] == 'l'
(gdb) continue
(gdb) add-symbol-file user/_ls
(gdb) break ls
(gdb) continue
```

While the kernel runs, GDB sees the memory of the kernel, and while a program
runs, only that of the program.

## Limits

- Steps back are quick, but GDB makes them one instruction at a time.
  `reverse-next` over a line that runs a loop of thousands of turns takes
  seconds. A breakpoint before the loop and `reverse-continue` is much faster.
  In a loop that only waits, as harts do in `main` until `started` is set, a step back
  does not come to an end. Ctrl+C stops it. To get out of the loop, go back to a place
  before it on the same hart, whose thread `info threads` marks with `*`. For thread 2
  that is `tbreak main thread 2`, then `reverse-continue`.
- A step back skips an interrupt that came in between, and ends at the instruction
  that the process executed before it. If other processes ran for very long
  meanwhile, more than 16 million instructions, it ends in the handler of the
  interrupt instead.
- A condition of a breakpoint is quick if LeMU can check it. `info breakpoints` says
  `(target evals)` then, and `(host evals)` if the machine has to stop for GDB each time.
  That matters where a place is reached very often; `next` and `finish` over such a place
  can be slow in either case. GDB keeps a comparison with a name of an `enum` or with a
  letter to itself, so write `(int)p->state == 2` instead of `p->state == SLEEPING`, and
  `path[0] == 108` instead of `path[0] == 'l'`. It also keeps function calls, as in
  `cpuid() == 1`, its own variables such as `$_thread`, and every condition of a
  watchpoint, where `info breakpoints` does not say so. One such condition also slows
  down the others at the same place.
- With `set breakpoint always-inserted on`, which is not the default, use `set breakpoint
  condition-evaluation host` as well. Otherwise GDB may miss a stop in rare cases.
- A long run needs memory for its past: up to 1 GiB, and while LeMU searches it, up to the
  size of the machine's RAM (128 MiB) more for each processor of your computer. A run of 12.8
  billion steps of `kalloctest` took 0.8 GiB, and 0.95 GiB in a search with 8 threads. Most runs
  take less: 4 billion steps of `usertests` took 0.25 GiB, with the search. On a small laptop
  with Linux or WSL, `taskset -c 0,1` in front of the command limits LeMU to two threads. A search takes
  longer then.
- Ctrl+C does not end a `monitor` command. `monitor stack` may look through the
  whole past.
- No machine has a network card; see [the labs](#the-labs).
- Only one GDB can be connected at a time.
