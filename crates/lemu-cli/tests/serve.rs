//! `lemu serve` as a program uses it.

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Lines, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

/// Reads a number, stores its double, loads it again, and ends with it.
const PROGRAM: [u32; 7] = [
    0x1000_02b7, // 00: lui t0, 0x10000
    0x0002_a503, // 04: lw a0, 0(t0)
    0x00a5_0533, // 08: add a0, a0, a0
    0x8000_1137, // 0c: lui sp, 0x80001
    0x00a1_2023, // 10: sw a0, 0(sp)
    0x0001_2503, // 14: lw a0, 0(sp)
    0x0010_0073, // 18: ebreak
];
/// Each hart, whose number is in `a0`, calls a function that adds one to a counter
/// of all, and then goes round for ever.
const HARTS: [u32; 7] = [
    0x8000_13b7, // 00: lui t2, 0x80001
    0x0010_0e13, // 04: li t3, 1
    0x00c0_00ef, // 08: jal 14
    0x0010_0093, // 0c: li ra, 1
    0x0000_006f, // 10: j 10
    0x01c3_a02f, // 14: amoadd.w zero, t3, (t2)
    0x0000_8067, // 18: ret
];
/// Hart 1 waits for an interrupt, while the others go round.
const SLEEPER: [u32; 6] = [
    0x0015_4513, // 00: xori a0, a0, 1
    0x0005_1863, // 04: bnez a0, 14
    0x3044_6073, // 08: csrsi mie, 8
    0x1050_0073, // 0c: wfi
    0x0000_006f, // 10: j 10
    0x0000_006f, // 14: j 14
];

/// Runs for ever.
const LOOP: [u32; 1] = [0x0000_006f];

struct Client {
    server: Child,
    requests: Option<ChildStdin>,
    answers: Lines<BufReader<ChildStdout>>,
    next: u64,
}

impl Client {
    fn new() -> Self {
        let mut server = Command::new(env!("CARGO_BIN_EXE_lemu"))
            .arg("serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            requests: server.stdin.take(),
            answers: BufReader::new(server.stdout.take().unwrap()).lines(),
            server,
            next: 1,
        }
    }

    fn send(&mut self, message: &str) {
        let requests = self.requests.as_mut().unwrap();
        writeln!(requests, "{message}").unwrap();
    }

    fn receive(&mut self) -> Value {
        serde_json::from_str(&self.answers.next().unwrap().unwrap()).unwrap()
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(&json!({"id": id, "method": method, "params": params}).to_string());
        let answer = self.receive();
        assert_eq!(answer["id"], id);
        answer
    }

    #[track_caller]
    fn call(&mut self, method: &str, params: Value) -> Value {
        let mut answer = self.ask(method, params);
        assert!(answer.get("error").is_none(), "{method}: {answer}");
        answer["result"].take()
    }

    #[track_caller]
    fn fail(&mut self, method: &str, params: Value) -> String {
        let answer = self.ask(method, params);
        let message = answer["error"]["message"].as_str();
        message
            .unwrap_or_else(|| panic!("{method}: {answer}"))
            .into()
    }

    fn load(&mut self, name: &str, program: &[u32]) -> Value {
        self.load_with(name, program, json!({}))
    }

    fn load_with(&mut self, name: &str, program: &[u32], mut options: Value) -> Value {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let image = program.iter().flat_map(|word| word.to_le_bytes());
        std::fs::write(&path, image.collect::<Vec<_>>()).unwrap();
        options["path"] = json!(path);
        self.call("load", options)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // The end of the input ends the server.
        drop(self.requests.take());
        let ended = self.server.wait().unwrap();
        if !std::thread::panicking() {
            assert!(ended.success());
        }
    }
}

