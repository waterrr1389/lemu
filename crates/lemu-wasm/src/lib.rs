//! LeMU as a WebAssembly module with plain exports.
//!
//! A page instantiates the module once for each program it works with; one
//! instance holds one [`Session`]. Numbers go in and out as they are. Bytes and
//! texts go in through [`rv_buffer`], and come out as a pointer to a buffer
//! that stays valid until the next call, whose length [`rv_length`] tells.
//! `web/engine.js` hides all of this.
//!
//! The kind of machine is chosen where a program or a saved execution is
//! opened, by its instruction set. Every export works with either kind; their
//! names begin with `rv` for both.

mod json;
mod kind;
mod session;

pub use kind::{Kind, Origin};
pub use session::{Place, Reopening, Session};

use lemu::{Computer, Edit, Inspect, InstructionSet, Location, Program, Saved, aarch64, riscv};
use std::cell::RefCell;

/// A session with the kind of machine that its program is for.
#[allow(
    clippy::large_enum_variant,
    reason = "a page has one, which stays where it is"
)]
enum Open {
    Riscv(Box<Session<riscv::Machine>>),
    Aarch64(Box<Session<aarch64::Machine>>),
}

/// A saved session that is being opened, likewise.
#[allow(
    clippy::large_enum_variant,
    reason = "a page has one, which stays where it is"
)]
enum Opening {
    Riscv(Box<Reopening<riscv::Machine>>),
    Aarch64(Box<Reopening<aarch64::Machine>>),
}

/// Does the same with a value of either kind.
macro_rules! either {
    ($kinds:ident, $value:expr, |$name:ident| $body:expr) => {
        match $value {
            $kinds::Riscv($name) => $body,
            $kinds::Aarch64($name) => $body,
        }
    };
}

#[derive(Default)]
struct Instance {
    session: Option<Open>,
    /// A saved session on its way to become `session`.
    opening: Option<Opening>,
    /// What the page passes in.
    given: Vec<u8>,
    /// What the last call returned.
    result: Vec<u8>,
}

thread_local! {
    static INSTANCE: RefCell<Instance> = RefCell::default();
}

fn with<T>(f: impl FnOnce(&mut Instance) -> T) -> T {
    INSTANCE.with_borrow_mut(f)
}

/// Does something with the session if a program is open. Otherwise gives the
/// default.
macro_rules! session {
    (|$session:ident| $body:expr) => {
        with(|instance| match &mut instance.session {
            Some(open) => either!(Open, open, |$session| $body),
            None => Default::default(),
        })
    };
}

/// Returns bytes to the page.
fn give(bytes: Vec<u8>) -> *const u8 {
    with(|instance| {
        instance.result = bytes;
        instance.result.as_ptr()
    })
}

/// Takes the bytes the page has written.
fn take() -> Vec<u8> {
    with(|instance| std::mem::take(&mut instance.given))
}

fn take_text() -> String {
    String::from_utf8_lossy(&take()).into_owned()
}

/// Makes room for `size` bytes that the page writes before its next call.
#[unsafe(no_mangle)]
pub extern "C" fn rv_buffer(size: usize) -> *mut u8 {
    with(|instance| {
        instance.given = vec![0; size];
        instance.given.as_mut_ptr()
    })
}

/// Length of the result of the last call that returned a pointer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_length() -> usize {
    with(|instance| instance.result.len())
}

/// Opens the program in the buffer. It begins with four lines: the name of the
/// board, perhaps empty; that of the program; and the sizes of a disk and of a RAM
/// disk, each or nothing if there is none. The disk follows, then the RAM disk, and
/// then the program. Returns an error, or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_open() -> *const u8 {
    let given = take();
    let mut parts = given.splitn(5, |&byte| byte == b'\n');
    let mut text = || String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
    let (board, name, disk, initrd) = (text(), text(), text(), text());
    let mut file = parts.next().unwrap_or_default();
    let mut part = |size: &str| {
        let size = size.parse().ok()?;
        let (part, rest) = file.split_at_checked(size).unwrap_or_default();
        file = rest;
        Some(part)
    };
    let (disk, initrd) = (part(&disk), part(&initrd));
    let open = || -> Result<Open, String> {
        let program = Program::load(&name, file)?;
        Ok(match program.instruction_set() {
            InstructionSet::Riscv(_) => Open::Riscv(Box::new(Session::start(
                program, file, &board, disk, initrd,
            )?)),
            InstructionSet::Aarch64 => Open::Aarch64(Box::new(Session::start(
                program, file, &board, disk, initrd,
            )?)),
        })
    };
    opened(open())
}

