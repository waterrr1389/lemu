import { Engine } from "./engine.js";
import { programs as programsOfXv6 } from "./xv6.js";

const PROGRAMS = [
  { name: "system-nemu.elf", board: "nemu", about: "Small system with a bug" },
  { name: "kernel", at: "xv6/", disk: "fs.img", board: "virt", about: "xv6, a small Unix" },
  { name: "snake-nemu.elf", board: "nemu", about: "Snake" },
  { name: "monitor.elf", board: "basic", about: "Sensor monitor that asks for numbers" },
];

const INTEGERS = 32;            // registers; those after are for floating point or vectors

// Keys of the machine whose names differ from those of the browser.
const KEYS = {
  Escape: "ESCAPE", Backquote: "GRAVE", Minus: "MINUS", Equal: "EQUALS", Backspace: "BACKSPACE",
  Tab: "TAB", BracketLeft: "LEFTBRACKET", BracketRight: "RIGHTBRACKET", Backslash: "BACKSLASH",
  CapsLock: "CAPSLOCK", Semicolon: "SEMICOLON", Quote: "APOSTROPHE", Enter: "RETURN",
  ShiftLeft: "LSHIFT", ShiftRight: "RSHIFT", Comma: "COMMA", Period: "PERIOD", Slash: "SLASH",
  ControlLeft: "LCTRL", ControlRight: "RCTRL", AltLeft: "LALT", AltRight: "RALT", Space: "SPACE",
  ArrowUp: "UP", ArrowDown: "DOWN", ArrowLeft: "LEFT", ArrowRight: "RIGHT", Insert: "INSERT",
  Delete: "DELETE", Home: "HOME", End: "END", PageUp: "PAGEUP", PageDown: "PAGEDOWN",
};

const CLOCK = 10_000_000;       // ticks of the machine's clock per second
const FRAME = 12;               // milliseconds of work per picture of the page
const LONGEST_CONSOLE = 1 << 16; // bytes shown
const ROWS = 32;                // of memory, 16 bytes each
const DISK_ROWS = 64;
const HIDDEN = "What runs here sees no memory at this address.";

const $ = (id) => document.getElementById(id);
let engine = await Engine.load("lemu.wasm");

let state = null;
let registers = [];       // their names
let before = null;        // the state shown previously, to mark what changed
let running = false;
let selection = null;     // { register }, { addr } or { disk }
let memoryStart = 0x80000000n;
let diskStart = 0;
let showsDisk = false;    // instead of the memory
let memoryChosen = false; // whether the person asked for what the memory shows
let chain = null;         // the calls shown, and the positions to look at them from
let codeAt = null;        // address of the code that is shown instead of the next instruction
let printed = 0;          // bytes of output that the console shows
let picture = -1;         // frame that the canvas shows
let speed = 200_000;      // steps that take about a millisecond, times FRAME

const hex = (value, digits) => value.toString(16).padStart(digits, "0");
const digits = () => state.bits / 4;
const grouped = (value) => value.toLocaleString("en");

function element(tag, className, text) {
  const made = document.createElement(tag);
  if (className) made.className = className;
  if (text !== undefined) made.textContent = text;
  if (tag === "button") made.type = "button";
  return made;
}

// Work that takes long is done in parts, and the page lives on in between.

const PART = 25;    // milliseconds
const PATIENCE = 200; // milliseconds after which the page shows that it works

const works = new Map(); // what is being done, by kind: "opening" or "search"
const waiting = [];
const channel = new MessageChannel();
channel.port1.onmessage = () => waiting.shift()();

// Lets the browser handle events and draw. Unlike with timers, the work goes on
// when nobody looks at the page.
const breathe = () => new Promise((resolve) => {
  waiting.push(resolve);
  channel.port2.postMessage(null);
});

// Does the work of an engine, and lets `show` put the progress somewhere. Gives
// { answer } with what `take` returns then, or null if the work was cancelled or
// something else took its place. `cancelled` runs if the person did that.
async function finish(kind, worker, { text, show, cancelled, take }) {
  stopWork(kind);
  const work = { shown: null };
  works.set(kind, work);
  const began = performance.now();
  const all = Math.max(worker.workLeft(), 1);
  while (!worker.work(PART)) {
    if (!work.shown && performance.now() - began > PATIENCE) {
      work.shown = element("div", "work");
      work.bar = element("progress");
      const cancel = element("button", "", "Cancel");
      cancel.onclick = () => {
        stopWork(kind);
        cancelled?.();
      };
      work.shown.append(element("span", "", text), work.bar, cancel);
      show(work.shown);
    }
    if (work.bar) work.bar.value = 1 - worker.workLeft() / all;
    await breathe();
    if (works.get(kind) !== work) return null;
  }
  // The next call of the engine overwrites the answer, and whoever began a short
  // work goes on with other calls before it waits for this. One of them may
  // have stopped the work, too.
  const answer = take?.();
  await null;
  if (works.get(kind) !== work) return null;
  stopWork(kind);
  return { answer };
}

