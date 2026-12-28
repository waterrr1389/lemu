//! The shared library as C and C++ programs see it.
#![cfg(unix)]

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn check(output: Output) -> String {
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    String::from_utf8(output.stdout).unwrap()
}

/// The shared library. Where cargo puts it differs between versions, so cargo
/// is asked, which has built it for the tests already.
fn library() -> PathBuf {
    use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args(["build", "--lib", "--locked", "--message-format=json"]);
    cargo.current_dir(env!("CARGO_MANIFEST_DIR"));
    let messages = check(cargo.output().unwrap());
    let name = format!("{DLL_PREFIX}lemu_difftest{DLL_SUFFIX}");
    let mut texts = messages.split('"');
    let found = texts.find(|text| Path::new(text).file_name() == Some(name.as_ref()));
    found.expect("cargo names what it builds").into()
}

#[test]
fn a_c_program_can_load_and_use_it() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"));
    let program = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness");
    let strict = ["-std=gnu11", "-Wall", "-Wextra", "-Werror"];
    let mut cc = Command::new("cc");
    cc.args(strict).arg("-I").arg(source.join("include"));
    cc.arg(source.join("tests/harness.c"))
        .arg("-o")
        .arg(&program);
    check(cc.arg("-ldl").output().unwrap());
    let output = check(
        Command::new(program)
            .arg(library())
            .env("LEMU_DIFFTEST", "keep-mstatus")
            .output()
            .unwrap(),
    );
    assert!(output.ends_with("ok\n"), "{output}");
}

#[test]
fn the_header_is_valid_cpp() {
    // As the harness of a simulator has it: not every function is used there.
    let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("include");
    let user = Path::new(env!("CARGO_TARGET_TMPDIR")).join("user.cpp");
    std::fs::write(&user, "#include \"lemu.h\"\n").unwrap();
    let mut cpp = Command::new("c++");
    cpp.args(["-std=c++17", "-Wall", "-Wextra", "-Werror", "-fsyntax-only"]);
    check(cpp.arg("-I").arg(include).arg(user).output().unwrap());
}
