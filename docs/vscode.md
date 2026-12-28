# xv6 in VS Code

`lemu gdb` takes the place of QEMU, and VS Code talks to it through GDB. Start
the machine in a terminal, in the directory of xv6. The terminal is its console,
where the shell of xv6 is used.

```sh
lemu gdb kernel/kernel --disk fs.img
```

Then start one of these configurations. They go into `.vscode/launch.json` in
the same directory, which is the one to open in VS Code.

```json
{
  "version": "0.2.0",
  "configurations": [
    {
      "name": "xv6 in LeMU",
      "type": "cppdbg",
      "request": "launch",
      "program": "${workspaceFolder}/kernel/kernel",
      "MIMode": "gdb",
      "miDebuggerPath": "riscv64-linux-gnu-gdb",
      "miDebuggerServerAddress": "127.0.0.1:1234",
      "stopAtConnect": true,
      "cwd": "${workspaceFolder}/kernel",
      "setupCommands": [{ "text": "cd ${workspaceFolder}" }]
    },
    {
      "name": "xv6 in LeMU, with buttons to go back",
      "type": "gdb",
      "request": "attach",
      "executable": "${workspaceFolder}/kernel/kernel",
      "gdbpath": "riscv64-linux-gnu-gdb",
      "debugger_args": ["-iex", "set auto-load local-gdbinit off"],
      "remote": true,
      "target": "127.0.0.1:1234",
      "stopAtConnect": true,
      "cwd": "${workspaceFolder}"
    }
  ]
}
```

The first needs the extension C/C++ (`ms-vscode.cpptools`), the second Native
Debug (`webfreak.debug`). The name of GDB is `gdb-multiarch` or `gdb` on some
systems. Only one GDB can be connected at a time.

## The .gdbinit of xv6

It is not needed here, and it gets in the way: it connects by itself, to the port
that is written in it. The file that xv6's Makefile writes names another port
than the one above, where nobody answers, and GDB waits there for several
seconds before it does anything else. If it names the port of `lemu`, GDB
connects twice. The machine survives that, but it was not tried in VS Code.

C/C++ passes a `.gdbinit` in `cwd` to GDB whatever the settings of GDB are. This
is why the first configuration starts in `kernel` and changes the directory
afterwards; the names of the sources are relative to that of xv6. The second
one tells GDB not to load it.

## Ending a session

The machine stays where it is, with its past, and the next session goes on
there. To begin again, use `-exec reverse-continue` without breakpoints, or
without `-exec` in Native Debug. Ctrl+C in the terminal of `lemu` ends it.

If the next session says that another GDB is connected, the one before has not
ended: GDB does not leave by itself while the program runs. By their sources,
both extensions see to that when a session is stopped. If it happens
nevertheless, pause the program before you stop.

## Going back

With C/C++ there are no buttons for it. Commands of GDB go into the debug
console after `-exec`, and the editor follows them:

```text
-exec reverse-next
-exec reverse-step
-exec reverse-continue
-exec watch -l p->state
```

The buttons there are can also change their direction. After the first of these
commands, Continue and the steps go back, until the second one:

```text
-exec set exec-direction reverse
-exec set exec-direction forward
```

Native Debug has the buttons Step Back and Reverse. Step Back is `reverse-step`,
which goes into the functions that a line called; `reverse-next` in the debug
console, there without `-exec`, goes over them.

## Which extensions can go back

VS Code shows the two buttons when an extension declares `supportsStepBack`.

| Extension | Buttons | How this is known |
| --- | --- | --- |
| C/C++ 1.35.6 | no | tried; asked for since 2018 in [vscode-cpptools#2130], and [MIEngine#1037], which adds it, is not merged |
| Native Debug 0.27.0 | yes | tried |
| CodeLLDB | with `reverseDebugging` | its manual, which names only rr as working; steps back are single instructions there |
| Eclipse CDT GDB Adapter | no | nothing in its source; [asked for][cdt] |
| Midas | for rr | its manual; it starts rr itself |

What was tried was tried in December 2026 with VS Code 1.151 in a browser, xv6,
and GDB 17.2 and 18.1: a breakpoint in `uvmcopy`, steps forward and back, and
back to the start of the machine or to who last wrote `p->state`.

[vscode-cpptools#2130]: https://github.com/microsoft/vscode-cpptools/issues/2130
[MIEngine#1037]: https://github.com/microsoft/MIEngine/pull/1037
[cdt]: https://github.com/eclipse-cdt-cloud/cdt-gdb-vscode/issues/164
