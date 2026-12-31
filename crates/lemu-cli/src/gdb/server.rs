//! What GDB can ask for, and what it means for a machine with a past.

use super::{
    calls::Detour,
    conditions::Conditions,
    memory, monitor,
    packet::{LARGEST, escape, hex, unescape, unhex},
    registers::Remote,
};
use crate::{
    debug::{
        Debugger, describe,
        stops::{Condition, Detail, Hit, Kind, Point},
        timeline::{Live, Reason, Who},
    },
    load::Loaded,
    run::{BURST, Console, Due, Run},
};
use lemu::{Accesses, Edit, Idle, OnHart, Stop, Watch};
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

/// What becomes of the connection after an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    Listen,
    Close,
    /// The same, but GDB believes that the machine is gone.
    Killed,
    /// The whole process has to end.
    End,
}

/// Numbers that GDB gives to signals on every system.
pub(super) mod signal {
    pub const NONE: u8 = 0;
    pub const INTERRUPT: u8 = 2;
    pub const ILLEGAL: u8 = 4;
    pub const TRAP: u8 = 5;
    pub const BUS: u8 = 10;
    pub const SEGMENT: u8 = 11;
}

/// A breakpoint or watchpoint, as GDB names it.
struct Mark<C: Remote> {
    /// The digit after `Z`.
    kind: u8,
    addr: u64,
    size: u64,
    /// For a watchpoint, where that is in memory.
    places: Vec<(u64, u64)>,
    /// For a breakpoint, what has to hold there. GDB only says it if it could
    /// translate all of it.
    condition: Option<Arc<dyn Condition<C>>>,
    trust: Trust,
    /// Whether GDB has shown a stop to its user since it said this.
    old: bool,
}

/// Whether the condition of a breakpoint is all that GDB wants to stop for there.
///
/// To step over a call, GDB sets a breakpoint of its own where that returns to, and
/// without a packet if it has one there already (`swap_insertion` in its
/// breakpoint.c). Only GDB knows then that every hit counts. It says a condition again
/// when it puts the breakpoint back after a step over it. What it says while its user or
/// a script may still ask for something else is not enough: with `breakpoint
/// always-inserted`, `finish` may follow, and that is not said.
///
/// One gap is left. That setting shows only when GDB leaves a breakpoint in place from
/// a stop to the next movement, other than the one that it steps over then. Up to
/// there, the packets are those of the default setting. A stop is lost if the user then
/// sets a breakpoint with a condition that does not hold where GDB needs one of its own,
/// such as where a call returns to, and an inner call or another hart gets there before
/// the one that GDB waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trust {
    /// As it was said, and GDB has had no reason since to set one of its own.
    Said,
    /// The machine ran and stopped only because of a doubt. If GDB lets it run again
    /// right away, that may be for a breakpoint of its own. If it steps first, that is
    /// over the breakpoint.
    Kept,
    /// There may be one of GDB's, so every hit counts.
    Doubted,
}

/// What a movement is, as far as [`Trust`] goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Movement {
    /// Of one instruction.
    Step,
    /// Of as many as lie in a range.
    Steps,
    Run,
}

impl<C: Remote> Mark<C> {
    fn is(&self, (kind, addr, size): (u8, u64, u64)) -> bool {
        (self.kind, self.addr, self.size) == (kind, addr, size)
    }

    /// What a machine has in the watched places.
    fn bytes(&self, machine: OnHart<C>) -> Vec<u8> {
        let places = self.places.iter();
        let bytes = places.flat_map(|&(addr, size)| {
            let mut bytes = vec![0; size as usize];
            machine.read(addr, &mut bytes);
            bytes
        });
        bytes.collect()
    }

    fn kinds(&self, hidden: bool) -> Vec<Kind<C>> {
        let accesses = match self.kind {
            0 | 1 => {
                return vec![Kind::Code {
                    addr: self.addr,
                    condition: match self.trust {
                        Trust::Said if !hidden => self.condition.clone(),
                        _ => None,
                    },
                    owner: None,
                }];
            }
            2 => Accesses::Writes,
            3 => Accesses::Reads,
            _ => Accesses::All,
        };
        let watch = |&(addr, size)| {
            Kind::Access(Watch {
                addr,
                size,
                accesses,
            })
        };
        self.places.iter().map(watch).collect()
    }
}

type Failure = String;
type Send<'a> = &'a mut dyn FnMut(&[u8]);