// Finds the answer to the question that the engine was asked last.
const search = (options) => finish("search", engine, { ...options, take: () => engine.answer() });

function stopWork(kind) {
  works.get(kind)?.shown?.remove();
  works.delete(kind);
}

function stopSearch() {
  stopWork("search");
  engine.cancelSearch();
}

const showWork = (shown) => $("work").append(shown);

// Opening

// `named` tells whether the engine has the names of the programs on the disk.
function opened(named = false) {
  running = false;
  before = null;
  selection = null;
  picture = -1;
  state = engine.state();
  registers = engine.registers();
  if (state.disk && !named) {
    const read = (offset, size) => engine.disk(offset, size);
    for (const { name, bytes } of programsOfXv6(read)) engine.addNames(name, bytes, true);
  }
  // Without a program there is nothing to use them on.
  for (const area of document.querySelectorAll("[inert]")) area.inert = false;
  $("link").disabled = $("save").disabled = false;
  memoryStart = state.pc & ~0xfn;
  memoryChosen = false;
  chain = null;
  diskStart = 0;
  codeAt = null;
  $("code").value = "";
  $("disk").hidden = !state.disk;
  $("kernel").hidden = state.append === null;
  $("append").value = state.append ?? "";
  showStorage(false);
  $("notice").textContent = "";
  $("message").className = "";
  showScreenArea(false);
  refresh(true);
}

function attempt(open, named) {
  stopWork("opening");
  try {
    stopWork("search");
    open();
  } catch (error) {
    fail(error);
    return false;
  }
  opened(named);
  return true;
}

// Starts a kernel again with the command line that was typed.
function startAgain(event) {
  event.preventDefault();
  attempt(() => engine.startAgain($("append").value), true);
}

function fail(error) {
  // The program before stays. If it went on, it would replace the message at once.
  setRunning(false);
  $("message").textContent = `This cannot be opened: ${error.message}.`;
  $("message").className = "bad";
}

const begins = (bytes, text) => new TextDecoder().decode(bytes.subarray(0, text.length)) === text;
const isSaved = (bytes) => begins(bytes, "LEMU");
const isElf = (bytes) => begins(bytes, "\x7fELF");
// The `Image` of a Linux kernel for AArch64, by its header of 64 bytes.
const isKernel = (bytes) => bytes.length >= 64 && begins(bytes.subarray(56), "ARM\x64");
// How the archives begin that Linux takes for a RAM disk. Studio has the same list,
// in studio/src/ui/workspace.rs.
const RAM_DISKS = [
  [0x30, 0x37, 0x30, 0x37, 0x30, 0x31], [0x30, 0x37, 0x30, 0x37, 0x30, 0x32], // cpio
  [0x1f, 0x8b],                         // gzip
  [0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], // xz
  [0x28, 0xb5, 0x2f, 0xfd],             // zstd
  [0x02, 0x21, 0x4c, 0x18],             // lz4
];
const isRamDisk = (bytes) =>
  RAM_DISKS.some((first) => first.every((byte, at) => bytes[at] === byte));

async function openIncluded({ name, at = "", disk, board }) {
  const load = async (file) => {
    const response = await fetch(`programs/${at}${file}`);
    if (!response.ok) throw new Error(`${file}: ${response.status}`);
    return new Uint8Array(await response.arrayBuffer());
  };
  let files;
  try {
    files = await Promise.all([name, disk].filter(Boolean).map(load));
  } catch (error) {
    return fail(error);
  }
  if (attempt(() => engine.open(name, files[0], board, files[1]))) setRunning(true);
}

function showName(name) {
  const known = PROGRAMS.some((program) => program.name === name);
  $("program").querySelector("[data-other]")?.remove();
  if (!known) {
    const option = new Option(name, name);
    option.dataset.other = "";
    $("program").append(option);
  }
  $("program").value = name;
}

// Where an ELF file begins to run.
function entry(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset);
  return bytes[4] === 2 ? view.getBigUint64(24, true) : BigInt(view.getUint32(24, true));
}

// Where the RAM of the machine begins that an ELF file is for: that of RISC-V,
// or of AArch64, which is machine 183.
function ram(bytes) {
  const machine = new DataView(bytes.buffer, bytes.byteOffset).getUint16(18, true);
  return machine === 183 ? 0x40000000n : 0x80000000n;
}