/// Starts the open program again with the command line in the buffer, see
/// [`Session::start_again`]. Returns an error, after which what was open stays, or
/// nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_start_again() -> *const u8 {
    let append = take_text();
    let again = with(|instance| {
        Some(match instance.session.as_ref()? {
            Open::Riscv(open) => open.start_again(&append).map(|s| Open::Riscv(Box::new(s))),
            Open::Aarch64(open) => open
                .start_again(&append)
                .map(|s| Open::Aarch64(Box::new(s))),
        })
    });
    opened(again.unwrap_or_else(|| Err("no program is open".into())))
}

/// Begins to open the saved execution in the buffer, for [`rv_work`]. Returns
/// an error, or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_open_saved() -> *const u8 {
    let open = || -> Result<Opening, String> {
        let saved = Saved::from_bytes(&take())?;
        let program = Program::load(&saved.source.name, &saved.source.file)?;
        Ok(match program.instruction_set() {
            InstructionSet::Riscv(_) => Opening::Riscv(Box::new(Session::reopen(saved)?)),
            InstructionSet::Aarch64 => Opening::Aarch64(Box::new(Session::reopen(saved)?)),
        })
    };
    match open() {
        Ok(opening) => {
            with(|instance| instance.opening = Some(opening));
            give(vec![])
        }
        Err(error) => give(error.into_bytes()),
    }
}

/// Goes on for about `steps` steps with what takes long: opening a saved
/// execution, or else the question that was asked last. True if there is more
/// to do. Otherwise the result is in the buffer: an error or nothing after
/// opening, and the answer to a question.
#[unsafe(no_mangle)]
pub extern "C" fn rv_work(steps: u64) -> bool {
    let Some(mut opening) = with(|instance| instance.opening.take()) else {
        let answer = with(|instance| match &mut instance.session {
            Some(open) => either!(Open, open, |session| session.search(steps)),
            None => Some(String::new()),
        });
        let goes_on = answer.is_none();
        give(answer.unwrap_or_default().into_bytes());
        return goes_on;
    };
    match either!(Opening, &mut opening, |opening| opening.run(steps)) {
        Ok(false) => {
            with(|instance| instance.opening = Some(opening));
            return true;
        }
        Ok(true) => opened(match opening {
            Opening::Riscv(opening) => opening.finish().map(|open| Open::Riscv(Box::new(open))),
            Opening::Aarch64(opening) => opening.finish().map(|open| Open::Aarch64(Box::new(open))),
        }),
        Err(error) => give(error.into_bytes()),
    };
    false
}

/// The result of the last call that left one, see [`rv_length`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_result() -> *const u8 {
    with(|instance| instance.result.as_ptr())
}

/// How many steps [`rv_work`] has to do at most.
#[unsafe(no_mangle)]
pub extern "C" fn rv_work_left() -> u64 {
    with(|instance| match (&instance.opening, &instance.session) {
        (Some(opening), _) => either!(Opening, opening, |opening| opening.left()),
        (None, Some(open)) => either!(Open, open, |session| session.search_left()),
        _ => 0,
    })
}

/// See [`Session::cancel_search`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_cancel_search() {
    session!(|s| s.cancel_search());
}

fn opened(result: Result<Open, String>) -> *const u8 {
    match result {
        Ok(session) => {
            with(|instance| instance.session = Some(session));
            give(vec![])
        }
        Err(error) => give(error.into_bytes()),
    }
}

/// See [`Session::save`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_save() -> *const u8 {
    give(session!(|s| s.save()))
}

/// See [`Session::state`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_state() -> *const u8 {
    give(session!(|s| s.state()).into_bytes())
}

/// See [`Session::advance`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_advance(limit: u64, time: u64) -> bool {
    session!(|s| s.advance(limit, time))
}

#[unsafe(no_mangle)]
pub extern "C" fn rv_go(position: u64) {
    session!(|s| s.go(position));
}

#[unsafe(no_mangle)]
pub extern "C" fn rv_toggle_breakpoint(pc: u64) {
    session!(|s| s.toggle_breakpoint(pc));
}

/// See [`Session::listing`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_listing(pc: u64, before: u64, count: usize) -> *const u8 {
    give(session!(|s| s.listing(pc, before, count)).into_bytes())
}

/// `size` bytes of memory, or nothing if they are not all RAM.
#[unsafe(no_mangle)]
pub extern "C" fn rv_memory(addr: u64, size: usize) -> *const u8 {
    give(session!(|s| s.memory(addr, size)).unwrap_or_default())
}

/// `size` bytes of the disk, or nothing if they are not all on it.
#[unsafe(no_mangle)]
pub extern "C" fn rv_disk(offset: u64, size: usize) -> *const u8 {
    give(session!(|s| s.disk(offset, size)).unwrap_or_default())
}