pub struct Server<C: Remote> {
    debugger: Debugger<C>,
    /// The hart that the registers and addresses in packets are about.
    hart: u8,
    /// The only one that goes on, if GDB has named one with `Hc`. Its manual has that
    /// for "step and continue operations", and `bs` and `bc` are two of them. GDB
    /// sends it only when it changes (`remote_target::set_thread` in its remote.c),
    /// so it holds until the next. `vCont` has a way of its own to say it.
    locked: Option<u8>,
    /// The hart that the user of GDB has chosen, as far as the packets tell. Without
    /// `scheduler-locking` GDB says `Hc0`, any thread, so nothing names the one that
    /// `bs` is for, and GDB may have read the registers of others since, as for
    /// `info threads`.
    chosen: u8,
    /// If the last packet asked whether a thread exists: the hart that was chosen
    /// before. GDB does that for one that is chosen, and for one that it goes on
    /// stepping after another one (`keep_going_stepped_thread` in its infrun.c), but
    /// also for `thread apply`, which then asks what the thread is called.
    before: Option<u8>,
    /// Harts whose names GDB has asked for, a bit for each. It does so to list them,
    /// so if it looks at one of them next, that is no choice.
    listed: u8,
    /// What GDB still sees after a command of `monitor` has led elsewhere. It
    /// keeps what it has read until the machine moves, so its next movement ends
    /// at the machine that the debugger looks at.
    left: Option<Box<C>>,
    /// Addresses of watchpoints whose value GDB knows from there.
    outdated: Vec<u64>,
    /// Whether GDB is looking at such a value. It makes a step for that.
    looking: bool,
    /// Whether the machine has not moved since a stop that GDB's user or a script may
    /// have seen, so that what GDB sets now may not be all.
    shown: bool,
    /// Whether GDB may have set one of its own where the user has one, until its user
    /// sees the next stop. To say a condition again proves nothing then: GDB says what it
    /// said before (`swap_insertion` exchanges that, too).
    hidden: bool,
    /// Whether the machine has run since then without that. What does so is no command
    /// for steps, so a step after it is only one over a breakpoint.
    ran: bool,
    /// Whether GDB has left a breakpoint in place from a stop to the next movement, as
    /// with `breakpoint always-inserted`. Without breakpoints nothing tells whether that still holds, so
    /// this stays until GDB leaves.
    always: bool,
    console: Console,
    interrupted: Arc<AtomicBool>,
    marks: Vec<Mark<C>>,
    /// Watchpoints that were taken away since the machine was continued. GDB
    /// does that at every stop, and puts them back in whatever address space is
    /// the present one then.
    removed: Vec<Mark<C>>,
    /// Futures that may be for calls, the outer ones first.
    detours: Vec<Detour>,
    /// Features that the connected GDB has.
    features: Vec<String>,
}

impl<C: Remote> Live<C> for &mut Console {
    fn exchange(&mut self, run: &mut Run<C>) {
        // GDB goes on without a reader of the console.
        let _ = self.print(run);
    }
    fn go_on(&mut self, run: &mut Run<C>, waiting: bool) -> bool {
        self.listen_or_rest(run, waiting)
    }
    fn part(&self) -> (u64, Option<Due>) {
        (BURST, self.due())
    }
}

fn number(digits: &[u8]) -> Result<u64, Failure> {
    let text = std::str::from_utf8(digits).ok();
    let text = text.filter(|text| !text.starts_with('+'));
    text.and_then(|text| u64::from_str_radix(text, 16).ok())
        .ok_or_else(|| "a number is not one".into())
}

/// Splits at the first `separator`.
fn split(data: &[u8], separator: u8) -> Result<(&[u8], &[u8]), Failure> {
    let at = data.iter().position(|byte| *byte == separator);
    let at = at.ok_or("the packet ends too early")?;
    Ok((&data[..at], &data[at + 1..]))
}

/// `ADDRESS,LENGTH`
fn range(data: &[u8]) -> Result<(u64, u64), Failure> {
    let (addr, length) = split(data, b',')?;
    Ok((number(addr)?, number(length)?))
}

/// The movement that ends when an instruction has led out of `range`.
fn movement(range: Option<&Range<u64>>) -> Movement {
    match range {
        None => Movement::Run,
        Some(range) if range.is_empty() => Movement::Step,
        Some(_) => Movement::Steps,
    }
}

/// Whether the instruction at `next` is the one behind that at `addr`.
fn follows<C: Remote>(machine: OnHart<C>, addr: u64, next: u64) -> bool {
    let size = match memory::read(machine, addr, 2)[..] {
        [low, high] => machine.instruction_len(u16::from_le_bytes([low, high])),
        _ => return false,
    };
    addr.wrapping_add(size.into()) == next
}

/// The text of an error, without what has a meaning in packets.
fn error(text: &str) -> Vec<u8> {
    let plain = |c: char| (c.is_ascii_graphic() || c == ' ') && !"#$}*".contains(c);
    let text: String = text.chars().filter(|c| plain(*c)).collect();
    format!("E.{text}").into()
}

/// Text for the user of GDB.
fn console_output(text: &str) -> Vec<u8> {
    format!("O{}", hex(format!("lemu: {text}\n").as_bytes())).into()
}

