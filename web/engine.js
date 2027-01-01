// The WebAssembly module with ordinary JavaScript values on this side.

const encoder = new TextEncoder();
const decoder = new TextDecoder();

// Steps between two looks at the clock, some milliseconds.
const WORK = 200_000n;

function withSource(found) {
  if (found?.source?.addr !== undefined) found.source.addr = BigInt(`0x${found.source.addr}`);
  return found;
}

export class Engine {
  static async load(url) {
    const response = await fetch(url);
    if (!response.ok) throw new Error(`${url}: ${response.status} ${response.statusText}`);
    return new Engine(await WebAssembly.compile(await response.arrayBuffer()));
  }

  constructor(module) {
    this.module = module;
    this.wasm = null;
  }

  // One instance holds one program. If opening fails, the one before stays.
  replace(open) {
    const before = this.wasm;
    this.wasm = new WebAssembly.Instance(this.module).exports;
    try {
      const error = open();
      if (error) throw new Error(error);
    } catch (error) {
      this.wasm = before;
      throw error;
    }
  }

  give(bytes) {
    const at = this.wasm.rv_buffer(bytes.length);
    new Uint8Array(this.wasm.memory.buffer, at, bytes.length).set(bytes);
  }

  // A copy of what a call returned, because the next call overwrites it.
  bytes(at) {
    return new Uint8Array(this.wasm.memory.buffer, at, this.wasm.rv_length()).slice();
  }

  text(at) {
    return decoder.decode(this.bytes(at));
  }

  // A disk is what it contains, for the board virt, and so is a RAM disk, for a
  // kernel.
  open(name, file, board = "", disk = null, initrd = null) {
    const line = name.replaceAll("\n", " ");
    const sizes = [disk, initrd].map((part) => part?.length ?? "");
    const head = encoder.encode([board, line, ...sizes, ""].join("\n"));
    const parts = [head, disk, initrd, file].filter(Boolean);
    const given = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
    let at = 0;
    for (const part of parts) {
      given.set(part, at);
      at += part.length;
    }
    this.replace(() => {
      this.give(given);
      return this.text(this.wasm.rv_open());
    });
  }

  // The same program from its first step on, with this command line, or none if it
  // is empty. If that fails, what was open stays.
  startAgain(append) {
    this.give(encoder.encode(append));
    const error = this.text(this.wasm.rv_start_again());
    if (error) throw new Error(error);
  }

  // Another engine that opens a saved execution. Its `work` has to be done
  // before it is of use.
  opening(bytes) {
    const next = new Engine(this.module);
    next.replace(() => {
      next.give(bytes);
      return next.text(next.wasm.rv_open_saved());
    });
    return next;
  }

  // Goes on for some milliseconds with opening a saved execution, or with the
  // question asked last. True if it is done.
  work(milliseconds) {
    const until = performance.now() + milliseconds;
    while (this.wasm.rv_work(WORK)) {
      if (performance.now() >= until) return false;
    }
    return true;
  }

  // Steps that the work takes at most.
  workLeft() {
    return Number(this.wasm.rv_work_left());
  }

  // Once opening is done: throws if it failed.
  checkOpened() {
    const error = this.text(this.wasm.rv_result());
    if (error) throw new Error(error);
  }

  // Once a question is answered. What wrote a value is { kind, position, place,
  // text, device, source }: `device` tells whether a device did it for the
  // instruction, `source` is the { register }, { addr } or { disk } it came
  // from, if that is one place. A failure is { position, source }, with what
  // held the address, and the execution of an instruction { position }. Both
  // are null if there was none.
  answer() {
    return withSource(JSON.parse(this.text(this.wasm.rv_result())));
  }

  askRegisterWrite(index) {
    this.wasm.rv_ask_register_write(index);
  }

  askMemoryWrite(addr, size) {
    this.wasm.rv_ask_memory_write(addr, size);
  }

  askDiskWrite(offset, size) {
    this.wasm.rv_ask_disk_write(BigInt(offset), size);
  }

  // When the instruction at an address was executed last.
  askExecution(addr) {
    this.wasm.rv_ask_execution(addr);
  }

  // The calls that led to the present step, the innermost first: { name, call,
  // trap }, where `call` is the position of the step that entered the function,
  // or null.
  askCalls() {
    this.wasm.rv_ask_calls();
  }

