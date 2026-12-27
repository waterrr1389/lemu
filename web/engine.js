// The WebAssembly module with ordinary JavaScript values on this side.

const encoder = new TextEncoder();
const decoder = new TextDecoder();

function withSource(found) {
  if (found?.source?.addr) found.source.addr = BigInt(`0x${found.source.addr}`);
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

  // A disk is what it contains, for the board virt.
  open(name, file, board = "", disk = null) {
    const line = name.replaceAll("\n", " ");
    const head = encoder.encode(`${board}\n${line}\n${disk ? disk.length : ""}\n`);
    const parts = disk ? [head, disk, file] : [head, file];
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

  openSaved(bytes) {
    this.replace(() => {
      this.give(bytes);
      return this.text(this.wasm.rv_open_saved());
    });
  }

  save() {
    return this.bytes(this.wasm.rv_save());
  }

  state() {
    const state = JSON.parse(this.text(this.wasm.rv_state()));
    state.pc = BigInt(`0x${state.pc}`);
    state.pixels = BigInt(`0x${state.pixels}`);
    state.registers = state.registers.map((value) => BigInt(`0x${value}`));
    return state;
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

  listing(before, count) {
    const lines = JSON.parse(this.text(this.wasm.rv_listing(BigInt(before), count)));
    for (const line of lines) line.addr = BigInt(`0x${line.addr}`);
    return lines;
  }

  // Null if not all of it is RAM.
  memory(addr, size) {
    const bytes = this.bytes(this.wasm.rv_memory(addr, size));
    return bytes.length === size ? bytes : null;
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

  // Both return { kind, position, place, text, device, source }: what wrote a
  // value, whether a device did it for the instruction, and the { register } or
  // { addr } it came from, if that is one place.
  lastRegisterWrite(index) {
    return withSource(JSON.parse(this.text(this.wasm.rv_last_register_write(index))));
  }

  lastMemoryWrite(addr, size) {
    return withSource(JSON.parse(this.text(this.wasm.rv_last_memory_write(addr, size))));
  }

  // The last instruction that failed and what held its address, or null.
  failure() {
    return withSource(JSON.parse(this.text(this.wasm.rv_failure())));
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