// One file, or several in any order: a program, what its disk contains, and
// ELF files that name what the program loads, such as a kernel and what runs in
// its processes. A kernel image is the program whatever else is there, and can have
// a RAM disk as well.
async function openFiles(list) {
  const files = await Promise.all(Array.from(list, async (file) => (
    { name: file.name, bytes: new Uint8Array(await file.arrayBuffer()) })));
  if (files.length === 1 && isSaved(files[0].bytes)) return openSaved(files[0].bytes);
  if (files.some(({ bytes }) => isSaved(bytes))) {
    return fail(new Error("a saved run is opened on its own, without other files"));
  }
  const elves = files.filter(({ bytes }) => isElf(bytes) && bytes.length >= 64);
  const kernels = files.filter((file) => !elves.includes(file) && isKernel(file.bytes));
  const others = files.filter((file) => !elves.includes(file) && !kernels.includes(file));
  // Without a kernel nothing would read a RAM disk, so any file is the disk.
  const initrds = others.filter(({ bytes }) => kernels.length > 0 && isRamDisk(bytes));
  const disks = others.filter((file) => !initrds.includes(file));
  if (kernels.length > 0 && Math.max(kernels.length, initrds.length, disks.length) > 1) {
    return fail(new Error("a kernel comes alone or with one RAM disk, one disk, and ELF files for names"));
  }
  // The first in memory is what the machine starts.
  const order = (a, b) => (entry(a.bytes) < entry(b.bytes) ? -1 : 1);
  const [first] = elves.filter(({ bytes }) => entry(bytes) >= ram(bytes)).sort(order);
  const program = files.length === 1 ? files[0] : kernels[0] ?? first ?? elves[0];
  if (!program || (files.length > 1 && disks.length > 1)) {
    return fail(new Error("it takes one program, or ELF files and one disk"));
  }
  const disk = files.length > 1 ? disks[0]?.bytes : undefined;
  const initrd = initrds[0]?.bytes;
  if (!attempt(() => engine.open(program.name, program.bytes, "", disk, initrd))) return;
  for (const { name, bytes } of elves) {
    if (bytes === program.bytes) continue;
    const error = engine.addNames(name, bytes, entry(bytes) < ram(bytes));
    if (error) notify(`${name}: ${error}`);
  }
  refresh();
}

// Everything is executed again. Until then the program before stays. False if
// the person did not want to wait.
async function openSaved(bytes) {
  try {
    const next = engine.opening(bytes);
    const text = "Executing the saved run again";
    if (!(await finish("opening", next, { text, show: showWork }))) return false;
    next.checkOpened();
    attempt(() => (engine = next));
  } catch (error) {
    fail(error);
  }
  return true;
}

// Sharing: the saved execution itself is in the link, so no server is involved.

function toBase64(bytes) {
  let text = "";
  for (let at = 0; at < bytes.length; at += 0x8000) {
    text += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
  }
  return btoa(text).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
}

function fromBase64(text) {
  const plain = atob(text.replaceAll("-", "+").replaceAll("_", "/"));
  return Uint8Array.from(plain, (c) => c.charCodeAt(0));
}

async function through(stream, bytes) {
  const result = new Blob([bytes]).stream().pipeThrough(stream);
  return new Uint8Array(await new Response(result).arrayBuffer());
}

async function copyLink() {
  const packed = await through(new CompressionStream("deflate-raw"), engine.save());
  const link = new URL(`#run=${toBase64(packed)}`, location.href).href;
  history.replaceState(null, "", link);
  let copied = true;
  try {
    await navigator.clipboard.writeText(link);
  } catch {
    copied = false;
  }
  const size = `${grouped(Math.ceil(link.length / 1000))} kB`;
  notify(copied ? `Link copied, ${size}` : `The link is in the address bar, ${size}`);
}

async function openLink() {
  const packed = location.hash.match(/^#run=(.+)$/)?.[1];
  if (!packed) return false;
  if (!state) $("program").value = "";
  try {
    const bytes = await through(new DecompressionStream("deflate-raw"), fromBase64(packed));
    return await openSaved(bytes);
  } catch {
    fail(new Error("the link is damaged or incomplete"));
    return true;
  }
}

function saveFile() {
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([engine.save()]));
  link.download = `${state.name.replace(/\.\w+$/, "")}-${state.position}.lemu`;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 10_000);
  notify("Saved");
}

let notice;
function notify(text) {
  $("notice").textContent = text;
  clearTimeout(notice);
  notice = setTimeout(() => ($("notice").textContent = ""), 6000);
}

// Running

function setRunning(value) {
  if (running === value) return;
  running = value;
  if (running) {
    codeAt = null;
    stopSearch();
    keepTimeFromHere();
    requestAnimationFrame(frame);
  }
  refresh();
}

let last;                 // when the two clocks were compared, and the time on the machine's

function keepTimeFromHere() {
  last = { at: performance.now(), time: state.time };
}

// The machine's clock follows the real one, as far as the page is fast enough.
function frame() {
  if (!running) return;
  const now = performance.now();
  // One that fell behind does not hurry to catch up.
  const due = Math.min(last.time + (now - last.at) * (CLOCK / 1000), state.time + CLOCK / 10);
  let goes = true;
  // A machine that slept is ahead of the real clock, which has to catch up.
  if (due > state.time) {
    goes = engine.advance(speed, Math.floor(due));
    const took = Math.max(performance.now() - now, 0.1);
    const after = engine.state();
    const steps = after.position - state.position;
    if (steps >= speed) speed = Math.max(10_000, Math.round(speed * Math.min(2, FRAME / took)));
    last = { at: now, time: Math.min(due, after.time) };
  }
  if (!goes) {
    // Something may still arrive for a program that waits.
    const waits = engine.state().stop?.kind === "sleep";
    running = waits;
    if (waits) last = { at: now, time: engine.state().time };
  }
  refresh();
  if (running) requestAnimationFrame(frame);
}