/// Takes names from the ELF file in the buffer, which begins with a line that
/// holds its name. See [`Session::add_names`]. Returns an error, or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_add_names(user: bool) -> *const u8 {
    let given = take();
    let (name, file) = match given.iter().position(|&byte| byte == b'\n') {
        Some(end) => (&given[..end], &given[end + 1..]),
        None => (&[][..], &given[..]),
    };
    let name = String::from_utf8_lossy(name);
    let result = session!(|s| s.add_names(&name, file, user).err());
    give(result.unwrap_or_default().into_bytes())
}

/// See [`Session::registers`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_registers() -> *const u8 {
    give(session!(|s| s.registers()).into_bytes())
}

/// See [`Session::typed`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_typed() -> *const u8 {
    give(session!(|s| s.typed()).into_bytes())
}

/// See [`Session::swap_future`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_swap_future() -> bool {
    session!(|s| s.swap_future())
}

/// What was printed, from the byte `from` on.
#[unsafe(no_mangle)]
pub extern "C" fn rv_output(from: u64) -> *const u8 {
    give(session!(|s| s.output(from).to_vec()))
}

/// The screen: width, height and number of pictures so far as 32-bit numbers,
/// then the pixels as red, green, blue and opacity. Nothing without a screen.
#[unsafe(no_mangle)]
pub extern "C" fn rv_screen() -> *const u8 {
    let screen = session!(|s| s.machine().screen());
    give(screen.map_or(vec![], |screen| {
        let numbers = [screen.width, screen.height, screen.frames as u32];
        let mut bytes: Vec<u8> = numbers.iter().flat_map(|n| n.to_le_bytes()).collect();
        for pixel in screen.pixels {
            let [_, red, green, blue] = pixel.to_be_bytes();
            bytes.extend([red, green, blue, 0xff]);
        }
        bytes
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn rv_send_answer(value: u64) -> bool {
    session!(|s| s.answer(value))
}

#[unsafe(no_mangle)]
pub extern "C" fn rv_send_serial(byte: u8) -> bool {
    session!(|s| s.serial(byte))
}

/// The key's name in the buffer is one of `riscv::nemu::KEYS`. False if there
/// is no such key, or no keyboard.
#[unsafe(no_mangle)]
pub extern "C" fn rv_send_key(down: bool) -> bool {
    let code = lemu::riscv::nemu::key_code(&take_text());
    session!(|s| code.is_some_and(|code| s.key(code, down)))
}

/// Changes a register. Returns an error, or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_set_register(index: u8, value: u64) -> *const u8 {
    let result = session!(|s| {
        let hart = s.machine().hart();
        s.edit(Edit::Register { hart, index, value }).err()
    });
    give(result.unwrap_or_default().into_bytes())
}

/// Changes a word of memory. Returns an error, or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_set_word(addr: u64, value: u32) -> *const u8 {
    let result = session!(|s| s.set_word(addr, value).err());
    give(result.unwrap_or_default().into_bytes())
}

/// See [`Session::ask_write`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_register_write(index: u8) {
    session!(|s| {
        let hart = s.machine().hart();
        s.ask_write(Place::Machine(Location::Register { hart, index }));
    });
}

/// See [`Session::ask_write`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_memory_write(addr: u64, size: u8) {
    session!(|s| s.ask_write(Place::Machine(Location::Memory { addr, size })));
}

/// See [`Session::ask_write`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_disk_write(offset: u64, size: u8) {
    session!(|s| s.ask_write(Place::Disk { offset, size }));
}

/// See [`Session::ask_execution`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_execution(addr: u64) {
    session!(|s| s.ask_execution(addr));
}

/// See [`Session::ask_calls`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_calls() {
    session!(|s| s.ask_calls());
}

/// See [`Session::ask_failure`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_failure() {
    session!(|s| s.ask_failure());
}

/// The address that the text in the buffer names, as a number in hexadecimal,
/// or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_find() -> *const u8 {
    let text = take_text();
    let addr = session!(|s| s.find(&text));
    give(
        addr.map_or(String::new(), |addr| format!("{addr:x}"))
            .into_bytes(),
    )
}

