//! LeMU as a WebAssembly module with plain exports.
//!
//! A page instantiates the module once for each program it works with; one
//! instance holds one [`Session`]. Numbers go in and out as they are. Bytes and
//! texts go in through [`rv_buffer`], and come out as a pointer to a buffer
//! that stays valid until the next call, whose length [`rv_length`] tells.
//! `web/engine.js` hides all of this.

mod json;
mod session;

pub use session::{Place, Reopening, Session};

use lemu::{Computer, Edit, Inspect, Location, riscv::Input};
use std::cell::RefCell;

#[derive(Default)]
struct Instance {
    session: Option<Session>,
    /// A saved session on its way to become `session`.
    opening: Option<Reopening>,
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

/// Runs `f` if a program is open. Otherwise gives the default.
fn session<T: Default>(f: impl FnOnce(&mut Session) -> T) -> T {
    with(|instance| instance.session.as_mut().map(f).unwrap_or_default())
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

/// Opens the program in the buffer. It begins with three lines: the name of the
/// board, perhaps empty; that of the program; and the size of a disk, or nothing
/// if there is none. The disk follows, and then the program. Returns an error,
/// or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_open() -> *const u8 {
    let given = take();
    let mut parts = given.splitn(4, |&byte| byte == b'\n');
    let mut text = || String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
    let (board, name, size) = (text(), text(), text());
    let files = parts.next().unwrap_or_default();
    let (disk, file) = match size.parse() {
        Ok(size) => {
            let (disk, file) = files.split_at_checked(size).unwrap_or_default();
            (Some(disk), file)
        }
        Err(_) => (None, files),
    };
    opened(Session::open(&name, file, &board, disk))
}

/// Begins to open the saved execution in the buffer, for [`rv_work`]. Returns
/// an error, or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_open_saved() -> *const u8 {
    match Session::open_saved(&take()) {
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
            Some(session) => session.search(steps),
            None => Some(String::new()),
        });
        let goes_on = answer.is_none();
        give(answer.unwrap_or_default().into_bytes());
        return goes_on;
    };
    match opening.run(steps) {
        Ok(false) => {
            with(|instance| instance.opening = Some(opening));
            return true;
        }
        Ok(true) => opened(opening.finish()),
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
        (Some(opening), _) => opening.left(),
        (None, Some(session)) => session.search_left(),
        _ => 0,
    })
}

/// See [`Session::cancel_search`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_cancel_search() {
    session(|s| s.cancel_search());
}

fn opened(result: Result<Session, String>) -> *const u8 {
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
    give(session(|s| s.save()))
}

/// See [`Session::state`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_state() -> *const u8 {
    give(session(|s| s.state()).into_bytes())
}

/// See [`Session::advance`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_advance(limit: u64, time: u64) -> bool {
    session(|s| s.advance(limit, time))
}

#[unsafe(no_mangle)]
pub extern "C" fn rv_go(position: u64) {
    session(|s| s.go(position));
}

#[unsafe(no_mangle)]
pub extern "C" fn rv_toggle_breakpoint(pc: u64) {
    session(|s| s.toggle_breakpoint(pc));
}

/// See [`Session::listing`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_listing(pc: u64, before: u64, count: usize) -> *const u8 {
    give(session(|s| s.listing(pc, before, count)).into_bytes())
}

/// `size` bytes of memory, or nothing if they are not all RAM.
#[unsafe(no_mangle)]
pub extern "C" fn rv_memory(addr: u64, size: usize) -> *const u8 {
    give(session(|s| s.memory(addr, size)).unwrap_or_default())
}

/// `size` bytes of the disk, or nothing if they are not all on it.
#[unsafe(no_mangle)]
pub extern "C" fn rv_disk(offset: u64, size: usize) -> *const u8 {
    give(session(|s| s.disk(offset, size)).unwrap_or_default())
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
    let result = session(|s| s.add_names(&name, file, user).err());
    give(result.unwrap_or_default().into_bytes())
}

/// See [`Session::registers`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_registers() -> *const u8 {
    give(session(|s| s.registers()).into_bytes())
}

/// See [`Session::typed`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_typed() -> *const u8 {
    give(session(|s| s.typed()).into_bytes())
}

/// See [`Session::swap_future`].
#[unsafe(no_mangle)]
pub extern "C" fn rv_swap_future() -> bool {
    session(|s| s.swap_future())
}

/// What was printed, from the byte `from` on.
#[unsafe(no_mangle)]
pub extern "C" fn rv_output(from: u64) -> *const u8 {
    give(session(|s| s.output(from).to_vec()))
}

/// The screen: width, height and number of pictures so far as 32-bit numbers,
/// then the pixels as red, green, blue and opacity. Nothing without a screen.
#[unsafe(no_mangle)]
pub extern "C" fn rv_screen() -> *const u8 {
    let screen = session(|s| s.machine().screen());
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
    session(|s| s.send(Input::Answer(value)))
}

#[unsafe(no_mangle)]
pub extern "C" fn rv_send_serial(byte: u8) -> bool {
    session(|s| s.send(Input::Serial(byte)))
}

/// The key's name in the buffer is one of `riscv::nemu::KEYS`. False if there
/// is no such key, or no keyboard.
#[unsafe(no_mangle)]
pub extern "C" fn rv_send_key(down: bool) -> bool {
    let code = lemu::riscv::nemu::key_code(&take_text());
    session(|s| code.is_some_and(|code| s.send(Input::Key { code, down })))
}

/// Changes a register. Returns an error, or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_set_register(index: u8, value: u64) -> *const u8 {
    let result = session(|s| {
        let hart = s.machine().hart();
        s.edit(Edit::Register { hart, index, value }).err()
    });
    give(result.unwrap_or_default().into_bytes())
}

/// Changes a word of memory. Returns an error, or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_set_word(addr: u64, value: u32) -> *const u8 {
    let result = session(|s| s.set_word(addr, value).err());
    give(result.unwrap_or_default().into_bytes())
}

/// See [`Session::ask_write`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_register_write(index: u8) {
    session(|s| {
        let hart = s.machine().hart();
        s.ask_write(Place::Machine(Location::Register { hart, index }));
    });
}

/// See [`Session::ask_write`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_memory_write(addr: u64, size: u8) {
    session(|s| s.ask_write(Place::Machine(Location::Memory { addr, size })));
}

/// See [`Session::ask_write`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_disk_write(offset: u64, size: u8) {
    session(|s| s.ask_write(Place::Disk { offset, size }));
}

/// See [`Session::ask_execution`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_execution(addr: u64) {
    session(|s| s.ask_execution(addr));
}

/// See [`Session::ask_calls`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_calls() {
    session(|s| s.ask_calls());
}

/// See [`Session::ask_failure`]. [`rv_work`] finds the answer.
#[unsafe(no_mangle)]
pub extern "C" fn rv_ask_failure() {
    session(|s| s.ask_failure());
}

/// The address that the text in the buffer names, as a number in hexadecimal,
/// or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_find() -> *const u8 {
    let text = take_text();
    let addr = session(|s| s.find(&text));
    give(
        addr.map_or(String::new(), |addr| format!("{addr:x}"))
            .into_bytes(),
    )
}

/// The symbol at an address, or nothing.
#[unsafe(no_mangle)]
pub extern "C" fn rv_label(addr: u64) -> *const u8 {
    give(session(|s| s.label(addr)).unwrap_or_default().into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_learns_whether_a_key_arrived() {
        let press = |board: &str, key: &str| {
            let open = [board.as_bytes(), b"\nx\n\n", &[0x13, 0, 0, 0]].concat();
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
}
