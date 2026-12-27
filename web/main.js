import { Engine } from "./engine.js";

const PROGRAMS = [
  { name: "system-nemu.elf", board: "nemu", about: "Small system with a bug" },
  { name: "kernel", at: "xv6/", disk: "fs.img", board: "virt", about: "xv6, a small Unix" },
  { name: "snake-nemu.elf", board: "nemu", about: "Snake" },
  { name: "monitor.elf", board: "basic", about: "Sensor monitor that asks for numbers" },
];

const REGISTERS = ["zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2",
  "a3", "a4", "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11",
  "t3", "t4", "t5", "t6"];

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

const $ = (id) => document.getElementById(id);
let engine = await Engine.load("rvbranch.wasm");

let state = null;
let before = null;        // the state shown previously, to mark what changed
let running = false;
let selection = null;     // { register } or { addr }
let memoryStart = 0x80000000n;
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

// Does the work of an engine and shows the progress in `box`. False if it was
// cancelled or something else took its place. `cancelled` runs if the person
// did that.
async function finish(kind, worker, { text, show, cancelled }) {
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
    if (works.get(kind) !== work) return false;
  }
  stopWork(kind);
  return true;
}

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

function opened() {
  running = false;
  before = null;
  selection = null;
  picture = -1;
  state = engine.state();
  // Without a program there is nothing to use them on.
  for (const area of document.querySelectorAll("[inert]")) area.inert = false;
  $("link").disabled = $("save").disabled = false;
  memoryStart = state.pc & ~0xfn;
  $("address").value = "";
  $("notice").textContent = "";
  $("message").className = "";
  showScreenArea(false);
  refresh(true);
}

function attempt(open) {
  stopWork("opening");
  try {
    stopWork("search");
    open();
  } catch (error) {
    running = false;
    fail(error);
    return false;
  }
  opened();
  return true;
}

function fail(error) {
  $("message").textContent = `This cannot be opened: ${error.message}.`;
  $("message").className = "bad";
}

const begins = (bytes, text) => new TextDecoder().decode(bytes.subarray(0, text.length)) === text;
const isSaved = (bytes) => begins(bytes, "RVBRANCH");
const isElf = (bytes) => begins(bytes, "\x7fELF");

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

// One file, or a program and what its disk contains, in any order.
async function openFiles(list) {
  const files = await Promise.all(Array.from(list, async (file) => (
    { name: file.name, bytes: new Uint8Array(await file.arrayBuffer()) })));
  const programs = files.filter(({ bytes }) => isElf(bytes));
  if (files.length > 2 || (files.length === 2 && programs.length !== 1)) {
    return fail(new Error("it takes one program, or an ELF file and one disk"));
  }
  const { name, bytes } = programs[0] ?? files[0];
  const disk = files.find((file) => file.bytes !== bytes)?.bytes;
  if (isSaved(bytes)) await openSaved(bytes);
  else attempt(() => engine.open(name, bytes, "", disk));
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
  link.download = `${state.name.replace(/\.\w+$/, "")}-${state.position}.rvbranch`;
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
    stopSearch();
    last = { at: performance.now(), time: state.time };
    requestAnimationFrame(frame);
  }
  refresh();
}

let last;

// The machine's clock follows the real one, as far as the page is fast enough.
function frame() {
  if (!running) return;
  const now = performance.now();
  const due = last.time + Math.min(now - last.at, 100) * (CLOCK / 1000);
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
  engine.go(Math.max(0, Math.round(position)));
  refresh(true);
}

function step() {
  if (running) return setRunning(false);
  engine.advance(1);
  refresh();
}

// Showing

function refresh(jumped = false) {
  before = state;
  state = engine.state();
  showTransport();
  showMessage();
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
  $("board").textContent = `on the ${state.board} board`;
  $("run").textContent = running ? "Pause" : "Run";
  $("first").disabled = $("back").disabled = state.position === state.start;
  $("last").disabled = state.position === state.end;
  $("timeline").max = state.end;
  $("timeline").value = state.position;
  if (document.activeElement !== $("position")) $("position").value = grouped(state.position);
  $("end").textContent = `of ${grouped(state.end)}`;
}