function go(position) {
  running = false;
  codeAt = null;
  engine.go(Math.max(0, Math.round(position)));
  refresh(true);
}

function step() {
  if (running) return setRunning(false);
  codeAt = null;
  engine.advance(1);
  refresh();
}

// Showing

function refresh(jumped = false) {
  before = state;
  state = engine.state();
  showTransport();
  showTyped();
  showMessage();
  showChain();
  showConsole(jumped);
  showScreen(jumped);
  showRegisters();
  showMemory();
  if (!running) {
    showListing();
    showCause();
  }
  document.body.classList.toggle("running", running);
}

function showTransport() {
  showName(state.name);
  $("board").textContent = `${state.isa} on the ${state.board} board`;
  $("run").textContent = running ? "Pause" : "Run";
  $("first").disabled = $("back").disabled = state.position === state.start;
  $("last").disabled = state.position === state.end;
  $("timeline").max = state.end;
  $("timeline").value = state.position;
  if (document.activeElement !== $("position")) $("position").value = grouped(state.position);
  $("end").textContent = `of ${grouped(state.end)}`;
}

let typed = "";           // what the row of typed lines shows

// What was typed, to go to right before it.
function showTyped() {
  const box = $("typed");
  const lines = engine.typed();
  const content = JSON.stringify(lines);
  // Buttons that are replaced all the time cannot be clicked.
  if (content !== typed) {
    typed = content;
    box.parentElement.hidden = lines.length === 0;
    const old = box.childElementCount;
    box.replaceChildren(...lines.map(({ position, text }) => {
      const line = element("button", "", text || "Enter");
      line.dataset.position = position;
      line.title = `Go back to before “${text || "Enter"}” was typed`;
      line.onclick = () => go(position);
      return line;
    }));
    if (lines.length !== old) box.scrollLeft = box.scrollWidth;
  }
  for (const line of box.children) {
    line.classList.toggle("later", Number(line.dataset.position) >= state.position);
  }
}

function showMessage() {
  const stop = state.stop;
  const past = state.position < state.end;
  let text = stop?.text ?? "";
  if (!stop && !running && past) {
    text = "This is the past. Run repeats what happened; typing or changing something starts another future"
      + (state.other ? ", in place of the one kept aside." : ".");
  } else if (!stop && state.other) {
    text = "You changed the past. Both futures are kept.";
  }
  $("other").hidden = !state.other;
  $("message").textContent = text;
  $("message").className = stop?.kind === "fault" ? "bad" : stop ? "end" : "";
  $("why").hidden = running || !(stop?.kind === "fault" || stop?.failed);
  const asks = stop?.kind === "answer" && !running;
  if (asks && $("answer").hidden) setTimeout(() => $("value").focus());
  $("answer").hidden = !asks;
}

const decoder = new TextDecoder();

function showConsole(jumped) {
  const box = $("console");
  if (jumped || state.printed < printed) {
    printed = Math.max(0, state.printed - LONGEST_CONSOLE);
    box.textContent = "";
  }
  if (state.printed === printed) return;
  const text = decoder.decode(engine.output(printed)).replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "");
  printed = state.printed;
  let shown = box.textContent;
  for (const c of text) {
    if (c === "\b") shown = shown.slice(0, -1);
    else if (c !== "\r" && c !== "\x07") shown += c;
  }
  box.textContent = shown.slice(-LONGEST_CONSOLE);
  box.scrollTop = box.scrollHeight;
}

function showScreenArea(visible) {
  document.querySelector("main").classList.toggle("screened", visible);
  document.querySelector(".screen").hidden = !visible;
}

// The screen appears once a program has completed a picture on it.
function showScreen(jumped) {
  const hidden = document.querySelector(".screen").hidden;
  if (hidden && !state.frames) return;
  if (hidden) showScreenArea(true);
  $("hint").textContent = running ? "click it to use the keyboard" : "click a pixel to see what drew it";
  if (!jumped && running && state.frames === picture) return;
  const screen = engine.screen();
  picture = screen.frames;
  const canvas = $("screen");
  if (canvas.width !== screen.width || canvas.height !== screen.height) {
    canvas.width = screen.width;
    canvas.height = screen.height;
  }
  const image = new ImageData(screen.pixels, screen.width, screen.height);
  canvas.getContext("2d").putImageData(image, 0, 0);
}

// Whether a register holds a number of floating point, and not bits that can be
// anything.
const isFloat = (register) => state.floats && register >= INTEGERS;