impl<C: Remote> Server<C> {
    pub fn new(
        loaded: Loaded<C>,
        console: Console,
        interrupted: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let debugger = Debugger::with(loaded, Arc::clone(&interrupted))?;
        let hart = debugger.subject().timeline.hart();
        Ok(Self {
            hart,
            locked: None,
            chosen: hart,
            before: None,
            listed: 0,
            debugger,
            left: None,
            outdated: vec![],
            looking: false,
            shown: false,
            hidden: false,
            ran: false,
            always: false,
            console,
            interrupted,
            marks: vec![],
            removed: vec![],
            detours: vec![],
            features: vec![],
        })
    }

    /// The machine that GDB sees.
    fn machine(&self) -> OnHart<'_, C> {
        let here = || self.debugger.subject().timeline.machine();
        OnHart::new(self.left.as_deref().unwrap_or_else(here), self.hart)
    }

    /// The hart with the number of a thread, which is one higher: 0 has a meaning
    /// of its own. `None` for that and for -1, any thread and all of them.
    fn thread(&self, number: &[u8]) -> Result<Option<u8>, Failure> {
        if number == b"-1" || self::number(number)? == 0 {
            return Ok(None);
        }
        let hart = u8::try_from(self::number(number)? - 1).ok();
        let hart = hart.filter(|hart| *hart < self.machine().harts());
        hart.map(Some).ok_or_else(|| "there is no such hart".into())
    }

    /// Forgets what a GDB has set up that is gone.
    pub fn forget_client(&mut self) {
        self.marks.clear();
        self.removed.clear();
        // A future that nobody has been told of yet is news for the next one.
        self.detours.retain(|detour| !detour.has_run());
        self.locked = None;
        self.settle();
        self.features.clear();
        self.left = None;
        self.outdated.clear();
        self.looking = false;
        self.shown = false;
        self.hidden = false;
        self.ran = false;
        self.always = false;
    }

    /// Answers one packet through `send`.
    pub fn answer(&mut self, packet: &[u8], send: Send) -> After {
        match packet {
            b"k" => return After::Killed,
            b"D" => {
                send(b"OK");
                return After::Close;
            }
            _ if packet.starts_with(b"vKill;") => {
                send(b"OK");
                return After::Killed;
            }
            _ if monitor::is_quit::<C>(packet) => {
                // Without a reply GDB is still reading when the connection ends,
                // and gives it up. Otherwise it would wait for ever at the next
                // movement.
                send(&console_output(monitor::END));
                return After::End;
            }
            _ => {}
        }
        match self.reply(packet, send) {
            Ok(reply) => send(&reply),
            Err(text) => {
                // Older ones take the text for the bytes that they asked for.
                let asked = packet.starts_with(b"m") || packet.starts_with(b"qRcmd,");
                let bare = asked && !self.has("error-message+");
                send(&if bare { b"E01".into() } else { error(&text) });
            }
        }
        After::Listen
    }

    fn has(&self, feature: &str) -> bool {
        self.features.iter().any(|known| known == feature)
    }

    /// The answer to a packet. An empty one says that there is no such request.
    fn reply(&mut self, packet: &[u8], send: Send) -> Result<Vec<u8>, Failure> {
        let (&first, rest) = packet.split_first().unwrap_or((&0, b""));
        let before = self.before.take();
        let reply = match first {
            b'?' => self.stopped(signal::TRAP, ""),
            b'H' => {
                match rest.split_first() {
                    Some((b'g', thread)) => {
                        if let Some(hart) = self.thread(thread)? {
                            self.hart = hart;
                            if self.listed >> hart & 1 == 0 {
                                self.chosen = hart;
                            }
                            self.listed &= !(1 << hart);
                        }
                    }
                    Some((b'c', thread)) => self.locked = self.thread(thread)?,
                    _ => return Err("there is no such operation".into()),
                }
                b"OK".into()
            }
            b'T' => {
                if let Some(hart) = self.thread(rest)? {
                    self.before = Some(std::mem::replace(&mut self.chosen, hart));
                    self.listed &= !(1 << hart);
                }
                b"OK".into()
            }
            b'g' => hex(&C::read_general(self.machine())).into(),
            b'G' => {
                let bytes = unhex(rest).ok_or("the registers are no digits")?;
                self.change(C::write_general(self.machine(), &bytes)?)?;
                self.end_call()?
            }
            b'p' => {
                let register = u32::try_from(number(rest)?).ok();
                let value =
                    register.and_then(|register| C::read_register(self.machine(), register));
                hex(&value.ok_or("there is no such register")?).into()
            }
            b'P' => {
                let (register, value) = split(rest, b'=')?;
                let register = u32::try_from(number(register)?).unwrap_or(u32::MAX);
                let bytes = unhex(value).ok_or("the value is no digits")?;
                self.change(C::write_register(self.machine(), register, &bytes)?)?;
                self.end_call()?
            }
            b'm' => {
                let (addr, size) = range(rest)?;
                let bytes = memory::read(self.machine(), addr, size.min(LARGEST as u64 / 2));
                if bytes.is_empty() && size > 0 {
                    return Err(format!("there is no memory at {addr:x}"));
                }
                hex(&bytes).into()
            }
            b'M' | b'X' => {
                let (place, data) = split(rest, b':')?;
                let (addr, size) = range(place)?;
                let bytes = if first == b'M' {
                    unhex(data)
                } else {
                    unescape(data)
                };
                let bytes = bytes.filter(|bytes| bytes.len() as u64 == size);
                let bytes = bytes.ok_or("the data has another length than it says")?;
                self.change(memory::write(self.machine(), addr, &bytes)?)?;
                if let Some(detour) = self.detours.last_mut() {
                    detour.wrote(addr, size);
                }
                b"OK".into()
            }
            b'Z' | b'z' => self.mark(first == b'Z', rest)?,
            b'c' | b'C' | b's' | b'S' => {
                // What follows a signal is an address, too. GDB sets the program
                // counter itself.
                let address = match first {
                    b'c' | b's' => !rest.is_empty(),
                    _ => rest.contains(&b';'),
                };
                if address {
                    return Err("set the program counter first".into());
                }
                let range = matches!(first, b's' | b'S').then_some(0..0);
                let who = self.who();
                self.moving(movement(range.as_ref()), |server| {
                    server.go_on(who, range, send)
                })
            }
            b'b' => match rest {
                b"s" => self.moving(Movement::Step, |server| server.go_back(true, send))?,
                b"c" => self.moving(Movement::Run, |server| server.go_back(false, send))?,
                _ => vec![],
            },
            b'v' => self.long(packet, send)?,
            b'q' => match packet.strip_prefix(b"qRcmd,") {
                Some(digits) => self.monitor(digits, send)?,
                None => self.query(packet, before)?,
            },
            _ => vec![],
        };
        Ok(reply)
    }

    fn long(&mut self, packet: &[u8], send: Send) -> Result<Vec<u8>, Failure> {
        if packet == b"vCont?" {
            return Ok(b"vCont;c;C;s;S;r".into());
        }
        let Some(actions) = packet.strip_prefix(b"vCont;") else {
            return Ok(vec![]);
        };
        let harts = self.machine().harts();
        // The first action that is for a hart counts. Within, the range of a step.
        let mut each: Vec<Option<Option<Range<u64>>>> = vec![None; harts.into()];
        for action in actions.split(|byte| *byte == b';') {
            let thread = action.iter().position(|byte| *byte == b':');
            let (action, thread) = action.split_at(thread.unwrap_or(action.len()));
            let hart = match thread {
                [] => None,
                [_, thread @ ..] => self.thread(thread)?,
            };
            // The program knows nothing of signals.
            let range = match action.split_first() {
                Some((b'c' | b'C', _)) => None,
                Some((b's' | b'S', _)) => Some(0..0),
                Some((b'r', range)) => {
                    let (start, end) = split(range, b',')?;
                    Some(number(start)?..number(end)?)
                }
                _ => return Err("there is no such action".into()),
            };
            for (place, known) in (0..).zip(&mut each) {
                if known.is_none() && hart.is_none_or(|hart| hart == place) {
                    *known = Some(range.clone());
                }
            }
        }
        let resumed: Vec<u8> = (0..)
            .zip(&each)
            .filter(|h| h.1.is_some())
            .map(|h| h.0)
            .collect();
        let who = match *resumed {
            _ if resumed.len() == each.len() => Who::All,
            [hart] => {
                self.hart = hart;
                Who::Alone
            }
            _ => return Err("either one hart goes on or all do".into()),
        };
        // Of several that are to step, the one that GDB looks at ends it.
        let steps = |hart: u8| matches!(each[usize::from(hart)], Some(Some(_)));
        if !steps(self.hart)
            && let Some(hart) = resumed.iter().copied().find(|hart| steps(*hart))
        {
            self.hart = hart;
        }
        let range = each[usize::from(self.hart)].take().flatten();
        Ok(self.moving(movement(range.as_ref()), |server| {
            server.go_on(who, range, send)
        }))
    }

    fn query(&mut self, packet: &[u8], before: Option<u8>) -> Result<Vec<u8>, Failure> {
        const DESCRIPTION: &[u8] = b"qXfer:features:read:target.xml:";
        if let Some(part) = packet.strip_prefix(DESCRIPTION) {
            let (offset, length) = range(part)?;
            let text = C::description(self.machine()).into_bytes();
            let start = text.len().min(offset as usize);
            // Escaping makes it longer.
            let length = length.min(LARGEST as u64) as usize / 2;
            let end = text.len().min(start + length.max(1));
            let more = if end < text.len() { b'm' } else { b'l' };
            return Ok([&[more], &escape(&text[start..end])[..]].concat());
        }
        if packet.starts_with(b"qSupported") {
            let features = packet.splitn(2, |byte| *byte == b':').nth(1);
            let features = String::from_utf8_lossy(features.unwrap_or_default());
            self.features = features.split(';').map(Into::into).collect();
            let ours = "QStartNoAckMode+;qXfer:features:read+;swbreak+;hwbreak+;\
                        vContSupported+;error-message+;\
                        ReverseStep+;ReverseContinue+;ConditionalBreakpoints+";
            return Ok(format!("PacketSize={LARGEST:x};{ours}").into());
        }
        let harts = self.machine().harts();
        if let Some(thread) = packet.strip_prefix(b"qThreadExtraInfo,")
            && harts > 1
        {
            let hart = self.thread(thread)?.ok_or("this is no hart")?;
            self.chosen = before.unwrap_or(self.chosen);
            self.listed |= 1 << hart;
            let state = match self.machine().idle_of(hart) {
                Some(Idle::Interrupt) => ", asleep",
                Some(Idle::Event) => ", waits for an event",
                Some(Idle::Off) => ", off",
                None => "",
            };
            return Ok(hex(format!("hart {hart}{state}").as_bytes()).into());
        }
        Ok(match packet {
            b"qC" => format!("QC{:x}", self.hart + 1).into(),
            b"qfThreadInfo" => {
                // GDB asks this at every stop that its user sees (`normal_stop` in its
                // infrun.c). What the user does next may need a breakpoint of its own.
                self.show();
                self.hidden = false;
                self.ran = false;
                self.marks.iter_mut().for_each(|mark| mark.old = true);
                let threads: Vec<_> = (1..=harts).map(|thread| format!("{thread:x}")).collect();
                format!("m{}", threads.join(",")).into()
            }
            b"qsThreadInfo" => b"l".into(),
            // The machine was there before GDB, which leaves it alone at its end.
            b"qAttached" => b"1".into(),
            _ => vec![],
        })
    }

    /// `KIND,ADDRESS,SIZE`, and for breakpoints `;` and their conditions.
    fn mark(&mut self, insert: bool, text: &[u8]) -> Result<Vec<u8>, Failure> {
        let (kind, place) = split(text, b',')?;
        let &[kind @ b'0'..=b'4'] = kind else {
            return Ok(vec![]);
        };
        let kind = kind - b'0';
        let conditions = place.iter().position(|byte| *byte == b';' && kind < 2);
        let (place, conditions) = place.split_at(conditions.unwrap_or(place.len()));
        let condition = conditions.strip_prefix(b";").and_then(Conditions::new::<C>);
        let condition = condition.map(|all| Arc::new(all) as Arc<dyn Condition<C>>);
        let (addr, size) = range(place)?;
        let name = (kind, addr, size);
        let trust = if self.shown {
            Trust::Doubted
        } else {
            Trust::Said
        };
        let at = self.marks.iter().position(|mark| mark.is(name));
        match (insert, at) {
            (true, None) => {
                let removed = self.removed.iter().position(|mark| mark.is(name));
                let mark = match removed {
                    Some(at) => self.removed.swap_remove(at),
                    None => self.new_mark(name)?,
                };
                self.marks.push(Mark {
                    condition,
                    trust,
                    old: false,
                    ..mark
                });
            }
            // If a condition has changed, GDB says it without taking the breakpoint
            // away.
            (true, Some(at)) => {
                self.marks[at].condition = condition;
                self.marks[at].trust = trust;
                self.marks[at].old = false;
            }
            (false, Some(at)) => {
                let mark = self.marks.swap_remove(at);
                if kind >= 2 {
                    self.removed.push(mark);
                }
            }
            (false, None) => {}
        }
        Ok(b"OK".into())
    }

    fn new_mark(&self, (kind, addr, size): (u8, u64, u64)) -> Result<Mark<C>, Failure> {
        let places = if kind < 2 {
            vec![]
        } else {
            memory::whole(self.machine(), addr, size)
                .ok_or_else(|| format!("{size} bytes at {addr:x} are not all in memory now"))?
        };
        Ok(Mark {
            kind,
            addr,
            size,
            places,
            condition: None,
            trust: Trust::Said,
            old: false,
        })
    }

    /// `monitor TEXT` in GDB, with the text in digits.
    fn monitor(&mut self, digits: &[u8], send: Send) -> Result<Vec<u8>, Failure> {
        let text = unhex(digits).and_then(|bytes| String::from_utf8(bytes).ok());
        let text = text.ok_or("the command is no text")?;
        self.tell_of_future(send);
        if self.left.is_none() {
            self.debugger.subject_mut().timeline.look_at(self.hart);
        }
        let before = monitor::may_change::<C>(&text).then(|| self.machine().computer().clone());
        let answer = monitor::execute(&mut self.debugger, &text);
        // It may have been interrupted, which ends with it.
        self.interrupted.store(false, Relaxed);
        let mut abandoned = false;
        if let Some(before) = before {
            // A call that GDB is in the middle of becomes a future like others,
            // but not by a command that has failed.
            if answer.is_ok() {
                abandoned = !self.detours.is_empty();
                self.detours.clear();
            }
            let named = answer.is_ok() && monitor::names_a_place::<C>(&text);
            if self.left.is_none() && (named || monitor::differs(&before, &self.machine())) {
                self.left = Some(before.into());
            }
        }
        let mut answer = answer.inspect_err(|text| {
            // An error in a packet cannot have every character, or no text at all.
            if !self.has("error-message+") || error(text) != format!("E.{text}").as_bytes() {
                send(&console_output(text));
            }
        })?;
        if abandoned {
            answer = format!("{}\n{}", answer.trim_end(), monitor::ABANDONED);
        }
        if self.left.is_some() {
            answer = format!("{}\n{}", answer.trim_end(), monitor::ARRIVAL);
        }
        let (parts, last) = monitor::packets(&answer);
        for part in parts {
            send(&part);
        }
        Ok(last)
    }

    /// Changes the machine. In the past that begins another future, as in every
    /// debugger of LeMU, and the old one is kept.
    fn change(&mut self, edits: Vec<Edit>) -> Result<(), Failure> {
        if edits.is_empty() {
            return Ok(());
        }
        if self.left.is_some() {
            return Err(monitor::ARRIVAL.into());
        }
        let mut detour = Detour::new(self.machine());
        let (session, current) = (&mut self.debugger.session, self.debugger.current);
        let kept = session.change(current, |timeline| timeline.change_all(edits, vec![]))?;
        if let Some(kept) = kept {
            detour.kept = kept;
            self.detours.push(detour);
        }
        Ok(())
    }

    /// Leaves the future of a call if GDB has written the last register back.
    fn end_call(&mut self) -> Result<Vec<u8>, Failure> {
        let machine = self.machine();
        let over = self.detours.iter().rposition(|d| d.is_over(machine));
        if let Some(over) = over {
            let Detour { kept, position, .. } = &self.detours[over];
            let debugger = &mut self.debugger;
            debugger.current = debugger
                .session
                .drop_change(debugger.current, kept, *position)?;
            // Calls within this one went with it.
            self.detours.truncate(over);
        }
        Ok(b"OK".into())
    }

    /// Tells the user that a change has begun another future, unless it is for a
    /// call. GDB shows text only while the machine runs and after `monitor`.
    fn tell_of_future(&mut self, send: Send) {
        let machine = self.debugger.subject().machine();
        let marks = &self.marks;
        let stops = |addr| marks.iter().any(|mark| mark.kind < 2 && mark.addr == addr);
        if let Some(detour) = self.detours.last_mut()
            && !detour.is_call(machine, stops)
        {
            send(&console_output(&format!(
                "This is another future now. The one before the change is kept as `{0}`; \
                 `monitor switch {0}` returns to it.",
                detour.kept
            )));
            self.detours.pop();
        }
    }

    /// What is due before every movement. Returns what to stop at.
    fn prepare(&mut self, step: bool, send: Send) -> Vec<Point<C>> {
        self.tell_of_future(send);
        // A step may be one over a breakpoint, for which GDB takes others away.
        if !step {
            self.removed.clear();
        }
        (0..)
            .zip(&self.marks)
            .flat_map(|(id, mark)| {
                let kinds = mark.kinds(self.hidden).into_iter();
                kinds.map(move |kind| (id, kind))
            })
            .map(|(id, kind)| Point {
                id,
                text: String::new(),
                kind,
            })
            .collect()
    }

    /// Ends a movement at the machine that a command of `monitor` led to, if GDB
    /// has not seen it yet.
    ///
    /// GDB compares what a watched access leaves with the value it knows, and
    /// goes on if they are equal. So it has to learn the values here first, or it
    /// would miss a write of the value from before.
    fn arrive(&mut self) -> Option<Vec<u8>> {
        if let Some(left) = self.left.take() {
            self.hart = self.debugger.subject().timeline.hart();
            let here = self.debugger.subject().machine();
            let watched = self.marks.iter().chain(&self.removed);
            let watched = watched.filter(|mark| mark.kind == 2);
            let changed =
                watched.filter(|mark| mark.bytes(OnHart::next(&left)) != mark.bytes(here));
            let changed: Vec<u64> = changed.map(|mark| mark.addr).collect();
            self.outdated.extend(changed);
        } else if self.outdated.is_empty() && !self.looking {
            return None;
        }
        self.settle();
        if std::mem::take(&mut self.looking) {
            // Any other signal would keep GDB from comparing.
            return Some(self.stopped(signal::TRAP, ""));
        }
        self.looking = !self.outdated.is_empty();
        if self.looking {
            // The others have to wait for the next movements.
            let count = if self.has("multi-wp-addr+") {
                self.outdated.len()
            } else {
                1
            };
            let causes = self.outdated.drain(..count);
            let causes: String = causes.map(|addr| format!("watch:{addr:x};")).collect();
            return Some(self.stopped(signal::TRAP, &causes));
        }
        // Without a signal, GDB stops whatever it meant to do.
        self.interrupted.store(false, Relaxed);
        Some(self.stopped(signal::NONE, ""))
    }

    /// Takes the hart that a stop is about for the chosen one, as GDB does.
    fn settle(&mut self) {
        self.chosen = self.hart;
        self.before = None;
        self.listed = 0;
    }

    /// Which harts a movement is of that names none. It is about the hart of its
    /// own then, whichever GDB looks at.
    fn who(&mut self) -> Who {
        self.hart = self.locked.unwrap_or(self.chosen);
        self.debugger.subject_mut().timeline.look_at(self.hart);
        match self.locked {
            Some(_) => Who::Alone,
            None => Who::All,
        }
    }

    /// Makes a movement, and finds out which conditions can be relied on in it and
    /// after it.
    fn moving<T>(&mut self, movement: Movement, go: impl FnOnce(&mut Self) -> T) -> T {
        let next = match movement {
            Movement::Run => Trust::Doubted,
            Movement::Step | Movement::Steps => Trust::Said,
        };
        self.retrust(Trust::Kept, next);
        if std::mem::take(&mut self.shown) {
            // Otherwise GDB would have said all of them again.
            self.always |= self.marks.iter().any(|mark| mark.old);
            self.hidden |= self.always;
        }
        // Then nothing moves, and the stop is one that GDB did not ask for.
        let arrives = self.left.is_some() || self.looking || !self.outdated.is_empty();
        let machine = self.machine();
        let places = (0..machine.harts()).map(|hart| OnHart::new(machine.computer(), hart).pc());
        let places: Vec<u64> = places.collect();
        let result = go(self);
        let machine = self.machine();
        let (from, to) = (places[usize::from(self.hart)], machine.pc());
        // GDB sets one of its own for a call, or the way back out of a function, and
        // these lead elsewhere than to the next instruction.
        let calm = !arrives
            && match movement {
                Movement::Run => true,
                Movement::Step => {
                    self.ran || follows(machine, from, to) || follows(machine, to, from)
                }
                Movement::Steps => false,
            };
        // What stops here for a reason may be a script, which can set breakpoints and go
        // on, or the end of a call that GDB made, after which its user is asked.
        let here = |mark: &&Mark<C>| mark.kind < 2 && mark.addr == to;
        let (mut doubtful, mut reason) = (false, arrives);
        for mark in self.marks.iter().filter(here) {
            let holds = mark.condition.as_ref().map(|c| c.holds(machine));
            match holds {
                Some(Ok(false)) => doubtful = true,
                _ => reason = true,
            }
        }
        self.hidden |= !calm;
        self.ran |= movement == Movement::Run && !self.hidden;
        if reason || movement == Movement::Run && !doubtful {
            self.show();
            return result;
        }
        let next = match movement {
            _ if !calm => Trust::Doubted,
            Movement::Run => Trust::Kept,
            Movement::Step | Movement::Steps => Trust::Said,
        };
        self.retrust(Trust::Said, next);
        result
    }

    /// Notes that whoever uses GDB may do something else now than to go on.
    fn show(&mut self) {
        self.shown = true;
        self.retrust(Trust::Said, Trust::Doubted);
        self.retrust(Trust::Kept, Trust::Doubted);
    }

    fn retrust(&mut self, from: Trust, to: Trust) {
        for mark in self.marks.iter_mut().filter(|mark| mark.trust == from) {
            mark.trust = to;
        }
    }

    /// Goes back by one step, or to the last stop before.
    fn go_back(&mut self, step: bool, send: Send) -> Result<Vec<u8>, Failure> {
        if let Some(arrival) = self.arrive() {
            return Ok(arrival);
        }
        let points = self.prepare(step, send);
        let who = self.who();
        let subject = self.debugger.subject_mut();
        let reason = if step {
            subject.timeline.step_back(who, &points, &self.interrupted)
        } else {
            let limit = u64::MAX;
            subject
                .timeline
                .back_as(who, limit, &points, &self.interrupted)
        };
        // As when going forward, GDB undoes a watched access itself.
        if let Reason::Hit(hit) = &reason
            && let Detail::Accessed(_) = hit.detail
        {
            subject.timeline.go_to(hit.step + 1)?;
        }
        Ok(self.report(&reason, send))
    }

    /// Lets the machine run until something stops it, or with a `range` until an
    /// instruction has led out of that. Returns the report of the stop.
    fn go_on(&mut self, who: Who, range: Option<Range<u64>>, send: Send) -> Vec<u8> {
        if let Some(arrival) = self.arrive() {
            return arrival;
        }
        let points = self.prepare(range.is_some(), send);
        let timeline = &mut self.debugger.subject_mut().timeline;
        timeline.look_at(self.hart);
        // GDB takes a breakpoint away that it wants to get past. So one that is
        // here counts, as after the program counter was set to it. Here is where
        // the first step will be made.
        let hart = match who {
            Who::All => timeline.machine().hart(),
            Who::Alone => self.hart,
        };
        let here = OnHart::new(timeline.machine(), hart);
        let at = |point: &&Point<C>| match &point.kind {
            Kind::Code {
                addr, condition, ..
            } => {
                let holds = |c: &Arc<dyn Condition<C>>| c.holds(here) != Ok(false);
                *addr == here.pc() && condition.as_ref().is_none_or(holds)
            }
            _ => false,
        };
        if range.is_none()
            && let Some(point) = points.iter().find(at)
        {
            let hit = Hit {
                id: point.id,
                step: timeline.position(),
                hart,
                detail: Detail::Reached,
            };
            timeline.look_at(hart);
            return self.report(&Reason::Hit(hit), send);
        }
        self.console.keep_time(timeline.execution());
        let reason = timeline.go_on(who, range, &points, &self.interrupted, &mut self.console);
        // GDB expects these processors to stop before an access that is watched. It
        // executes that instruction itself then, to see what became of the value.
        if let Reason::Hit(hit) = &reason
            && let Detail::Accessed(_) = hit.detail
        {
            timeline
                .go_to(hit.step)
                .expect("the step has just been executed");
        }
        self.report(&reason, send)
    }

    fn report(&mut self, reason: &Reason<C::Trap>, send: Send) -> Vec<u8> {
        // A step may end by itself before anybody looks at the request. GDB may go past
        // a stop of another kind without a word, so the request stays then.
        let interrupted = match reason {
            Reason::Limit | Reason::Interrupted => self.interrupted.swap(false, Relaxed),
            _ => false,
        };
        self.hart = self.debugger.subject().timeline.hart();
        self.settle();
        let machine = self.debugger.subject().machine();
        if let Some(detour) = self.detours.last_mut()
            && detour.stopped_inside(machine)
        {
            send(&console_output(&format!(
                "This call runs in a future of its own, which is dropped when it returns. \
                 The one it was made in is kept as `{}`.",
                detour.kept
            )));
        }
        match reason {
            Reason::Hit(hit) => self.stopped(signal::TRAP, &self.cause(hit)),
            Reason::Start => self.stopped(signal::TRAP, "replaylog:begin;"),
            Reason::Limit if !interrupted => self.stopped(signal::TRAP, ""),
            Reason::Limit | Reason::Interrupted => self.stopped(signal::INTERRUPT, ""),
            Reason::Held { .. } | Reason::Idle { .. } => {
                let text = self.debugger.subject().explain(reason, &[]);
                send(&console_output(&text));
                self.stopped(signal::NONE, "")
            }
            Reason::Stopped(stop) => {
                let text = describe::stop(stop, self.machine());
                send(&console_output(&text));
                self.stopped(signal_of::<C>(stop), "")
            }
        }
    }

    /// The marks that a hit is for, in the words of the protocol.
    fn cause(&self, hit: &Hit) -> String {
        let Detail::Accessed(access) = &hit.detail else {
            let kind = self.marks.get(hit.id as usize).map(|mark| mark.kind);
            let name = if kind == Some(1) {
                "hwbreak"
            } else {
                "swbreak"
            };
            let known = self.has(&format!("{name}+"));
            return if known {
                format!("{name}:;")
            } else {
                String::new()
            };
        };
        // Those that share the access are found by looking at all.
        let hits = self.marks.iter().filter(|mark| {
            let kinds = mark.kinds(self.hidden);
            let mut watches = kinds.iter().filter_map(|kind| match kind {
                Kind::Access(watch) => Some(watch),
                _ => None,
            });
            watches.any(|watch| watch.matches(access))
        });
        let causes = hits.map(|mark| {
            let name = match mark.kind {
                2 => "watch",
                3 => "rwatch",
                _ => "awatch",
            };
            format!("{name}:{:x};", mark.addr)
        });
        let several = self.has("multi-wp-addr+");
        causes.take(if several { usize::MAX } else { 1 }).collect()
    }

    /// The report of a stop, with the registers that are asked for next.
    fn stopped(&self, signal: u8, cause: &str) -> Vec<u8> {
        let registers = C::expedited(self.machine()).into_iter();
        let registers = registers.map(|(number, value)| format!("{number:x}:{};", hex(&value)));
        let registers: String = registers.collect();
        let thread = self.hart + 1;
        format!("T{signal:02x}{cause}{registers}thread:{thread:x};").into()
    }
}

/// What a stop is for GDB. A program that has ended has no exit there: GDB would
/// drop the connection, and with it the way back.
fn signal_of<C: Remote>(stop: &Stop<C::Trap>) -> u8 {
    match stop {
        Stop::Fault(trap) => C::signal(trap),
        _ => signal::NONE,
    }
}