#[test]
fn a_wrong_value_is_followed_to_its_origin_and_corrected_in_the_past() {
    let mut client = Client::new();
    let loaded = client.load("serve.bin", &PROGRAM);
    assert_eq!(loaded["machine"], "main");
    assert_eq!(loaded["next"], "lui t0, 0x10000");

    let waiting = client.call("run", json!({}));
    let stopped = waiting["stopped"].as_str().unwrap();
    assert!(stopped.contains("`answers` sends one"), "{stopped}");
    client.call("change", json!({"answers": [21]}));
    let hit = client.call("run", json!({"stops": ["watch *0x80001000"]}));
    assert_eq!(
        (&hit["before"], &hit["after"]),
        (&json!("0x0"), &json!("0x2a"))
    );
    assert_eq!(hit["step"]["instruction"], "sw a0, 0(sp)");
    let end = client.call("run", json!({}));
    assert_eq!(end["stopped"], "the program ended with exit code 42");

    let origins = client.call("origin", json!({"location": "a0"}));
    let steps: Vec<_> = (0..3)
        .map(|i| {
            origins["origins"][i]["step"]["instruction"]
                .as_str()
                .unwrap()
        })
        .collect();
    assert_eq!(steps, ["lw a0, 0(sp)", "sw a0, 0(sp)", "add a0, a0, a0"]);

    let back = client.call("run", json!({"back": true, "stops": ["break 0x80000008"]}));
    assert_eq!((&back["position"], &back["end"]), (&json!(2), &json!(7)));
    let changed = client.call("change", json!({"set": {"a0": "a0 + 1"}}));
    let kept = changed["as_it_was"].as_str().unwrap().to_owned();
    let end = client.call("run", json!({}));
    assert_eq!(end["stopped"], "the program ended with exit code 44");

    let result = client.call("compare", json!({}));
    assert_eq!(result["same_until"], 2);
    let step = &result["first_step_with_another_effect"];
    assert_eq!(step["main"]["registers"]["a0"], "0x2c");
    assert_eq!(step[&kept]["registers"]["a0"], "0x2a");
    assert_eq!(result["at_the_ends"]["a0"], json!(["0x2c", "0x2a"]));
}

#[test]
fn a_comparison_says_so_if_nothing_that_it_lists_differs() {
    let mut client = Client::new();
    client.load("serve-inputs.bin", &PROGRAM);
    client.call("fork", json!({"name": "other"}));
    client.call("change", json!({"answers": [3]}));
    let result = client.call("compare", json!({"with": "main"}));
    assert_eq!(result["same"], false);
    let text = result["at_the_ends"]["elsewhere"].as_str().unwrap();
    assert!(text.contains("registers and memory are the same"), "{text}");
}

#[test]
fn mistakes_say_what_would_be_right() {
    let mut client = Client::new();
    assert!(client.fail("run", json!({})).contains("call `load` first"));
    client.load("serve-mistakes.bin", &PROGRAM);
    for (method, params, expected) in [
        ("rum", json!({}), "there are load, run, step"),
        (
            "run",
            json!({"stop": "break main"}),
            "it has: machine, hart, stops",
        ),
        (
            "run",
            json!({"stops": ["main"]}),
            "does not say what to stop for",
        ),
        ("run", json!({"stops": ["stop 5"]}), "write `break PLACE"),
        ("memory", json!({}), "needs the parameter `address`"),
        ("memory", json!({"address": 4}), "no memory at 0x4"),
        ("registers", json!({"machine": "x"}), "there are main"),
        ("goto", json!({"position": 5}), "there are 0 to 0"),
        ("registers", json!({"hart": 1}), "no hart 1; main has 1"),
        ("load", json!({"path": "x", "harts": 9}), "from 1 to 8"),
        ("load", json!({"path": "x", "seed": 9}), "at least 2"),
        (
            "load",
            json!({"path": "x", "harts": 2, "turns": 0}),
            "from 1 on",
        ),
        ("change", json!({}), "nothing to change"),
        ("change", json!({"press": "A"}), "no keyboard"),
        ("screen", json!({}), "`nemu` has one"),
    ] {
        let message = client.fail(method, params);
        assert!(message.contains(expected), "{method}: {message}");
    }
    // One of two changes is not possible, so neither is made.
    client.fail("change", json!({"set": {"a0": 5}, "press": "A"}));
    let values = client.call("evaluate", json!({"expressions": ["a0", "b0"]}));
    assert_eq!(values["a0"], "0x0 = 0");
    assert!(values["b0"]["error"].is_string());
    client.send("not json");
    assert_eq!(client.receive()["error"]["code"], -32700);
}

