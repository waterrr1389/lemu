//! What GDB can ask for.

use super::{
    memory,
    packet::{LARGEST, escape, hex},
    registers,
};
use crate::{debug::session::Subject, load::Loaded};
use lemu::Machine;

/// What becomes of the connection after an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    Listen,
    Close,
    /// The same, but GDB believes that the machine is gone.
    Killed,
}

type Failure = String;
type Send<'a> = &'a mut dyn FnMut(&[u8]);

pub struct Server {
    subject: Subject,
    /// Features that the connected GDB has.
    features: Vec<String>,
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

/// The text of an error, without what has a meaning in packets.
fn error(text: &str) -> Vec<u8> {
    let plain = |c: char| (c.is_ascii_graphic() || c == ' ') && !"#$}*".contains(c);
    let text: String = text.chars().filter(|c| plain(*c)).collect();
    format!("E.{text}").into()
}

impl Server {
    pub fn new(loaded: Loaded) -> Result<Self, String> {
        Ok(Self {
            subject: Subject::new("main", loaded)?,
            features: vec![],
        })
    }

    fn machine(&self) -> &Machine {
        self.subject.machine()
    }

    /// Forgets what a GDB has set up that is gone.
    pub fn forget_client(&mut self) {
        self.features.clear();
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
            _ => {}
        }
        match self.reply(packet) {
            Ok(reply) => send(&reply),
            Err(text) => {
                // Older ones take the text for the bytes that they asked for.
                let bare = packet.starts_with(b"m") && !self.has("error-message+");
                send(&if bare { b"E01".into() } else { error(&text) });
            }
        }
        After::Listen
    }

    fn has(&self, feature: &str) -> bool {
        self.features.iter().any(|known| known == feature)
    }

    /// The answer to a packet. An empty one says that there is no such request.
    fn reply(&mut self, packet: &[u8]) -> Result<Vec<u8>, Failure> {
        let (&first, rest) = packet.split_first().unwrap_or((&0, b""));
        let reply = match first {
            b'?' => self.stopped(),
            // There is one thread, whichever is meant.
            b'H' | b'T' => b"OK".into(),
            b'g' => hex(&registers::read_general(self.machine())).into(),
            b'p' => {
                let register = u32::try_from(number(rest)?).ok();
                let value = register.and_then(|register| registers::read(self.machine(), register));
                hex(&value.ok_or("there is no such register")?).into()
            }
            b'm' => {
                let (addr, size) = range(rest)?;
                let bytes = memory::read(self.machine(), addr, size.min(LARGEST as u64 / 2));
                if bytes.is_empty() && size > 0 {
                    return Err(format!("there is no memory at {addr:x}"));
                }
                hex(&bytes).into()
            }
            b'q' => self.query(packet)?,
            _ => vec![],
        };
        Ok(reply)
    }

    fn query(&mut self, packet: &[u8]) -> Result<Vec<u8>, Failure> {
        const DESCRIPTION: &[u8] = b"qXfer:features:read:target.xml:";
        if let Some(part) = packet.strip_prefix(DESCRIPTION) {
            let (offset, length) = range(part)?;
            let text = registers::description(self.machine()).into_bytes();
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
            let ours = "QStartNoAckMode+;qXfer:features:read+;error-message+";
            return Ok(format!("PacketSize={LARGEST:x};{ours}").into());
        }
        Ok(match packet {
            b"qC" => b"QC1".into(),
            b"qfThreadInfo" => b"m1".into(),
            b"qsThreadInfo" => b"l".into(),
            // The machine was there before GDB, which leaves it alone at its end.
            b"qAttached" => b"1".into(),
            _ => vec![],
        })
    }

    /// The report of a stop, with the registers that are asked for next.
    fn stopped(&self) -> Vec<u8> {
        const TRAP: u8 = 5;
        let registers = registers::expedited(self.machine());
        let registers = registers.map(|(number, value)| format!("{number:x}:{};", hex(&value)));
        let registers: String = registers.collect();
        format!("T{TRAP:02x}{registers}thread:1;").into()
    }
}