function showRegisters() {
  const box = $("registers");
  box.classList.toggle("wide", state.bits === 64);
  const stepped = before !== null && Math.abs(state.position - before.position) === 1;
  if (box.dataset.names !== registers.join()) {
    box.dataset.names = registers.join();
    box.replaceChildren();
    // The program counter comes first. A register that is always zero, if the
    // machine has one, is left out.
    const shown = registers.map((name, index) => ({ name, index }))
      .filter(({ index }) => index !== state.zero);
    for (const { name, index } of [{ name: "pc" }, ...shown]) {
      if (index === INTEGERS) {
        box.append(element("h3", "", state.floats ? "Floating point" : "Vectors"));
      }
      const cell = element("button", "cell");
      cell.append(element("span", "name", name), element("span"));
      if (index === undefined) {
        cell.onclick = () => showMemoryAt(state.pc);
      } else {
        cell.dataset.index = index;
        cell.onclick = () => select({ register: index });
      }
      box.append(cell);
    }
  }
  for (const cell of box.querySelectorAll(".cell")) {
    // The cell without a number is the program counter.
    const isRegister = cell.dataset.index !== undefined;
    const index = Number(cell.dataset.index);
    const value = isRegister ? state.registers[index] : state.pc;
    const text = cell.lastChild;
    text.textContent = isFloat(index) ? state.numbers[index - INTEGERS] : hex(value, digits());
    text.className = value === 0n ? "zero" : "";
    const changed = isRegister && stepped && before.registers[index] !== value;
    cell.classList.toggle("changed", changed);
    cell.classList.toggle("chosen", isRegister && selection?.register === index);
  }
}

function showListing() {
  const at = codeAt ?? state.pc;
  $("place").textContent = (codeAt === null ? state.place : engine.label(codeAt)) ?? "";
  $("elsewhere").hidden = codeAt === null;
  const lines = engine.listing(at, 8, 48);
  const rows = lines.flatMap((line) => {
    const row = element("div", line.addr === state.pc ? "instruction now" : "instruction");
    const mark = element("button", "mark", line.breakpoint ? "●" : "");
    mark.title = line.breakpoint ? "Remove the breakpoint" : "Stop here";
    mark.setAttribute("aria-label", mark.title);
    mark.onclick = () => {
      engine.toggleBreakpoint(line.addr);
      showListing();
    };
    row.dataset.addr = line.addr;
    row.append(mark, element("span", "addr", hex(line.addr, 8)),
      element("span", "bytes", line.bytes), element("span", "name", line.name),
      element("span", "operands", line.operands));
    return line.label ? [element("div", "label", line.label), row] : [row];
  });
  $("listing").replaceChildren(...rows);
  const now = $("listing").querySelector(`[data-addr="${at}"]`);
  if (now) {
    const box = $("listing");
    const top = now.offsetTop - box.offsetTop;
    if (top < box.scrollTop || top + 54 > box.scrollTop + box.clientHeight) {
      box.scrollTop = top - box.clientHeight / 3;
    }
  }
}

// Until somebody asks for an address, the memory shows one that is there: a
// program may set up translation and lose the one it began at.
function findMemory() {
  const places = [memoryStart, state.registers[state.sp] & ~0xfn, state.pc & ~0xfn];
  memoryStart = places.find((addr) => engine.memory(addr, 16)) ?? memoryStart;
}

function showMemory() {
  if (!showsDisk && !memoryChosen) findMemory();
  const rows = [];
  for (let row = 0; row < (showsDisk ? DISK_ROWS : ROWS); row++) {
    const at = showsDisk ? diskStart + 16 * row : memoryStart + BigInt(16 * row);
    const bytes = showsDisk ? engine.disk(at, 16) : engine.memory(at, 16);
    if (!bytes) break;
    const line = element("div", "row");
    line.append(element("span", "addr", hex(at, 8)));
    const view = new DataView(bytes.buffer);
    for (let offset = 0; offset < 16; offset += 4) {
      const place = showsDisk ? { disk: at + offset } : { addr: at + BigInt(offset) };
      const word = element("button", "word", hex(view.getUint32(offset, true), 8));
      word.onclick = () => select(place);
      if (isSame(selection, place)) word.classList.add("chosen");
      line.append(word);
    }
    const text = Array.from(bytes, (b) => (b >= 32 && b < 127 ? String.fromCharCode(b) : "."));
    line.append(element("span", "text", text.join("")));
    rows.push(line);
  }
  if (rows.length === 0) {
    const missing = showsDisk ? "The disk ends before this." : HIDDEN;
    rows.push(element("div", "quiet", missing));
  }
  $("memory").replaceChildren(...rows);
}

const isSame = (a, b) =>
  a?.register === b?.register && a?.addr === b?.addr && a?.disk === b?.disk;

// Shows the disk or the memory.
function showStorage(disk) {
  if (disk !== showsDisk) $("address").value = "";
  showsDisk = disk;
  $("ram").setAttribute("aria-pressed", !disk);
  $("disk").setAttribute("aria-pressed", disk);
  $("address").placeholder = disk ? 'byte, 33*1024 or "text"' : "address or symbol";
}

function showMemoryAt(addr) {
  showStorage(false);
  memoryChosen = true;
  memoryStart = addr & ~0xfn;
  $("memory").scrollTop = 0;
  showMemory();
}