#[test]
fn a_request_can_be_taken_back_while_it_runs() {
    let mut client = Client::new();
    client.load("serve-loop.bin", &LOOP);
    client.send(r#"{"id": "long", "method": "run", "params": {"steps": "1000G"}}"#);
    client.send(
        r#"{"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": "long"}}"#,
    );
    // It gets no answer; the next one does.
    let here = client.call("machines", json!({}));
    assert!(here["machines"][0]["position"].as_u64().unwrap() < 1_000_000_000_000);
}

#[test]
fn a_long_opening_can_be_taken_back() {
    let mut client = Client::new();
    client.load("serve-long.bin", &LOOP);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("serve-long.lemu");
    client.call("run", json!({"steps": 100}));
    client.call("save", json!({"path": path}));
    let mut saved = lemu::Saved::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
    saved.end = 200_000_000_000;
    std::fs::write(&path, saved.to_bytes()).unwrap();

    let request = json!({"id": "long", "method": "load", "params": {"path": path}});
    client.send(&request.to_string());
    client.send(
        r#"{"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": "long"}}"#,
    );
    client.send(r#"{"id": "next", "method": "machines"}"#);
    // The one that was taken back has no answer, and its machine does not exist.
    let answer = client.receive();
    assert_eq!(answer["id"], "next", "{answer}");
    let machines = answer["result"]["machines"].as_array().unwrap();
    assert_eq!(machines.len(), 1);
}

#[test]
fn taking_back_what_has_been_answered_concerns_no_later_request() {
    let mut client = Client::new();
    let help = r#"{"id": "one", "method": "help"}"#;
    client.send(help);
    assert_eq!(client.receive()["id"], "one");
    client.send(
        r#"{"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": "one"}}"#,
    );
    client.send(help);
    client.send(r#"{"id": "two", "method": "help"}"#);
    assert_eq!(client.receive()["id"], "one");
}

#[test]
fn names_come_from_further_files() {
    let mut client = Client::new();
    client.load("bare.bin", &[0x0000_0013]); // nop
    let monitor = concat!(env!("CARGO_MANIFEST_DIR"), "/../../studio/demo/monitor.elf");
    let user = json!({"path": monitor, "user": true, "offset": "-0x7fff0000"});
    let added = client.call("add_symbols", user);
    assert!(added["added"].as_str().unwrap().contains("holds its code"));
    let symbols = client.call("symbols", json!({"containing": "_start"}));
    assert_eq!(symbols["functions"], json!({}));
    let program = &symbols["user_programs"]["monitor.elf"];
    assert_eq!(program["in_this_process"], false);
    assert_eq!(program["functions"]["_start"][0], "0x10000");

    client.call("add_symbols", json!({"path": monitor}));
    let code = client.call("code", json!({"count": 1}));
    assert_eq!(code["code"][0]["in"], "_start");
    let error = client.fail("add_symbols", json!({"path": "nowhere"}));
    assert!(error.contains("nowhere"), "{error}");
}

#[test]
fn it_is_a_server_of_the_model_context_protocol() {
    let mut client = Client::new();
    // With the handshake.
    let version = "2025-06-18";
    let hello = client.call(
        "initialize",
        json!({"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "test"}}),
    );
    assert_eq!(hello["protocolVersion"], version);
    assert_eq!(hello["serverInfo"]["name"], "lemu");
    client.send(r#"{"jsonrpc": "2.0", "method": "notifications/initialized"}"#);

    // Without it.
    let meta = |version| json!({"_meta": {"io.modelcontextprotocol/protocolVersion": version}});
    let about = client.call("server/discover", meta("2026-07-28"));
    assert_eq!(about["supportedVersions"][0], "2026-07-28");
    let refused = client.ask("tools/list", meta("1999-01-01"));
    assert_eq!(refused["error"]["code"], -32022);

    let tools = client.call("tools/list", json!({}));
    for tool in tools["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        for required in tool["inputSchema"]["required"].as_array().unwrap() {
            let name = required.as_str().unwrap();
            assert!(
                tool["inputSchema"]["properties"][name].is_object(),
                "{tool}"
            );
        }
    }
    // A failure is a result that the agent can read.
    let failed = client.call("tools/call", json!({"name": "run", "arguments": {}}));
    assert_eq!(failed["isError"], true);
    client.load("serve-mcp.bin", &PROGRAM);
    let done = client.call(
        "tools/call",
        json!({"name": "step", "arguments": {"steps": 1}}),
    );
    let text = done["content"][0]["text"].as_str().unwrap();
    let data: Value = serde_json::from_str(text).unwrap();
    assert_eq!(data["steps"][0]["registers"]["t0"], "0x10000000");
}

#[test]
fn one_of_several_harts_is_asked_about_and_stepped() {
    let mut client = Client::new();
    let turns = json!({"harts": 3, "turns": 2, "seed": 1});
    let loaded = client.load_with("serve-harts.bin", &HARTS, turns);
    assert_eq!(loaded["hart"], 0);

    // Three steps of hart 2, among which others made some.
    let stepped = client.call("step", json!({"hart": 2, "steps": 3}));
    let steps = stepped["steps"].as_array().unwrap();
    let places: Vec<_> = steps
        .iter()
        .inspect(|step| assert_eq!(step["hart"], 2))
        .map(|step| step["pc"].as_str().unwrap())
        .collect();
    assert_eq!(places, ["0x80000000", "0x80000004", "0x80000008"]);
    assert_eq!(
        (&stepped["hart"], &stepped["pc"]),
        (&json!(2), &json!("0x80000014"))
    );
    assert!(stepped["position"].as_u64() > Some(3), "{stepped}");
    let there = stepped["position"].clone();

    let registers = client.call("registers", json!({}));
    assert_eq!(
        (&registers["hart"], &registers["registers"]["a0"]),
        (&json!(2), &json!("0x2"))
    );
    let calls = client.call("stack", json!({}));
    assert_eq!(calls["calls"][0]["pc"], "0x80000014");
    assert_eq!(calls["calls"][1]["pc"], "0x80000008");
    let value = client.call("evaluate", json!({"hart": 1, "expressions": "a0"}));
    assert_eq!(value["a0"], "0x1 = 1");
    let machines = client.call("machines", json!({}));
    let harts = machines["machines"][0]["harts"].as_array().unwrap();
    assert_eq!(harts.len(), 3);
    assert_eq!(
        (&harts[2]["hart"], &harts[2]["pc"]),
        (&json!(2), &json!("0x80000014"))
    );
    let next = harts.iter().filter(|hart| hart["steps_next"] == true);
    assert_eq!(next.count(), 1);

    // Out of the function, and back over the call.
    let out = client.call("step", json!({"hart": 2, "calls": "out"}));
    assert_eq!(
        (&out["hart"], &out["pc"]),
        (&json!(2), &json!("0x8000000c"))
    );
    let steps = out["steps"].as_array().unwrap();
    assert!(steps.iter().all(|step| step["hart"] == 2), "{out}");
    let back = client.call("step", json!({"calls": "over", "back": true}));
    assert_eq!(
        (&back["hart"], &back["pc"]),
        (&json!(2), &json!("0x80000008"))
    );
    let back = client.call("step", json!({"back": true, "steps": 2}));
    assert_eq!(
        (&back["hart"], &back["pc"]),
        (&json!(2), &json!("0x80000000"))
    );

    // The number of a step means the hart that makes it, unless one is named.
    let step = client.call("goto", json!({"position": 0}));
    assert_eq!(step["hart"], 0);
    let step = client.call("goto", json!({"position": there, "hart": 2}));
    assert_eq!(
        (&step["hart"], &step["pc"]),
        (&json!(2), &json!("0x80000014"))
    );

    // A stop leads to the hart that caused it.
    client.call("goto", json!({"position": "start", "hart": 0}));
    let stops = json!(["break 0x80000018 if a0 == 1"]);
    let hit = client.call("run", json!({"stops": stops}));
    assert_eq!(
        (&hit["hart"], &hit["pc"]),
        (&json!(1), &json!("0x80000018"))
    );
    client.call("goto", json!({"position": "start"}));
    let hit = client.call("run", json!({"hart": 2, "stops": ["watch ra"]}));
    assert_eq!((&hit["hart"], &hit["step"]["hart"]), (&json!(2), &json!(2)));

    client.call("fork", json!({"name": "other"}));
    client.call("change", json!({"hart": 1, "set": {"s0": 7}}));
    let result = client.call("compare", json!({"with": "main"}));
    assert_eq!(result["at_the_ends"]["hart 1 s0"], json!(["0x7", "0x0"]));

    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("serve-harts.lemu");
    client.call("save", json!({"path": path}));
    let opened = client.call("load", json!({"path": path, "name": "opened"}));
    let machines = client.call("machines", json!({}));
    assert_eq!(
        machines["machines"][1]["harts"],
        machines["machines"][2]["harts"]
    );
    assert_eq!(opened["position"], hit["position"]);
}

#[test]
fn a_hart_that_waits_for_an_interrupt_is_listed_as_asleep() {
    let mut client = Client::new();
    let turns = json!({"harts": 3, "turns": 2});
    client.load_with("serve-sleeper.bin", &SLEEPER, turns);
    client.call("step", json!({"hart": 1, "steps": 4}));
    let machines = client.call("machines", json!({}));
    let harts = machines["machines"][0]["harts"].as_array().unwrap();
    let asleep: Vec<_> = harts.iter().map(|hart| hart["asleep"] == true).collect();
    assert_eq!(asleep, [false, true, false], "{machines}");
    assert_eq!(harts[1]["steps_next"], false);
}

#[test]
fn machines_of_both_instruction_sets_have_their_names_in_common() {
    const PROGRAMS: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lemu/tests/aarch64-programs"
    );
    let mut client = Client::new();
    let loaded = client.call("load", json!({"path": format!("{PROGRAMS}/calls.elf")}));
    assert_eq!(
        (&loaded["machine"], &loaded["isa"], &loaded["board"]),
        (&json!("main"), &json!("AArch64"), &json!("virt"))
    );
    client.call("change", json!({"set": {"v31.hi": 10}}));
    let registers = client.call("registers", json!({}));
    assert_eq!(registers["registers"]["v31.hi"], "0xa");
    assert_eq!(registers["registers"]["v0.lo"], "0x0");
    // The process has counted wrong, which the argument of a system call shows.
    let stopped = client.call("run", json!({"stops": ["break add if x0 == 10"]}));
    assert_eq!(
        (&stopped["stopped"], &stopped["position"]),
        (&json!("at a stop"), &json!(545))
    );
    let write = client.call("last_write", json!({"location": "x0"}));
    assert!(write.to_string().contains("ldr x0, [x0]"), "{write}");
    let origin = client.call("origin", json!({"location": "x0"})).to_string();
    assert!(
        origin.contains("cinc x0, x8, eq") && origin.contains("square"),
        "{origin}"
    );
    let stack = client.call("stack", json!({})).to_string();
    for function in ["add", "handle_exception", "vectors", "process"] {
        assert!(stack.contains(function), "{stack}");
    }
    client.call("fork", json!({"name": "fixed"}));
    client.call("change", json!({"set": {"x0": 9}}));
    let ended = client.call("run", json!({}));
    let reason = ended["stopped"].as_str().unwrap();
    assert!(reason.contains("exit code 30"), "{ended}");
    assert_eq!(client.call("output", json!({}))["output"], "1 5 14 30\n");
    let compared = client.call("compare", json!({"machine": "fixed", "with": "main"}));
    assert!(compared.to_string().contains("545"), "{compared}");
    let went = client.call("goto", json!({"position": 100}));
    assert_eq!(
        (&went["machine"], &went["position"]),
        (&json!("fixed"), &json!(100))
    );

    // One for RISC-V beside it. Its name is not one of the others, whatever kind
    // they are, and the one used last is meant.
    let loaded = client.load("both.bin", &PROGRAM);
    assert_eq!(
        (&loaded["machine"], &loaded["isa"]),
        (&json!("main.2"), &json!("RV32"))
    );
    let error = client.fail("fork", json!({"name": "fixed"}));
    assert!(error.contains("called fixed already"), "{error}");
    let forked = client.call("fork", json!({}));
    assert_eq!(forked["machine"], "main.3");
    let error = client.fail("compare", json!({"with": "main"}));
    assert!(error.contains("another instruction set"), "{error}");
    assert_eq!(client.call("step", json!({}))["position"], 1);
    let error = client.fail("change", json!({"interrupt": 4}));
    assert!(error.contains("there are 3, 7 and 11"), "{error}");
    let error = client.fail("run", json!({"machine": "other"}));
    assert!(error.contains("main.2, main.3, main, fixed"), "{error}");
    let other = client.call("fork", json!({"machine": "main"}));
    assert_eq!(other["machine"], "main.4");
    let error = client.fail("change", json!({"interrupt": 64}));
    assert!(error.contains("interrupts 0 to 63"), "{error}");

    let all = client.call("machines", json!({}));
    let names = |all: &Value| -> Vec<String> {
        let machines = all["machines"].as_array().unwrap().iter();
        machines
            .map(|m| m["machine"].as_str().unwrap().into())
            .collect()
    };
    assert_eq!(names(&all), ["main.2", "main.3", "main", "fixed", "main.4"]);
    for name in ["main.2", "main.4"] {
        client.call("remove", json!({"machine": name}));
    }
    let left = client.call("remove", json!({"machine": "main.3"}));
    assert_eq!(names(&left), ["main", "fixed"]);

    // With the last one for RISC-V gone, one of the others is meant.
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("both.lemu");
    assert_eq!(
        client.call("goto", json!({"position": 545}))["machine"],
        "fixed"
    );
    client.call("save", json!({"path": path}));
    let opened = client.call("load", json!({"path": path, "name": "opened"}));
    assert_eq!(
        (&opened["position"], &opened["isa"]),
        (&json!(545), &json!("AArch64"))
    );
    let value = client.call("evaluate", json!({"expressions": ["x0"]}));
    assert!(value.to_string().contains("0x9"), "{value}");
    let ended = client.call("run", json!({}));
    let reason = ended["stopped"].as_str().unwrap();
    assert!(reason.contains("exit code 30"), "{ended}");
    assert_eq!(client.call("output", json!({}))["output"], "1 5 14 30\n");
}

#[test]
fn a_character_that_a_debugger_prints_has_no_address() {
    const PROGRAM: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lemu/tests/aarch64-programs/semihosting.elf"
    );
    let mut client = Client::new();
    client.call("load", json!({"path": PROGRAM}));
    // Where `main` prints a single character.
    let stopped = client.call("run", json!({"stops": ["break *0x40200fec"]}));
    assert_eq!(stopped["next"], "hlt #0xf000", "{stopped}");
    client.call("step", json!({}));
    let trace = client.call("trace", json!({"steps": 1}));
    // An `a`, the first of the text.
    assert_eq!(
        trace["steps"][0]["memory"][1],
        json!({"printed": "0x61"}),
        "{trace}"
    );
}

#[test]
fn a_kernel_is_loaded_with_its_ram_disk_and_its_command_line() {
    const PROGRAMS: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lemu/tests/aarch64-programs"
    );
    let printed = std::fs::read_to_string(format!("{PROGRAMS}/image.txt")).unwrap();
    let disk = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("serve.initrd");
    std::fs::write(&disk, "a text from the RAM disk\nand its last line\n").unwrap();
    let mut client = Client::new();
    let mut options = json!({
        "path": format!("{PROGRAMS}/image.bin"),
        "initrd": disk,
        "append": "console=ttyAMA0 name=\"two words\"",
    });
    let loaded = client.call("load", options.clone());
    assert_eq!(
        (&loaded["isa"], &loaded["board"]),
        (&json!("AArch64"), &json!("virt"))
    );
    let ended = client.call("run", json!({}));
    let reason = ended["stopped"].as_str().unwrap();
    assert!(reason.contains("exit code 0"), "{ended}");
    assert_eq!(client.call("output", json!({}))["output"], printed);

    options["rv64"] = json!(true);
    let error = client.fail("load", options);
    assert!(error.contains("this is a kernel for AArch64"), "{error}");
}