  // The last instruction that failed.
  askFailure() {
    this.wasm.rv_ask_failure();
  }

  cancelSearch() {
    this.wasm.rv_cancel_search();
  }

  save() {
    return this.bytes(this.wasm.rv_save());
  }

  // What is shown. `isa` names the instruction set, `zero` is the number of the
  // register that is always zero, or null if there is none, and `sp` the
  // number of the stack pointer. `floats` tells whether the registers after the
  // first 32 hold numbers of floating point, `numbers` has those as texts, and
  // `append` is the command line of a kernel, or null for any other program.
  state() {
    const state = JSON.parse(this.text(this.wasm.rv_state()));
    state.pc = BigInt(`0x${state.pc}`);
    state.pixels = BigInt(`0x${state.pixels}`);
    state.registers = state.registers.map((value) => BigInt(`0x${value}`));
    return state;
  }

  // Names of all registers. If there are more than 32, those after are for
  // floating point, or halves of vector registers.
  registers() {
    return JSON.parse(this.text(this.wasm.rv_registers()));
  }

  // Takes names from another ELF file. Those of a program that runs in
  // processes count only there. Returns an error message or nothing.
  addNames(name, file, user) {
    const head = encoder.encode(`${name.replaceAll("\n", " ")}\n`);
    const given = new Uint8Array(head.length + file.length);
    given.set(head);
    given.set(file, head.length);
    this.give(given);
    return this.text(this.wasm.rv_add_names(user));
  }

  // False if the machine cannot go on, or is at a breakpoint.
  advance(limit, time = 2n ** 64n - 1n) {
    return this.wasm.rv_advance(BigInt(limit), BigInt(time)) !== 0;
  }

  go(position) {
    this.wasm.rv_go(BigInt(position));
  }

  toggleBreakpoint(pc) {
    this.wasm.rv_toggle_breakpoint(pc);
  }

  listing(pc, before, count) {
    const lines = JSON.parse(this.text(this.wasm.rv_listing(pc, BigInt(before), count)));
    for (const line of lines) line.addr = BigInt(`0x${line.addr}`);
    return lines;
  }

  // Null if not all of it is RAM.
  memory(addr, size) {
    const bytes = this.bytes(this.wasm.rv_memory(addr, size));
    return bytes.length === size ? bytes : null;
  }

  // Null if not all of it is on the disk.
  disk(offset, size) {
    const bytes = this.bytes(this.wasm.rv_disk(BigInt(offset), size));
    return bytes.length === size ? bytes : null;
  }

  // The lines typed in the whole execution: { position, text }.
  typed() {
    return JSON.parse(this.text(this.wasm.rv_typed()));
  }

  // Shows the future that was left by changing its past. This one is kept
  // instead.
  swapFuture() {
    return this.wasm.rv_swap_future() !== 0;
  }

  output(from) {
    return this.bytes(this.wasm.rv_output(BigInt(from)));
  }

  // Null if the machine has no screen.
  screen() {
    const bytes = this.bytes(this.wasm.rv_screen());
    if (bytes.length === 0) return null;
    const [width, height, frames] = new Uint32Array(bytes.buffer, 0, 3);
    return { width, height, frames, pixels: new Uint8ClampedArray(bytes.buffer, 12) };
  }

  sendAnswer(value) {
    return this.wasm.rv_send_answer(BigInt.asUintN(64, value)) !== 0;
  }

  sendSerial(byte) {
    return this.wasm.rv_send_serial(byte) !== 0;
  }

  sendKey(name, down) {
    this.give(encoder.encode(name));
    return this.wasm.rv_send_key(down) !== 0;
  }

  // Both return an error message, which is empty if there was none.
  setRegister(index, value) {
    return this.text(this.wasm.rv_set_register(index, value));
  }

  setWord(addr, value) {
    return this.text(this.wasm.rv_set_word(addr, Number(BigInt.asUintN(32, value))));
  }

  // The address of a symbol or hexadecimal number, or null.
  find(name) {
    this.give(encoder.encode(name));
    const found = this.text(this.wasm.rv_find());
    return found ? BigInt(`0x${found}`) : null;
  }

  label(addr) {
    return this.text(this.wasm.rv_label(addr));
  }
}