function showDiskAt(offset) {
  showStorage(true);
  diskStart = offset - offset % 16;
  $("memory").scrollTop = 0;
  showMemory();
}

// The place of a text in quotes after the one shown, or from the start again.
function findOnDisk(text) {
  const sought = [...new TextEncoder().encode(text)];
  const bytes = engine.disk(0, state.disk);
  const from = selection?.disk === undefined ? 0 : selection.disk + 4;
  const isAt = (at) => sought.every((byte, i) => bytes[at + i] === byte);
  for (let i = 0; i < bytes.length; i++) {
    const at = (from + i) % bytes.length;
    if (bytes[at] === sought[0] && isAt(at)) return at;
  }
  return null;
}

// A number, or a product of numbers.
function parsePlace(text) {
  const parts = text.split("*").map(parseNumber);
  if (parts.includes(null)) return null;
  const place = parts.reduce((product, part) => product * part, 1n);
  return place >= 0n && place < BigInt(state.disk) ? Number(place) : null;
}

function goToStorage(event) {
  event.preventDefault();
  const text = $("address").value;
  if (showsDisk) {
    const quoted = text.match(/^\s*"(.+?)"?\s*$/)?.[1];
    const offset = quoted ? findOnDisk(quoted) : parsePlace(text);
    if (offset === null) {
      return notify(quoted ? "That is not on the disk now"
        : `The disk has the bytes 0 to ${grouped(state.disk - 1)}`);
    }
    showDiskAt(offset);
    if (!running) select({ disk: offset - offset % 4 });
    return;
  }
  const addr = engine.find(text);
  if (addr === null) return notify("There is no such symbol or address");
  showMemoryAt(addr);
  // Whoever watches a running program goes on watching.
  if (!running) select({ addr: addr & ~3n });
}

// The calls that led to the present step

async function findCalls() {
  if (running) setRunning(false);
  const { position } = state;
  engine.askCalls();
  const text = "Looking for the calls that led here";
  const found = await search({ text, show: showWork, cancelled: stopSearch });
  if (!found) return;
  let from = position;
  const calls = found.answer.map((call) => {
    const at = from;
    from = call.call;
    return { ...call, at };
  });
  chain = { end: state.end, calls };
  showChain();
}

// Each call leads to where it was then: the innermost to where the question was
// asked, the others to the step that called the next one. The chain stays while
// somebody goes from one to the other.
function showChain() {
  if (!chain?.calls.some(({ at }) => at === state.position) || chain.end !== state.end) chain = null;
  const box = $("chain");
  box.hidden = chain === null;
  if (chain === null) return;
  box.replaceChildren(...chain.calls.map(({ name, trap, at }, index) => {
    const call = element("button", trap ? "trap" : "", trap ? `trap: ${name}` : name);
    call.title = index === 0 ? "Where you asked"
      : `Go to where it ${chain.calls[index - 1].trap ? "was interrupted or trapped" : `called ${chain.calls[index - 1].name}`}`;
    call.classList.toggle("chosen", at === state.position);
    call.onclick = () => go(at);
    return call;
  }));
}

// Code that does not run now

function goToCode(event) {
  event.preventDefault();
  const addr = engine.find($("code").value);
  if (addr === null) return notify("There is no such function or address");
  if (running) setRunning(false);
  codeAt = addr;
  $("listing").scrollTop = 0;
  showListing();
}

async function goToLastRun() {
  engine.askExecution(codeAt);
  const text = "Looking for its last run";
  const found = await search({ text, show: showWork, cancelled: stopSearch });
  if (!found) return;
  if (found.answer) go(found.answer.position);
  else notify("It has not run before this position");
}

function runUntilIt() {
  const line = engine.listing(codeAt, 0, 1)[0];
  if (!line) return notify("There is no instruction");
  if (!line.breakpoint) engine.toggleBreakpoint(line.addr);
  setRunning(true);
}

// The selected value and where it came from

function select(place) {
  selection = place;
  if (running) setRunning(false);
  showRegisters();
  showMemory();
  showCause();
}

function placeName({ register, addr, disk }) {
  if (register !== undefined) return registers[register];
  if (disk !== undefined) return `the disk at ${hex(disk, 8)}`;
  return engine.label(addr) || `the word at ${hex(addr, 8)}`;
}

// Shows a place as it was at another position, where a value came from it.
function follow(position, place) {
  if (place?.addr !== undefined) {
    place = { addr: place.addr & ~3n };
    showStorage(false);
    memoryChosen = true;
    memoryStart = place.addr & ~0xfn;
  } else if (place?.disk !== undefined) {
    place = { disk: place.disk - place.disk % 4 };
    showStorage(true);
    diskStart = place.disk - place.disk % 16;
  }
  selection = place;
  go(position);
}

async function findCause() {
  engine.askFailure();
  const text = "Looking for the instruction that failed";
  const found = await search({ text, show: showWork, cancelled: stopSearch });
  if (!found) return;
  const failure = found.answer;
  if (failure) follow(failure.position, failure.source);
  else notify("No instruction failed; the program ended by itself");
}

