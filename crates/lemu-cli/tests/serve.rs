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
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let image = program.iter().flat_map(|word| word.to_le_bytes());
        std::fs::write(&path, image.collect::<Vec<_>>()).unwrap();
        self.call("load", json!({"path": path}))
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
            "it has: machine, stops",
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