/// The symbol at an address, or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_label(addr: u64) -> *const u8 {
    give(session!(|s| s.label(addr)).unwrap_or_default().into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_learns_whether_a_key_arrived() {
        let press = |board: &str, key: &str| {
            let open = [board.as_bytes(), b"\nx\n\n\n", &[0x13, 0, 0, 0]].concat();
            with(|instance| instance.given = open);
            rv_open();
            assert_eq!(rv_length(), 0, "the program is open");
            with(|instance| instance.given = key.into());
            rv_send_key(true)
        };
        assert!(press("nemu", "A"));
        assert!(!press("nemu", "no key"));
        // This board has no keyboard.
        assert!(!press("npc", "A"));
    }

    const CALLS: &[u8] = include_bytes!("../../lemu/tests/aarch64-programs/calls.elf");

    /// What the last call left for the page, as text.
    fn result() -> String {
        with(|instance| String::from_utf8_lossy(&instance.result).into_owned())
    }

    fn open(board: &str, name: &str, file: &[u8]) -> String {
        let head = format!("{board}\n{name}\n\n\n");
        with(|instance| instance.given = [head.as_bytes(), file].concat());
        rv_open();
        result()
    }

    fn open_saved(saved: Vec<u8>) -> String {
        with(|instance| instance.given = saved);
        rv_open_saved();
        if rv_length() == 0 {
            assert!(rv_work_left() > 0);
            while rv_work(100) {}
        }
        result()
    }

    #[test]
    fn a_program_gets_the_machine_of_its_instruction_set() {
        assert_eq!(open("", "calls.elf", CALLS), "");
        rv_state();
        assert!(
            result().contains(r#""isa":"AArch64","board":"virt""#),
            "{}",
            result()
        );
        rv_registers();
        assert!(
            result().starts_with(r#"["x0","x1","#) && result().ends_with(r#""v31.lo","v31.hi"]"#)
        );
        assert!(!rv_advance(1 << 20, u64::MAX));
        rv_state();
        assert!(result().contains("exit code 31"), "{}", result());
        rv_output(0);
        assert_eq!(result(), "1 5 15 31\n");
        // The board has no keyboard, and those of RISC-V are not for this program.
        with(|instance| instance.given = "A".into());
        assert!(!rv_send_key(true));
        let refused = open("nemu", "calls.elf", CALLS);
        assert_eq!(refused, "there is no board for AArch64 called nemu");

        // A program for RISC-V in the same instance, and a flat image, which is one.
        let system = include_bytes!("../../../web/programs/system-nemu.elf");
        assert_eq!(open("", "system-nemu.elf", system), "");
        rv_state();
        assert!(
            result().contains(r#""isa":"RV32","board":"nemu""#),
            "{}",
            result()
        );
        assert!(result().contains(r#""zero":0,"sp":2,"#), "{}", result());
        assert_eq!(open("", "flat", &[0x13, 0, 0, 0]), "");
        rv_state();
        assert!(result().contains(r#""isa":"RV32","board":"basic""#));
    }

    #[test]
    fn a_saved_execution_gets_the_machine_of_its_instruction_set() {
        assert_eq!(open("", "calls.elf", CALLS), "");
        assert!(rv_advance(700, u64::MAX));
        rv_go(545);
        rv_state();
        let state = result();
        rv_save();
        let saved = with(|instance| instance.result.clone());
        // Something else is open meanwhile.
        assert_eq!(open("nemu", "flat", &[0x13, 0, 0, 0]), "");
        assert_eq!(open_saved(saved), "");
        rv_state();
        assert_eq!(result(), state);
        assert!(state.contains(r#""position":545,"#) && state.contains(r#""place":"add","#));

        let source = lemu::Source {
            name: "calls.elf".into(),
            file: CALLS.into(),
            board: "virt".into(),
            rv64: false,
            memory: None,
            disk: None,
            initrd: None,
            arguments: None,
            harts: 2,
            turns: lemu::Turns::default(),
        };
        let run = lemu::Execution::new(source.machine::<aarch64::Machine>().unwrap().1);
        let two = Saved::new(source, &run, 0).to_bytes();
        let refused = open_saved(two);
        assert!(refused.contains("several harts"), "{refused}");
        // What was open stays.
        rv_state();
        assert_eq!(result(), state);
    }

    /// Starts the open program again, as the page does.
    fn start_again(append: &str) -> String {
        with(|instance| instance.given = append.into());
        rv_start_again();
        result()
    }

    #[test]
    fn a_kernel_gets_a_disk_and_a_ram_disk_and_a_command_line() {
        let kernel = include_bytes!("../../lemu/tests/aarch64-programs/image.bin");
        let given = [b"\nimage.bin\n1024\n5\n", &[0; 1024][..], b"hello", kernel].concat();
        with(|instance| instance.given = given);
        rv_open();
        assert_eq!(result(), "");
        let run = || {
            assert!(!rv_advance(1 << 20, u64::MAX));
            rv_output(0);
            result()
        };
        let printed = run();
        assert!(printed.contains("bootargs = none\n") && printed.ends_with("\nhello"));
        rv_state();
        let state = result();
        assert!(state.contains(r#""disk":1024,"#), "{state}");

        let refused = start_again("a\0b");
        assert_eq!(refused, "a command line cannot have a NUL character");
        rv_state();
        assert_eq!(result(), state);

        assert_eq!(start_again("quiet"), "");
        rv_state();
        assert!(result().contains(r#""append":"quiet","position":0,"#));
        assert!(result().contains(r#""disk":1024,"#));
        assert_eq!(run(), printed.replace("= none", "= quiet"));
    }
}
