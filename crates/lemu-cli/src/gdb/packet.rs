//! Packets of GDB's remote protocol, as in the chapter of that name in its
//! manual.

use std::{
    io::{self, Read, Write},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::Sender,
    },
};

/// The largest packet that is taken, in bytes between `$` and `#`. GDB is told.
pub const LARGEST: usize = 0x4000;

/// Something that came from GDB.
#[derive(Debug, PartialEq, Eq)]
pub enum Arrival {
    /// What a packet says, and whether its checksum is right.
    Packet(Vec<u8>, bool),
    /// GDB did not understand the last packet it was sent.
    Again,
}

/// Passes on what GDB sends until the connection ends. The request to interrupt
/// a running machine becomes a flag, which is seen while a packet is still being
/// answered, and stays until that is reported or GDB shows a stop. The end of the
/// connection interrupts, too: nobody waits any more.
pub fn listen(input: impl Read, arrivals: &Sender<Arrival>, interrupted: &AtomicBool) {
    // The machine is stopped where the connection is noticed to be gone.
    let _ = pass_on(input, arrivals, interrupted);
    interrupted.store(true, Relaxed);
}

fn pass_on(
    input: impl Read,
    arrivals: &Sender<Arrival>,
    interrupted: &AtomicBool,
) -> io::Result<()> {
    const INTERRUPT: u8 = 3;
    let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
    let mut bytes = io::BufReader::new(input).bytes();
    while let Some(byte) = bytes.next().transpose()? {
        match byte {
            INTERRUPT => interrupted.store(true, Relaxed),
            b'-' => arrivals.send(Arrival::Again).map_err(gone)?,
            b'$' => {
                let mut data = vec![];
                loop {
                    match bytes.next().transpose()? {
                        Some(b'#') => break,
                        Some(byte) if data.len() < LARGEST => data.push(byte),
                        Some(_) => return Err(io::ErrorKind::InvalidData.into()),
                        None => return Ok(()),
                    }
                }
                let digits = [bytes.next().transpose()?, bytes.next().transpose()?];
                let [Some(high), Some(low)] = digits else {
                    return Ok(());
                };
                let intact = unhex(&[high, low]).is_some_and(|sum| sum == [checksum(&data)]);
                // GDB asks this at every stop that its user sees (`normal_stop` in its
                // infrun.c). What came before was for a machine that has stopped.
                // Until then GDB may be between two movements of one command, and the
                // next one has to end.
                if data == b"qfThreadInfo" {
                    interrupted.store(false, Relaxed);
                }
                arrivals.send(Arrival::Packet(data, intact)).map_err(gone)?;
            }
            // Acknowledgements, and whatever is no packet.
            _ => {}
        }
    }
    Ok(())
}

fn checksum(data: &[u8]) -> u8 {
    data.iter().fold(0, |sum, byte| sum.wrapping_add(*byte))
}

/// Writes a packet. Binary data in it has to be [escaped](escape).
pub fn send(mut output: impl Write, data: &[u8]) -> io::Result<()> {
    let mut frame = Vec::with_capacity(data.len() + 4);
    frame.push(b'$');
    frame.extend(data);
    write!(frame, "#{:02x}", checksum(data))?;
    output.write_all(&frame)
}

/// Binary data without the characters that mean something in a packet.
pub fn escape(data: &[u8]) -> Vec<u8> {
    let mut escaped = Vec::with_capacity(data.len());
    for &byte in data {
        match byte {
            b'#' | b'$' | b'}' | b'*' => escaped.extend([b'}', byte ^ 0x20]),
            _ => escaped.push(byte),
        }
    }
    escaped
}

/// The binary data that was escaped. `None` if it ends within a character.
pub fn unescape(data: &[u8]) -> Option<Vec<u8>> {
    let mut plain = Vec::with_capacity(data.len());
    let mut data = data.iter();
    while let Some(&byte) = data.next() {
        plain.push(match byte {
            b'}' => data.next()? ^ 0x20,
            _ => byte,
        });
    }
    Some(plain)
}

/// Two digits for each byte.
pub fn hex(data: &[u8]) -> String {
    data.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The bytes that digits stand for. `None` if they are no such digits.
pub fn unhex(digits: &[u8]) -> Option<Vec<u8>> {
    let (pairs, []) = digits.as_chunks::<2>() else {
        return None;
    };
    let digit = |byte: u8| char::from(byte).to_digit(16).map(|digit| digit as u8);
    pairs
        .iter()
        .map(|&[high, low]| Some(digit(high)? << 4 | digit(low)?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn arrivals(input: &[u8]) -> (Vec<Arrival>, bool) {
        let (sender, receiver) = mpsc::channel();
        let interrupted = AtomicBool::new(false);
        let _ = pass_on(input, &sender, &interrupted);
        drop(sender);
        (receiver.iter().collect(), interrupted.into_inner())
    }

    fn packet(data: &[u8]) -> Arrival {
        Arrival::Packet(data.into(), true)
    }

    #[test]
    fn packets_are_found_and_checked() {
        let mut stream = b"+".to_vec();
        send(&mut stream, b"g").unwrap();
        // The manual's example of an empty reply.
        send(&mut stream, b"").unwrap();
        assert!(stream.ends_with(b"$g#67$#00"));
        stream.extend(b"-$m0,4#00$c#");
        let expected = [
            packet(b"g"),
            packet(b""),
            Arrival::Again,
            Arrival::Packet(b"m0,4".into(), false),
        ];
        assert_eq!(arrivals(&stream), (expected.into(), false));
    }

    #[test]
    fn an_interrupt_is_one_only_between_packets() {
        assert_eq!(arrivals(b"\x03"), (vec![], true));
        let mut stream = vec![];
        send(&mut stream, b"X0,1:\x03").unwrap();
        assert_eq!(arrivals(&stream), (vec![packet(b"X0,1:\x03")], false));
    }

    #[test]
    fn the_end_of_a_connection_interrupts() {
        let (sender, _receiver) = mpsc::channel();
        let interrupted = AtomicBool::new(false);
        listen(&b""[..], &sender, &interrupted);
        assert!(interrupted.into_inner());
    }

    #[test]
    fn a_packet_without_end_ends_the_connection() {
        let mut stream = vec![b'a'; LARGEST + 1];
        stream.insert(0, b'$');
        stream.extend(b"#00$g#67");
        assert_eq!(arrivals(&stream), (vec![], false));
    }

    #[test]
    fn binary_data_survives() {
        let all: Vec<u8> = (0..=255).collect();
        let escaped = escape(&all);
        assert!(!escaped.contains(&b'#') && !escaped.contains(&b'$') && !escaped.contains(&b'*'));
        // The manual's example.
        assert_eq!(escape(b"}"), [0x7d, 0x5d]);
        assert_eq!(unescape(&escaped).unwrap(), all);
        assert_eq!(unescape(b"a}"), None);
        assert_eq!(unhex(hex(&all).as_bytes()).unwrap(), all);
        assert_eq!(unhex(b"0"), None);
        assert_eq!(unhex(b"0g"), None);
    }
}