function showMessage() {
  const stop = state.stop;
  const past = state.position < state.end;
  let text = stop?.text ?? "";
  if (!stop && !running && past) {
    text = "This is the past. Run repeats what happened; typing or changing something starts another future.";
  }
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

function showRegisters() {
  const box = $("registers");
  box.classList.toggle("wide", state.bits === 64);
  const names = ["pc", ...REGISTERS.slice(1)];
  const stepped = before !== null && Math.abs(state.position - before.position) === 1;
  if (box.childElementCount !== names.length) {
    box.replaceChildren(...names.map((name, index) => {
      const cell = element("button", "cell");
      cell.append(element("span", "name", name), element("span"));
      if (index > 0) cell.onclick = () => select({ register: index });
      else cell.onclick = () => showMemoryAt(state.pc);
      return cell;
    }));
  }
  names.forEach((_, index) => {
    const value = index === 0 ? state.pc : state.registers[index];
    const old = index === 0 ? before?.pc : before?.registers[index];
    const cell = box.children[index];
    const text = cell.lastChild;
    text.textContent = hex(value, digits());
    text.className = value === 0n ? "zero" : "";
    const changed = index > 0 && stepped && old !== value;
    cell.classList.toggle("changed", changed);
    cell.classList.toggle("chosen", index > 0 && selection?.register === index);
  });
}

function showListing() {
  $("place").textContent = state.place ?? "";
  const lines = engine.listing(8, 48);
  const rows = lines.flatMap((line) => {
    const row = element("div", line.addr === state.pc ? "instruction now" : "instruction");
    const mark = element("button", "mark", line.breakpoint ? "●" : "");
    mark.title = line.breakpoint ? "Remove the breakpoint" : "Stop here";
    mark.setAttribute("aria-label", mark.title);
    mark.onclick = () => {
      engine.toggleBreakpoint(line.addr);
      showListing();
    };
    row.append(mark, element("span", "addr", hex(line.addr, digits())),
      element("span", "bytes", line.bytes), element("span", "name", line.name),
      element("span", "operands", line.operands));
    return line.label ? [element("div", "label", line.label), row] : [row];
  });
  $("listing").replaceChildren(...rows);
  const now = $("listing").querySelector(".now");
  if (now) {
    const box = $("listing");
    const at = now.offsetTop - box.offsetTop;
    if (at < box.scrollTop || at + 54 > box.scrollTop + box.clientHeight) {
      box.scrollTop = at - box.clientHeight / 3;
    }
  }
}

function showMemory() {
  const rows = [];
  for (let row = 0; row < ROWS; row++) {
    const addr = memoryStart + BigInt(16 * row);
    const bytes = engine.memory(addr, 16);
    if (!bytes) break;
    const line = element("div", "row");
    line.append(element("span", "addr", hex(addr, digits())));
    const view = new DataView(bytes.buffer);
    for (let at = 0; at < 16; at += 4) {
      const wordAt = addr + BigInt(at);
      const word = element("button", "word", hex(view.getUint32(at, true), 8));
      word.onclick = () => select({ addr: wordAt });
      if (selection?.addr === wordAt) word.classList.add("chosen");
      line.append(word);
    }
    const text = Array.from(bytes, (b) => (b >= 32 && b < 127 ? String.fromCharCode(b) : "."));
    line.append(element("span", "text", text.join("")));
    rows.push(line);
  }
  if (rows.length === 0) rows.push(element("div", "quiet", "There is no memory at this address."));
  $("memory").replaceChildren(...rows);
}

function showMemoryAt(addr) {
  memoryStart = addr & ~0xfn;
  $("memory").scrollTop = 0;
  showMemory();
}

// The selected value and where it came from

function select(place) {
  selection = place;
  if (running) setRunning(false);
  showRegisters();
  showMemory();
  showCause();
}

const placeName = ({ register, addr }) =>
  register ? REGISTERS[register] : engine.label(addr) || `the word at ${hex(addr, digits())}`;

// Shows a place as it was at another position, where a value came from it.
function follow(position, place) {
  if (place?.addr !== undefined) {
    place = { addr: place.addr & ~3n };
    memoryStart = place.addr & ~0xfn;
  }
  selection = place;
  go(position);
}

async function findCause() {
  engine.askFailure();
  const text = "Looking for the instruction that failed";
  if (!(await finish("search", engine, { text, show: showWork, cancelled: stopSearch }))) return;
  const failure = engine.answer();
  if (failure) follow(failure.position, failure.source);
  else notify("No instruction failed; the program ended by itself");
}

function selectedValue() {
  if (selection.register) return state.registers[selection.register];
  const bytes = engine.memory(selection.addr, 4);
  return bytes ? BigInt(new DataView(bytes.buffer).getUint32(0, true)) : 0n;
}

let explained = null;     // the register or address that the panel is about

async function showCause() {
  const box = $("cause");
  stopSearch();
  $("change").hidden = selection === null;
  if (selection === null) {
    explained = null;
    $("selected").textContent = "Selection";
    box.replaceChildren(element("p", "quiet",
      "Select a register or a word of memory to see which instruction wrote it."));
    return;
  }
  const { register, addr } = selection;
  const value = selectedValue();
  const label = addr === undefined ? "" : engine.label(addr);
  $("selected").textContent = register || label ? placeName(selection) : `Word at ${hex(addr, digits())}`;
  const signed = BigInt.asIntN(register ? state.bits : 32, value);
  const described = element("p", "mono", `0x${hex(value, 1)}  ${signed}`);
  const meaning = engine.label(value);
  if (meaning) described.append(element("span", "quiet", `  ${meaning}`));

  if (document.activeElement !== $("new")) $("new").value = `0x${hex(value, 1)}`;

  // The value is known at once. Going step by step, the last explanation stays
  // until there is a new one, or the panel would flicker.
  if (explained === (register ?? addr)) box.firstChild.replaceWith(described);
  else box.replaceChildren(described);
  explained = register ?? addr;

  if (register) engine.askRegisterWrite(register);
  else engine.askMemoryWrite(addr, 4);
  const done = await finish("search", engine, {
    text: "Looking for what wrote it",
    show: (shown) => box.replaceChildren(described, shown),
    cancelled: () => {
      stopSearch();
      const again = element("button", "", "Find what wrote it");
      again.onclick = showCause;
      box.replaceChildren(described, again);
    },
  });
  if (!done) return;
  const write = engine.answer();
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
        ? `Written by a device at position ${at}, asked${where} by:`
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

function change(event) {
  event.preventDefault();
  const value = parseNumber($("new").value);
  if (value === null) return notify("That is not a number");
  const { register, addr } = selection;
  const error = register
    ? engine.setRegister(register, BigInt.asUintN(state.bits, value))
    : engine.setWord(addr, value);
  $("new").blur();
  refresh();
  notify(error || "Changed. Run to see what happens.");
}

// Input for the program

function afterInput(taken) {
  if (!taken) notify("This machine does not listen to that");
  refresh();
  if (taken) setRunning(true);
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
  memoryStart = addr & ~0xfn;
  select({ addr });
};
$("screen").onkeydown = (event) => key(event, true);
$("screen").onkeyup = (event) => key(event, false);
$("screen").onblur = () => {
  for (const name of held) engine.sendKey(name, false);
  held.clear();
};
$("answer").onsubmit = answer;
$("change").onsubmit = change;
$("goto").onsubmit = (event) => {
  event.preventDefault();
  const addr = engine.find($("address").value);
  if (addr === null) return notify("There is no such symbol or address");
  showMemoryAt(addr);
  // Whoever watches a running program goes on watching.
  if (!running) select({ addr: addr & ~3n });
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