function selectedValue() {
  if (selection.register !== undefined) return state.registers[selection.register];
  const { addr, disk } = selection;
  const bytes = disk === undefined ? engine.memory(addr, 4) : engine.disk(disk, 4);
  return bytes ? BigInt(new DataView(bytes.buffer).getUint32(0, true)) : null;
}

let explained = null;     // the place that the panel is about

async function showCause() {
  const box = $("cause");
  stopSearch();
  const value = selection && selectedValue();
  $("change").hidden = value === null || selection.disk !== undefined;
  if (selection === null) {
    explained = null;
    $("selected").textContent = "Selection";
    box.replaceChildren(element("p", "quiet",
      `Select a register or a word of memory${state.disk ? " or of the disk" : ""} to see which instruction wrote it.`));
    return;
  }
  const { register, addr, disk } = selection;
  const name = placeName(selection);
  $("selected").textContent = register !== undefined ? name : name.replace(/^the \w/, (start) => start.at(-1).toUpperCase());
  if (value === null) {
    explained = null;
    box.replaceChildren(element("p", "quiet", HIDDEN));
    return;
  }
  const bits = `0x${hex(value, 1)}`;
  const number = isFloat(register) ? state.numbers[register - INTEGERS]
    : BigInt.asIntN(register !== undefined ? state.bits : 32, value);
  // Nothing tells what is in half a vector register.
  const isHalf = register >= INTEGERS && !isFloat(register);
  const described = element("p", "mono", isHalf ? bits : `${bits}  ${number}`);
  // Programs may begin at 0, but a small value is rather a number.
  const meaning = register >= INTEGERS || value < 100_000n ? "" : engine.label(value);
  if (meaning) described.append(element("span", "quiet", `  ${meaning}`));

  if (document.activeElement !== $("new")) {
    $("new").value = isFloat(register) ? number : bits;
  }

  // The value is known at once. Going step by step, the last explanation stays
  // until there is a new one, or the panel would flicker.
  if (isSame(explained, selection)) box.firstChild.replaceWith(described);
  else box.replaceChildren(described);
  explained = selection;

  if (register !== undefined) engine.askRegisterWrite(register);
  else if (disk !== undefined) engine.askDiskWrite(disk, 4);
  else engine.askMemoryWrite(addr, 4);
  const found = await search({
    text: "Looking for what wrote it",
    show: (shown) => box.replaceChildren(described, shown),
    cancelled: () => {
      stopSearch();
      const again = element("button", "", "Find what wrote it");
      again.onclick = showCause;
      box.replaceChildren(described, again);
    },
  });
  if (!found) return;
  const write = found.answer;
  const parts = [described];
  if (write.kind === "start") {
    parts.push(element("p", "quiet", "It has not changed since the start."));
  } else {
    const at = grouped(write.position);
    if (write.kind === "edit") {
      parts.push(element("p", "", `You changed it at position ${at}.`));
    } else {
      const where = write.place ? ` in ${write.place}` : "";
      parts.push(element("p", "", write.device
        ? `Written ${disk === undefined ? "by a device " : ""}at position ${at}, asked${where} by:`
        : `Written at position ${at}${where}:`));
      if (write.text) parts.push(element("p", "mono", write.text));
    }
    const there = element("button", "", "Go there");
    there.disabled = write.position === state.position;
    there.onclick = () => go(write.position);
    parts.push(there);
    const { source } = write;
    if (source) {
      const from = element("button", "", `Follow it to ${placeName(source)}`);
      from.onclick = () => follow(write.position, source);
      parts.push(from);
    }
  }
  box.replaceChildren(...parts);
}

function parseNumber(text) {
  const match = text.trim().match(/^(-?)(0x[0-9a-f]+|\d+)$/i);
  if (!match) return null;
  return match[1] ? -BigInt(match[2]) : BigInt(match[2]);
}

// What a floating point register holds for a number: a double, or a single if
// it ends in f, as they are shown. In hexadecimal, the bits.
function parseFloating(text) {
  if (/^\s*0x/i.test(text)) return parseNumber(text);
  const [, digits, single] = text.trim().match(/^(.*?)(f?)$/);
  const number = digits === "" ? NaN : Number(digits);
  if (Number.isNaN(number)) return null;
  const view = new DataView(new ArrayBuffer(8));
  if (!single) {
    view.setFloat64(0, number);
    return view.getBigUint64(0);
  }
  view.setUint32(0, 0xffffffff);
  view.setFloat32(4, number);
  return view.getBigUint64(0);
}

function change(event) {
  event.preventDefault();
  const { register, addr } = selection;
  const isFloating = isFloat(register);
  const value = (isFloating ? parseFloating : parseNumber)($("new").value);
  if (value === null) return notify("That is not a number");
  const error = register !== undefined
    ? engine.setRegister(register, BigInt.asUintN(isFloating ? 64 : state.bits, value))
    : engine.setWord(addr, value);
  $("new").blur();
  refresh();
  notify(error || "Changed. Run to see what happens.");
}

// Input for the program

