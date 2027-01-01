// Uses the page in a headless Chromium as a person would.
//
//   node web/test.mjs [directory for screenshots]
//
// Needs `web/build.sh` to have run. CHROMIUM names the browser if it is not
// `chromium`. LEMU_LINUX names the output of
// `crates/lemu/tests/linux/build.sh`, and LEMU_AARCH64_LINUX that of
// `crates/lemu/tests/aarch64-linux/build.sh`; without them these Linuxes are left out.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, normalize } from "node:path";

const root = import.meta.dirname;
const pictures = process.argv[2];
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css" };

const server = createServer(async (request, response) => {
  const path = normalize(new URL(request.url, "http://page").pathname).replace(/\/$/, "/index.html");
  try {
    const file = await readFile(join(root, path));
    // Like a server that knows nothing about WebAssembly.
    response.setHeader("Content-Type", types[extname(path)] ?? "application/octet-stream");
    response.end(file);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise((listening) => server.listen(0, "127.0.0.1", listening));
const page = `http://127.0.0.1:${server.address().port}/`;

const profile = await mkdtemp(join(tmpdir(), "lemu-page-"));
const browser = spawn(process.env.CHROMIUM ?? "chromium", [
  "--headless=new", "--disable-gpu", "--no-first-run", "--remote-debugging-port=0",
  `--user-data-dir=${profile}`, "--window-size=1360,860", "about:blank",
], { stdio: ["ignore", "ignore", "pipe"] });

const address = await new Promise((found, failed) => {
  let log = "";
  browser.stderr.on("data", (data) => {
    log += data;
    const match = log.match(/ws:\/\/[^\s]+/);
    if (match) found(new URL(match[0]).host);
  });
  browser.on("exit", () => failed(new Error(`the browser ended:\n${log}`)));
});

const [target] = (await (await fetch(`http://${address}/json/list`)).json())
  .filter(({ type }) => type === "page");
const socket = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((open) => (socket.onopen = open));

const waiting = new Map();
const errors = [];
let calls = 0;
socket.onmessage = ({ data }) => {
  const message = JSON.parse(data);
  if (message.id) {
    waiting.get(message.id)(message);
    waiting.delete(message.id);
  } else if (message.method === "Runtime.exceptionThrown") {
    errors.push(message.params.exceptionDetails.exception?.description);
  } else if (message.method === "Log.entryAdded" && message.params.entry.level === "error") {
    errors.push(message.params.entry.text);
  }
};

async function call(method, params = {}) {
  const id = ++calls;
  const answer = await new Promise((resolve) => {
    waiting.set(id, resolve);
    socket.send(JSON.stringify({ id, method, params }));
  });
  if (answer.error) throw new Error(`${method}: ${answer.error.message}`);
  return answer.result;
}

async function evaluate(expression) {
  const { result, exceptionDetails } = await call("Runtime.evaluate", {
    expression, awaitPromise: true, returnByValue: true,
  });
  if (exceptionDetails) throw new Error(exceptionDetails.exception?.description);
  return result.value;
}

const follow = () => press("Follow");
const press = (name) => until(`the button ${name}`, `(() => {
  const button = [...document.querySelectorAll("#cause button")]
    .find((button) => button.textContent.startsWith("${name}"));
  button?.click();
  return button !== undefined;
})()`);
const pause = (ms) => new Promise((done) => setTimeout(done, ms));

async function until(what, expression, limit = 10_000) {
  for (const start = Date.now(); Date.now() - start < limit; await pause(50)) {
    if (await evaluate(expression)) return;
  }
  await picture("failed");
  throw new Error(`${what} did not happen. Message: ${await text("#message")}. Errors: ${errors}`);
}

// Clicks as soon as a search shows its progress, and gives the position before
// that. The page does it by itself, since a search may be over before a question
// from here arrives.
const clickInSearch = (selector) => evaluate(`new Promise((done, fail) => {
  const start = performance.now();
  const look = () => {
    if (document.querySelector("#cause progress")?.value > 0) {
      const position = document.querySelector("#position").value;
      document.querySelector(${quoted(selector)}).click();
      done(Number(position.replaceAll(",", "")));
    } else if (performance.now() - start > 10_000) {
      fail(new Error("no search showed its progress"));
    } else {
      setTimeout(look, 1);
    }
  };
  look();
})`);

const quoted = JSON.stringify;
const text = (selector) => evaluate(`document.querySelector(${quoted(selector)}).textContent`);
const click = (selector) => evaluate(`document.querySelector(${quoted(selector)}).click()`);
const position = () => evaluate(
  `Number(document.querySelector("#position").value.replaceAll(",", ""))`);
const consoleShows = (part) =>
  `document.querySelector("#console").textContent.includes(${quoted(part)})`;

async function type(characters) {
  await evaluate(`document.querySelector("#console").focus()`);
  for (const c of characters) {
    const named = c === "\r" ? { key: "Enter", code: "Enter", text: "\r" } : { key: c, text: c };
    await call("Input.dispatchKeyEvent", { type: "keyDown", ...named });
    await call("Input.dispatchKeyEvent", { type: "keyUp", ...named });
  }
}

async function hold(code, ms) {
  await call("Input.dispatchKeyEvent", { type: "keyDown", code, key: code });
  await pause(ms);
  await call("Input.dispatchKeyEvent", { type: "keyUp", code, key: code });
}

async function picture(name) {
  if (!pictures) return;
  const { data } = await call("Page.captureScreenshot");
  await writeFile(join(pictures, `${name}.png`), Buffer.from(data, "base64"));
}

async function open(url) {
  await call("Page.navigate", { url: "about:blank" });
  await call("Page.navigate", { url });
  await until("opening the page", `document.querySelector("#listing .now") !== null
    || document.querySelector("#console")?.textContent.length > 0
    || document.querySelector("#message")?.textContent.length > 0`);
}

// Opens a program that is included. The one before stays until it has arrived.
async function pick(name) {
  await evaluate(`{
    document.querySelector("#code").value = "of the program before";
    const select = document.querySelector("#program");
    select.value = ${quoted(name)};
    select.dispatchEvent(new Event("change"));
  }`);
  await until(`the program ${name}`, `document.querySelector("#code").value === ""`);
}

// Waits until the panel about the selection says something.
const explains = (what) => until(`the explanation ${what}`,
  `${what}.test(document.querySelector("#cause").textContent)`, 60_000);

// Goes to an address of the memory of a paused machine, which selects it.
async function selectWord(place) {
  await evaluate(`{
    document.querySelector("#address").value = ${quoted(place)};
    document.querySelector("#goto").requestSubmit();
  }`);
}

// Opens files as the button of the page does.
async function chooseFiles(files) {
  const { root: { nodeId } } = await call("DOM.getDocument");
  const input = await call("DOM.querySelector", { nodeId, selector: "#file" });
  await call("DOM.setFileInputFiles", { nodeId: input.nodeId, files });
}

// Shows the code of a function, wherever the machine is.
const showFunction = (name) => evaluate(`{
  document.querySelector("#code").value = ${quoted(name)};
  document.querySelector("#function").requestSubmit();
}`);

const register = (name) => `[...document.querySelectorAll("#registers .cell")]
  .find((cell) => cell.firstChild.textContent === "${name}")`;

const goToPosition = (position) => evaluate(`{
  const position = document.querySelector("#position");
  position.value = "${position}";
  position.dispatchEvent(new Event("change"));
}`);

// Programs for AArch64 that the tests of the library keep.
const aarch64 = join(root, "../crates/lemu/tests");
const onAarch64 = `document.querySelector("#board").textContent === "AArch64 on the virt board"`;

const scenarios = {
  async "a panic is traced back and avoided in another future"() {
    await open(page);
    await until("the prompt", consoleShows("\n> "));
    await type("ps\r");
    await until("the list of tasks", consoleShows("primes\n"));
    await picture("system");
    await type("rename 1 primefinder\r");
    await until("the panic", consoleShows("kernel panic: exception 5"));
    assert.match(await text("#message"), /exit code 1/);
    const end = await position();

    // From the instruction that failed, by way of the pointer it used, to the
    // one that broke the pointer.
    await click("#why");
    assert.ok(await position() < end);
    await picture("cause");
    await follow();
    assert.equal(await text("#selected"), "tasks+0x101c");
    await explains(/in rename/);
    await picture("pointer");
    await press("Go there");
    assert.match(await text("#place"), /^rename/);
    assert.equal(await evaluate(consoleShows("kernel panic")), false);
    await picture("past");

    // A step back and forward again is where it was.
    const there = await position();
    await click("#back");
    assert.equal(await position(), there - 1);
    await click("#step");
    assert.equal(await position(), there);

    // Repeating the past ends in the same panic.
    await click("#run");
    await until("the same panic", consoleShows("kernel panic: exception 5"));
    assert.equal(await position(), end);
  },

  async "a link opens at the same position"() {
    await pick("system-nemu.elf");
    await until("the prompt", consoleShows("\n> "));
    await type("rename 1 primefinder\r");
    await until("the panic", consoleShows("kernel panic: exception 5"));
    await click("#why");
    await follow();
    await press("Go there");
    const [there, shown] = [await position(), await text("#registers")];
    await click("#link");
    await until("the link", `location.hash.startsWith("#run=")`);
    const link = await evaluate("location.href");
    await open(link);
    assert.equal(await position(), there);
    assert.equal(await text("#registers"), shown);
    assert.match(await text("#place"), /^rename/);
    await picture("shared");
    await open(`${link.slice(0, -40)}`);
    assert.match(await text("#message"), /cannot be opened/);
  },

  async "a machine with several harts is refused, and the one before stays"() {
    await open(page);
    await until("the prompt", consoleShows("\n> "));
    const before = await evaluate(`document.querySelector("#program").value`);
    // Saved by `lemu run --harts 2`, and by `lemu gdb` while one hart went on alone.
    const saved = {
      "two.lemu": "4c454d55040968617274732e62696e10b7130080130e10002fa0c3016f000000"
        + "0562617369630000000205010000c801c80100b8822b832e176532",
      "alone.lemu": "4c454d55040968617274732e62696e10b7130080130e10002fa0c3016f000000"
        + "0562617369630000000205010001000a01ffffffffffffffffff011e1e0024baac27a892af7d",
    };
    const folder = await mkdtemp(join(tmpdir(), "lemu-harts-"));
    try {
      for (const [name, bytes] of Object.entries(saved)) {
        await writeFile(join(folder, name), Buffer.from(bytes, "hex"));
      }
      await writeFile(join(folder, "bad.elf"), "\x7fELF".padEnd(64, "x"));
      const kernel = join(root, "programs/system-nemu.elf");
      for (const [files, reason] of [
        [[join(folder, "two.lemu")], /several harts/],
        [[join(folder, "alone.lemu")], /several harts/],
        // Nor is it the disk of a program.
        [[kernel, join(folder, "two.lemu")], /saved/],
        [[join(folder, "bad.elf")], /cannot be opened/],
      ]) {
        // While it runs, it writes its own messages.
        if (await text("#run") === "Run") await click("#run");
        await until("the machine to run", `document.querySelector("#message").textContent === ""`);
        const { root: { nodeId } } = await call("DOM.getDocument");
        const input = await call("DOM.querySelector", { nodeId, selector: "#file" });
        await call("DOM.setFileInputFiles", { nodeId: input.nodeId, files });
        await until("the refusal", `document.querySelector("#message").textContent !== ""`);
        await pause(200);
        assert.match(await text("#message"), reason);
        assert.equal(await text("#run"), "Run");
        assert.equal(await evaluate(`document.querySelector("#program").value`), before);
      }
    } finally {
      await rm(folder, { recursive: true });
    }
  },

  async "a program goes on while its memory is looked at"() {
    await open(page);
    await until("the prompt", consoleShows("\n> "));
    await click("#run");
    await selectWord("tasks");
    await explains(/Written|not changed/);
    // The answer about the word is there at once, and the program runs already.
    await type("ps\r");
    await until("the list of tasks", consoleShows("primes\n"));
  },

  async "an operating system runs programs from its disk"() {
    await open(page);
    await pick("kernel");
    await until("the shell", consoleShows("init: starting sh\n$ "), 60_000);
    await type("ls\r");
    await until("the list of files", consoleShows("console        3 23 0\n$ "));

    // The first block that the kernel keeps came from the disk.
    await click("#run");
    await selectWord("bcache+0x70");
    await explains(/Written by a device.*asked in virtio_disk_rw/);
    await click("#run");
    await picture("xv6");
    await click("#run");
    const before = await position();
    await type("echo kept > note\r");
    await type("cat note\r");
    await until("the file", consoleShows("kept\n$ "));

    // Before the file was written, it is not on the disk.
    await evaluate(`{
      const slider = document.querySelector("#timeline");
      slider.value = ${before};
      slider.dispatchEvent(new Event("input"));
    }`);
    await type("cat note\r");
    await until("the error", consoleShows("cat: cannot open note"));
  },

  async "the page lives on while it searches a long past"() {
    await evaluate(`document.querySelector("#run").textContent === "Pause"
      && document.querySelector("#run").click()`);
    // On a fast computer the searches would end before they show their progress.
    await call("Emulation.setCPUThrottlingRate", { rate: 6 });
    // Nothing ever wrote to this word, but its neighbours change all the time.
    await selectWord("ticks+0x4");
    const there = await clickInSearch("#back");
    assert.equal(await position(), there - 1);
    await clickInSearch("#cause .work button");
    assert.equal(await evaluate(`document.querySelector("#cause progress")`), null);
    await press("Find");
    await explains(/not changed since the start/);
    // The next instruction does not need another search.
    await click("#back");
    await explains(/not changed since the start/);

    await click("#link");
    await until("the link", `location.hash.startsWith("#run=")`);
    const at = await position();
    const link = await evaluate("location.href");
    await call("Page.navigate", { url: "about:blank" });
    await call("Page.navigate", { url: link });
    await until("the progress, with the page waiting", `document.querySelector("#work progress")?.value > 0
      && document.querySelector("main").inert`);
    await picture("opening");
    await until("the saved run", `document.querySelector("#position")?.value.replaceAll(",", "") === "${at}"`, 60_000);
    assert.ok(await evaluate(`!document.querySelector("main").inert`));
    await call("Emulation.setCPUThrottlingRate", { rate: 1 });
  },

  async "another command is typed before one that was typed"() {
    await open(page);
    await pick("kernel");
    await until("the shell", consoleShows("init: starting sh\n$ "), 60_000);
    await type("echo hello world > note\r");
    await until("the prompt", consoleShows("> note\n$ "));
    await type("cat note\r");
    await until("the file", consoleShows("hello world\n$ "));
    const typed = `[...document.querySelectorAll("#typed button")].map((line) => line.textContent).join()`;
    assert.equal(await evaluate(typed), "echo hello world > note,cat note");

    await click("#typed button:nth-child(2)");
    assert.equal(await evaluate(consoleShows("cat note")), false);
    assert.equal(await evaluate(`document.querySelector("#typed .later").textContent`), "cat note");
    await type("echo other > note\r");
    await until("the prompt", consoleShows("echo other > note\n$ "));
    await type("cat note\r");
    await until("the other text", consoleShows("other\n$ "));
    await picture("futures");
    await click("#other");
    assert.ok(await evaluate(consoleShows("hello world\n$ ")));
    assert.equal(await evaluate(typed), "echo hello world > note,cat note");
  },

  async "a system call is found, before and after"() {
    const goTo = (name) => evaluate(`{
      document.querySelector("#code").value = ${quoted(name)};
      document.querySelector("#function").requestSubmit();
    }`);
    const end = await position();
    await goTo("sys_open");
    assert.equal(await text("#place"), "sys_open");
    assert.equal(await position(), end);
    await picture("function");
    await click("#ran");
    await until("its last run", `document.querySelector("#listing .now") !== null
      && document.querySelector("#elsewhere").hidden`);
    assert.equal(await text("#place"), "sys_open");
    assert.ok(await position() < end);
    assert.ok(await evaluate(consoleShows("$ cat note")));

    await click("#last");
    await goTo("sys_mkdir");
    await click("#ran");
    await until("that it never ran", `document.querySelector("#notice").textContent.includes("not run")`);
    await click("#stop");
    await type("mkdir new\r");
    await until("the breakpoint",
      `document.querySelector("#message").textContent.includes("breakpoint")`);
    assert.equal(await text("#place"), "sys_mkdir");
    await click("#listing .now .mark");
    await click("#run");
    await until("the prompt", consoleShows("mkdir new\n$ "));
    await click("#run");
  },

  async "a text on the disk is followed to where it came from"() {
    await click("#disk");
    await selectWord('"hello world"');
    await until("the button", `document.querySelector("#cause").textContent.includes("Follow")`);
    assert.match(await text("#memory .row .text"), /^hello world/);
    await explains(/asked in virtio_disk_rw/);
    await picture("disk");
    await follow();
    assert.match(await text("#selected"), /^bcache/);
    assert.match(await text("#memory .row .text"), /hello wo/);
    await explains(/in memmove/);

    // Who had it copied there: from memmove up to the system call.
    await press("Go there");
    const there = await position();
    await click("#calls");
    const calls = `[...document.querySelectorAll("#chain button")].map((call) => call.textContent).join(" ")`;
    await until("the calls", `/^memmove .*syscall usertrap trap: /.test(${calls})`, 60_000);
    await picture("calls");
    await evaluate(`[...document.querySelectorAll("#chain button")]
      .find((call) => call.textContent === "syscall").click()`);
    assert.match(await text("#place"), /^syscall/);
    assert.ok(await position() < there);
    await picture("caller");

    // The program that made the call has names, too, and they are its own.
    await evaluate(`[...document.querySelectorAll("#chain button")]
      .find((call) => call.textContent === "echo: main").click()`);
    assert.match(await text("#place"), /^echo: main/);
    // The process was a shell before, which did not call echo but became it.
    assert.match(await evaluate(calls), /echo: write echo: main( echo: start)?$/);
    await explains(/sees no memory at this address/);
    await picture("program");
    const called = await position();
    await evaluate(`{
      document.querySelector("#code").value = "write";
      document.querySelector("#function").requestSubmit();
      document.querySelector("#ran").click();
    }`);
    await until("the last run", `document.querySelector("#elsewhere").hidden
      && Number(document.querySelector("#position").value.replaceAll(",", "")) < ${called}`, 60_000);
    assert.equal(await text("#place"), "echo: write");

    await evaluate(`{
      const position = document.querySelector("#position");
      position.value = "${there}";
      position.dispatchEvent(new Event("change"));
    }`);
    await click("#calls");
    await until("the calls", `/^memmove .*echo: main/.test(${calls})`, 60_000);
    await click("#step");
    assert.ok(await evaluate(`document.querySelector("#chain").hidden`));

    // Programs share addresses, but not breakpoints: both have code at 0.
    await evaluate(`[...document.querySelectorAll("#chain button")]
      .find((call) => call.textContent === "echo: main").click()`);
    await evaluate(`{
      document.querySelector("#code").value = "0";
      document.querySelector("#function").requestSubmit();
    }`);
    await click(`#listing [data-addr="0"] .mark`);
    await click("#last");
    await type("cat README\r");
    await until("cat to end", consoleShows("$ cat README\nxv6 is"), 30_000);
    await until("the prompt", `document.querySelector("#console").textContent.endsWith("\\n$ ")`, 30_000);
    await type("echo more\r");
    await until("the breakpoint",
      `document.querySelector("#message").textContent.includes("breakpoint")`, 30_000);
    assert.equal(await text("#place"), "echo: main");
    await click("#listing .now .mark");

    // What was read from the disk leads there.
    await click("#first");
    await evaluate(`{
      const position = document.querySelector("#position");
      position.value = "70000000";
      position.dispatchEvent(new Event("change"));
    }`);
    await selectWord("bcache+0x70");
    await follow();
    assert.match(await text("#selected"), /^Disk at/);
    await explains(/not changed since the start/);
  },

  async "Linux is opened from files"() {
    const folder = process.env.LEMU_LINUX;
    if (!folder) return "no LEMU_LINUX";
    await open(page);
    const { root: { nodeId } } = await call("DOM.getDocument");
    const input = await call("DOM.querySelector", { nodeId, selector: "#file" });
    const files = ["init", "disk.img", "kernel/vmlinux", "linux.elf"].map((name) => join(folder, name));
    await call("DOM.setFileInputFiles", { nodeId: input.nodeId, files });
    await until("the program", `document.querySelector("#board").textContent.includes("virt")`);
    await click("#run");
    const began = Date.now();
    await until("the shell", consoleShows("\n$ "), 120_000);
    const seconds = ((Date.now() - began) / 1000).toFixed(1);
    const steps = await position();
    assert.ok(await evaluate(`document.querySelector("#memory .word") !== null`));
    await click("#run");
    assert.match(await text("#place"), /idle/);
    await click("#calls");
    await until("the calls", `document.querySelector("#chain").textContent.includes("start_kernel")`, 60_000);
    await picture("linux");
    await type("mount\r");
    await until("the disk", consoleShows("mount: 0"));
    await type("write one\r");
    await until("the prompt", `/write one\\n[^]*\\n\\$ $/.test(document.querySelector("#console").textContent)`);
    await type("cat /disk/new\r");
    await until("the file", consoleShows("cat /disk/new\none"));
    await click("#typed button:nth-child(2)");
    await type("write two\r");
    await until("the prompt", `/write two\\n[^]*\\n\\$ $/.test(document.querySelector("#console").textContent)`);
    await type("cat /disk/new\r");
    await until("the other file", consoleShows("cat /disk/new\ntwo"));
    await picture("linux-futures");
    return `the shell after ${seconds} s and ${steps} steps`;
  },

  async "a game listens to the keyboard"() {
    await open(page);
    await pick("snake-nemu.elf");
    await until("the first picture", `(() => {
      const canvas = document.querySelector("#screen");
      return canvas.width === 400
        && canvas.getContext("2d").getImageData(5, 5, 1, 1).data[0] === 0x2a;
    })()`);
    const head = `document.querySelector("#screen").getContext("2d")
      .getImageData(115, 155, 1, 1).data[0]`;
    assert.equal(await evaluate(head), 0xa8);
    await evaluate(`document.querySelector("#screen").focus()`);
    await hold("ArrowUp", 100);
    await until("the snake to move", `${head} !== 0xa8`);
    await click("#run");

    // Which instruction drew the wall in the corner?
    await evaluate(`{
      const box = document.querySelector("#screen").getBoundingClientRect();
      const at = { clientX: box.left + 2, clientY: box.top + 2 };
      document.querySelector("#screen").dispatchEvent(new MouseEvent("click", at));
    }`);
    await explains(/0x2a323a.*Written at position/);
    await press("Go there");
    assert.match(await text("#place"), /^restart/);
    await picture("snake");
  },

  async "a program that asks gets an answer"() {
    await pick("monitor.elf");
    await until("the question", `!document.querySelector("#answer").hidden`);
    await picture("question");
    const asked = await position();
    await evaluate(`{
      document.querySelector("#value").value = "2";
      document.querySelector("#answer").requestSubmit();
    }`);
    await until("the next question",
      `Number(document.querySelector("#position").value.replaceAll(",", "")) > ${asked}
        && !document.querySelector("#answer").hidden`);
  },

  async "a changed register starts another future"() {
    await evaluate(`document.querySelector("#registers").children[10].click()`);
    await evaluate(`{
      document.querySelector("#new").value = "-1";
      document.querySelector("#change").requestSubmit();
    }`);
    assert.equal(
      await evaluate(`document.querySelector("#registers").children[10].lastChild.textContent`),
      "ffffffff");
    await explains(/You changed it/);
  },

  async "floating point registers show numbers"() {
    await open(page);
    await pick("kernel");
    await until("the shell", consoleShows("init: starting sh\n$ "), 60_000);
    await click("#run");
    const cell = (name) => `[...document.querySelectorAll("#registers .cell")]
      .find((cell) => cell.firstChild.textContent === "${name}")`;
    const set = async (name, number) => {
      await evaluate(`${cell(name)}.click()`);
      await evaluate(`{
        document.querySelector("#new").value = "${number}";
        document.querySelector("#change").requestSubmit();
      }`);
      return evaluate(`${cell(name)}.lastChild.textContent`);
    };
    assert.equal(await set("fa0", "-1.5"), "-1.5");
    assert.equal(await set("ft11", "0.1f"), "0.1f");
    await explains(/0xffffffff3dcccccd +0.1f.*You changed it/);
    assert.equal(await set("ft0", "0x3ff0000000000000"), "1.0");
    await evaluate(`${cell("ft0")}.scrollIntoView()`);
    await picture("floating");
  },

  async "a program for AArch64 runs, goes back and is shared"() {
    await open(page);
    await chooseFiles([join(aarch64, "aarch64-programs/calls.elf")]);
    await until("the program", onAarch64);
    assert.equal(await evaluate(`document.querySelector("#program").value`), "calls.elf");
    assert.equal(await position(), 0);
    const names = await evaluate(`[...document.querySelectorAll("#registers .cell .name")]
      .map((name) => name.textContent).join()`);
    assert.match(names, /^pc,x0,x1,x2,.*,x30,sp,v0.lo,v0.hi,.*,v31.lo,v31.hi$/);
    assert.equal(names.split(",").length, 97);
    await click("#run");
    await until("the end", `document.querySelector("#message").textContent.includes("exit code 31")`);
    assert.equal(await text("#console"), "1 5 15 31\n");
    await picture("aarch64");

    const end = await position();
    await click("#back");
    assert.equal(await position(), end - 1);
    await click("#step");
    assert.equal(await position(), end);
    assert.match(await text("#message"), /exit code 31/);
    // It ends with a number that is not zero, but no instruction of it failed:
    // the calls of the system are none.
    await click("#why");
    await until("the answer", `document.querySelector("#notice").textContent.includes("No instruction failed")`);
    assert.equal(await position(), end);

    await goToPosition(end - 300);
    const [there, shown] = [await position(), await text("#registers")];
    assert.equal(there, end - 300);
    await click("#link");
    await until("the link", `location.hash.startsWith("#run=")`);
    const link = await evaluate("location.href");
    await open(link);
    assert.ok(await evaluate(onAarch64));
    assert.equal(await position(), there);
    assert.equal(await text("#registers"), shown);
    await click("#last");
    assert.equal(await position(), end);
    assert.equal(await text("#console"), "1 5 15 31\n");
  },

  async "a wrong argument of a system call for AArch64 is followed and corrected"() {
    await open(page);
    await chooseFiles([join(aarch64, "aarch64-programs/calls.elf")]);
    await until("the program", onAarch64);
    await click("#run");
    await until("the end", `document.querySelector("#message").textContent.includes("exit code 31")`);
    await click("#first");
    await showFunction("add");
    assert.equal(await text("#place"), "add");
    // The system adds the squares that the process gives it, one call for each.
    const value = (name) => evaluate(`${register(name)}.lastChild.textContent`);
    let [stops, before] = [0, await position()];
    await click("#stop");
    for (;;) {
      await until("the breakpoint", `document.querySelector("#message").textContent.includes("breakpoint")
        && Number(document.querySelector("#position").value.replaceAll(",", "")) > ${before}`);
      stops += 1;
      assert.equal(await text("#place"), "add");
      if (await value("x0") === "000000000000000a") break;
      before = await position();
      await click("#run");
    }
    // The square of three is not ten.
    assert.equal(stops, 3);
    const called = await position();

    // The handler of the exception loaded it from where the entry had put it,
    // and the process had computed it.
    await evaluate(`${register("x0")}.click()`);
    assert.equal(await text("#selected"), "x0");
    assert.ok(await evaluate(`${register("x0")}.classList.contains("chosen")`));
    await explains(/Written at position [\d,]+ in handle_exception\+0x[0-9a-f]+:ldr x0, \[x0\]/);
    await picture("aarch64-cause");
    await follow();
    await explains(/in entry\+0x[0-9a-f]+:stp x0, x1, \[sp\]/);
    assert.ok(await position() < called);
    await follow();
    assert.equal(await text("#selected"), "x0");
    await explains(/in square\+0x[0-9a-f]+:cinc x0, x8, eq/);

    await goToPosition(called);
    assert.equal(await value("x0"), "000000000000000a");
    await evaluate(`{
      document.querySelector("#new").value = "9";
      document.querySelector("#change").requestSubmit();
    }`);
    assert.equal(await value("x0"), "0000000000000009");
    await explains(/You changed it/);
    await click("#listing .now .mark");
    await click("#run");
    await until("the other end", `document.querySelector("#message").textContent.includes("exit code 30")`);
    assert.equal(await text("#console"), "1 5 14 30\n");
    assert.ok(await evaluate(`!document.querySelector("#other").hidden`));
    await picture("aarch64-future");
    await click("#other");
    assert.equal(await text("#console"), "1 5 15 31\n");
  },

  async "an operating system for AArch64 runs programs from its disk"() {
    await open(page);
    await chooseFiles(["kernel", "fs.img"].map((name) => join(aarch64, "aarch64-xv6", name)));
    await until("the program", onAarch64);
    assert.equal(await evaluate(`document.querySelector("#program").value`), "kernel");
    assert.ok(await evaluate(`!document.querySelector("#disk").hidden`));
    await click("#run");
    await until("the shell", consoleShows("init: starting sh\n$ "), 120_000);
    await type("ls\r");
    await until("the list of files", consoleShows("README         2 2 2425\n"));
    await until("the prompt", consoleShows("console        3 22 0\n$ "));
    await click("#run");
    await picture("aarch64-xv6");

    // The last system call that asked about a file, and who made it.
    const end = await position();
    await showFunction("sys_fstat");
    assert.equal(await text("#place"), "sys_fstat");
    await click("#ran");
    await until("its last run", `document.querySelector("#listing .now") !== null
      && document.querySelector("#elsewhere").hidden`);
    assert.equal(await text("#place"), "sys_fstat");
    assert.ok(await position() < end);
    await click("#calls");
    const calls = `[...document.querySelectorAll("#chain button")].map((call) => call.textContent).join(" ")`;
    await until("the calls", `/^sys_fstat syscall .*trap: .*ls: main/.test(${calls})`, 60_000);
    await picture("aarch64-calls");
    await evaluate(`[...document.querySelectorAll("#chain button")]
      .find((call) => call.textContent === "ls: main").click()`);
    assert.match(await text("#place"), /^ls: main/);
    // The program on the disk has names of its own where it runs.
    await showFunction("fmtname");
    assert.equal(await text("#place"), "fmtname");
    assert.equal(await text("#notice"), "");
    assert.ok(await evaluate(`document.querySelector("#listing .instruction") !== null`));

    // Before a file was written, it is not on the disk.
    await click("#last");
    const before = await position();
    assert.equal(before, end);
    await type("echo kept > note\r");
    await type("cat note\r");
    await until("the file", consoleShows("kept\n$ "));
    await evaluate(`{
      const slider = document.querySelector("#timeline");
      slider.value = ${before};
      slider.dispatchEvent(new Event("input"));
    }`);
    assert.equal(await evaluate(consoleShows("echo kept")), false);
    await type("cat note\r");
    await until("the error", consoleShows("cat: cannot open note"));
    assert.ok(await evaluate(`!document.querySelector("#other").hidden`));
  },

  async "a step over a load of a vector register is taken back"() {
    await open(page);
    await chooseFiles([join(aarch64, "aarch64-programs/copy.elf")]);
    await until("the program", onAarch64);
    const cells = () => evaluate(`[${register("v0.lo")}, ${register("v0.hi")}]
      .map((cell) => cell.lastChild.textContent + (cell.classList.contains("changed") ? " changed" : ""))
      .join()`);
    const first = ["1122334455667788", "99aabbccddeeff00"];
    const second = ["0123456789abcdef", "fedcba9876543210"];
    const changed = (halves) => halves.map((half) => `${half} changed`).join();

    await showFunction("copy");
    await click("#stop");
    const stopped = `document.querySelector("#message").textContent.includes("breakpoint")`;
    await until("the first call", stopped);
    const before = await position();
    await click("#run");
    await until("the second call", `${stopped}
      && Number(document.querySelector("#position").value.replaceAll(",", "")) > ${before}`);
    assert.equal(await text("#place"), "copy");
    assert.equal(await cells(), first.join());
    await click("#step");
    assert.equal(await cells(), changed(second));
    const headings = `[...document.querySelectorAll("#registers h3")].map((h3) => h3.textContent).join()`;
    assert.equal(await evaluate(headings), "Vectors");
    await click("#back");
    assert.equal(await cells(), changed(first));
    await click("#step");

    // The bits once: nothing tells what they stand for.
    await evaluate(`${register("v0.hi")}.click()`);
    await explains(/^0xfedcba9876543210Written at position [\d,]+ in copy:ldr q0, \[x1\]/);
    await evaluate(`${register("v0.hi")}.scrollIntoView()`);
    await picture("aarch64-vectors");
    await follow();
    assert.equal(await text("#selected"), "second+0x8");

    const change = async (value) => {
      await evaluate(`${register("v0.hi")}.click()`);
      await evaluate(`{
        document.querySelector("#new").value = "${value}";
        document.querySelector("#change").requestSubmit();
      }`);
      return evaluate(`${register("v0.hi")}.lastChild.textContent`);
    };
    assert.equal(await change("1.5"), first[1]);
    assert.equal(await text("#notice"), "That is not a number");
    assert.ok(await evaluate(`document.querySelector("#other").hidden`));
    assert.equal(await change("0x5"), "0000000000000005");
  },

  async "a kernel gets a RAM disk, a disk and a command line"() {
    const folder = await mkdtemp(join(tmpdir(), "lemu-kernel-"));
    try {
      const at = (name) => join(folder, name);
      const kernel = join(aarch64, "aarch64-programs/image.bin");
      const calls = join(aarch64, "aarch64-programs/calls.elf");
      const inRam = "070701 is what a RAM disk begins with\n";
      await writeFile(at("initrd"), inRam);
      await writeFile(at("other-initrd"), inRam);
      await writeFile(at("disk"), new Uint8Array(1 << 20));
      await writeFile(at("other-disk"), new Uint8Array(1 << 20));
      await writeFile(at("other.bin"), await readFile(kernel));
      const given = `document.querySelector("#append").value`;
      const asks = `!document.querySelector("#kernel").hidden`;

      await open(page);
      await chooseFiles([at("initrd"), at("disk"), kernel]);
      await until("the kernel", onAarch64);
      assert.ok(await evaluate(`!document.querySelector("#disk").hidden`));
      assert.ok(await evaluate(asks));
      assert.equal(await evaluate(given), "");
      await click("#run");
      await until("the end", `document.querySelector("#message").textContent === "The program ended."`);
      assert.ok(await evaluate(consoleShows("bootargs = none\n")));
      assert.ok(await evaluate(consoleShows(inRam)));

      const append = 'console=ttyAMA0 name="two words"';
      await evaluate(`{
        document.querySelector("#append").value = ${quoted(append)};
        document.querySelector("#kernel").requestSubmit();
      }`);
      assert.equal(await position(), 0);
      assert.equal(await text("#run"), "Run");
      assert.equal(await text("#console"), "");
      assert.equal(await text("#end"), "of 0");
      await picture("aarch64-kernel");
      await click("#run");
      await until("the end", `document.querySelector("#message").textContent === "The program ended."`);
      assert.ok(await evaluate(consoleShows(`bootargs = ${append}\n`)));
      assert.ok(await evaluate(consoleShows(inRam)));

      await click("#link");
      await until("the link", `location.hash.startsWith("#run=")`);
      const [link, end] = [await evaluate("location.href"), await position()];
      await open(link);
      assert.equal(await position(), end);
      assert.ok(await evaluate(asks));
      assert.equal(await evaluate(given), append);

      await chooseFiles([calls]);
      const name = `document.querySelector("#program").value`;
      await until("the other program", `${name} === "calls.elf"`);
      assert.equal(await evaluate(asks), false);

      for (const files of [[kernel, at("other.bin")], [at("initrd"), kernel, at("other-initrd")],
        [at("disk"), at("other-disk"), kernel]]) {
        await evaluate(`document.querySelector("#message").textContent = ""`);
        await chooseFiles(files);
        await until("the refusal", `document.querySelector("#message").textContent !== ""`);
        assert.match(await text("#message"), /a kernel comes alone or with one RAM disk, one disk/);
        assert.equal(await evaluate(name), "calls.elf");
      }
      await pick("system-nemu.elf");
      assert.equal(await evaluate(asks), false);
    } finally {
      await rm(folder, { recursive: true });
    }
  },

  async "Linux for AArch64 is opened from files"() {
    const folder = process.env.LEMU_AARCH64_LINUX;
    if (!folder) return "no LEMU_AARCH64_LINUX";
    await open(page);
    await chooseFiles(["Image", "initrd.cpio", "vmlinux", "init"].map((name) => join(folder, name)));
    await until("the kernel", onAarch64);
    await evaluate(`{
      document.querySelector("#append").value = "console=ttyAMA0";
      document.querySelector("#kernel").requestSubmit();
    }`);
    await click("#run");
    const began = Date.now();
    await until("the end", `document.querySelector("#message").textContent === "The program ended."`, 120_000);
    const seconds = ((Date.now() - began) / 1000).toFixed(1);
    const steps = await position();
    const shown = await text("#console");
    let from = 0;
    for (const line of ["Kernel command line: console=ttyAMA0", "Run /init as init process",
      "Hello from the RAM disk", "reboot: Power down"]) {
      const at = shown.indexOf(line, from);
      assert.ok(at >= 0, `${line} is not in its place in:\n${shown}`);
      from = at + line.length;
    }
    assert.doesNotMatch(shown, /Unhandled|Internal error|WARNING:|Kernel panic/);
    await picture("aarch64-linux");

    // The names of `vmlinux` stay when the kernel is started again.
    await showFunction("kernel_power_off");
    assert.equal(await text("#place"), "kernel_power_off");
    await click("#ran");
    await until("its last run", `document.querySelector("#listing .now") !== null
      && document.querySelector("#elsewhere").hidden`, 60_000);
    assert.equal(await text("#place"), "kernel_power_off");
    assert.ok(await position() < steps);
    return `the end after ${seconds} s and ${steps} steps`;
  },

  async "it fits a narrow window"() {
    await call("Emulation.setDeviceMetricsOverride",
      { width: 420, height: 900, deviceScaleFactor: 1, mobile: false });
    assert.ok(await evaluate("document.documentElement.scrollWidth <= 420"));
    await picture("narrow");
  },
};

let failed = false;
try {
  await call("Runtime.enable");
  await call("Log.enable");
  await call("Page.enable");
  for (const [name, scenario] of Object.entries(scenarios)) {
    const remark = await scenario();
    assert.deepEqual(errors, [], name);
    console.log(`ok    ${name}${remark ? ` (${remark})` : ""}`);
  }
} catch (error) {
  failed = true;
  console.error(error);
} finally {
  browser.removeAllListeners("exit");
  const gone = new Promise((exit) => browser.once("exit", exit));
  browser.kill();
  await gone;
  server.close();
  await rm(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
process.exit(failed ? 1 : 0);