function afterInput(taken) {
  if (!taken) notify("This machine does not listen to that");
  refresh();
  if (!taken) return;
  // Its clock may have been put on to the end of a long sleep, which is over now.
  keepTimeFromHere();
  setRunning(true);
}

function typeInto(event) {
  if (event.ctrlKey || event.metaKey || event.altKey) return;
  const special = { Enter: "\r", Backspace: "\b", Tab: "\t", Escape: "\x1b" };
  const text = special[event.key] ?? (event.key.length === 1 ? event.key : "");
  if (text) {
    event.preventDefault();
    sendText(text);
  }
}

function sendText(text) {
  const bytes = [...new TextEncoder().encode(text)];
  afterInput(bytes.every((byte) => engine.sendSerial(byte)));
}

const held = new Set();

function key(event, down) {
  if (event.metaKey || event.repeat) return;
  const name = KEYS[event.code] ?? event.code.replace(/^(Key|Digit)/, "");
  if (event.code === "Tab") return;
  event.preventDefault();
  if (!down && !held.delete(name)) return;
  if (down) held.add(name);
  if (engine.sendKey(name, down)) {
    refresh();
    keepTimeFromHere();
    setRunning(true);
  }
}

function answer(event) {
  event.preventDefault();
  const value = parseNumber($("value").value);
  if (value === null) return notify("That is not a number");
  $("value").value = "";
  afterInput(engine.sendAnswer(value));
}

// Wiring

for (const program of PROGRAMS) $("program").append(new Option(program.about, program.name));
$("program").onchange = () => {
  history.replaceState(null, "", location.pathname);
  const program = PROGRAMS.find(({ name }) => name === $("program").value);
  if (program) openIncluded(program);
};
$("open").onclick = () => $("file").click();
$("file").onchange = async () => {
  if ($("file").files.length) await openFiles($("file").files);
  $("file").value = "";
};
$("why").onclick = findCause;
$("link").onclick = copyLink;
$("save").onclick = saveFile;
$("run").onclick = () => setRunning(!running);
$("step").onclick = step;
$("back").onclick = () => go(state.position - 1);
$("first").onclick = () => go(state.start);
$("last").onclick = () => go(state.end);
$("timeline").oninput = () => go(Number($("timeline").value));
$("position").onchange = () => {
  const position = Number($("position").value.replace(/[\s,]/g, ""));
  $("position").blur();
  if (Number.isFinite(position)) go(position);
  else refresh();
};
$("console").onkeydown = typeInto;
$("console").onpaste = (event) => {
  event.preventDefault();
  sendText(event.clipboardData.getData("text").replace(/\r?\n/g, "\r"));
};
$("screen").onclick = (event) => {
  if (running) return;
  const canvas = $("screen");
  // The picture keeps its shape, at the top left of the element.
  const box = canvas.getBoundingClientRect();
  const scale = Math.min(box.width / canvas.width, box.height / canvas.height);
  const x = Math.floor((event.clientX - box.left) / scale);
  const y = Math.floor((event.clientY - box.top) / scale);
  if (x < 0 || x >= canvas.width || y < 0 || y >= canvas.height) return;
  const addr = state.pixels + BigInt(4 * (y * canvas.width + x));
  memoryChosen = true;
  memoryStart = addr & ~0xfn;
  select({ addr });
};
$("screen").onkeydown = (event) => key(event, true);
$("screen").onkeyup = (event) => key(event, false);
$("screen").onblur = () => {
  for (const name of held) engine.sendKey(name, false);
  held.clear();
};
$("kernel").onsubmit = startAgain;
$("answer").onsubmit = answer;
$("change").onsubmit = change;
$("goto").onsubmit = goToStorage;
$("ram").onclick = () => {
  showStorage(false);
  showMemory();
};
$("disk").onclick = () => {
  showStorage(true);
  showMemory();
};
$("calls").onclick = findCalls;
$("function").onsubmit = goToCode;
$("ran").onclick = goToLastRun;
$("stop").onclick = runUntilIt;
$("here").onclick = () => {
  codeAt = null;
  showListing();
};
$("other").onclick = () => {
  running = false;
  codeAt = null;
  engine.swapFuture();
  refresh(true);
};

document.onkeydown = (event) => {
  const busy = event.target.closest("input, select, #console, #screen");
  if (!state || busy || event.ctrlKey || event.metaKey || event.altKey) return;
  const action = {
    " ": () => setRunning(!running),
    ArrowLeft: () => go(state.position - 1),
    ArrowRight: step,
    Home: () => go(state.start),
    End: () => go(state.end),
  }[event.key];
  // Space on a button presses the button.
  if (!action || (event.key === " " && event.target.closest("button"))) return;
  event.preventDefault();
  action();
};
document.ondragover = (event) => event.preventDefault();
document.ondrop = (event) => {
  event.preventDefault();
  if (event.dataTransfer.files.length) openFiles(event.dataTransfer.files);
};
window.onhashchange = openLink;

if (!(await openLink())) await openIncluded(PROGRAMS[0]);
