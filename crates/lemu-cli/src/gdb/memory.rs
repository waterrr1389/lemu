//! Memory at the addresses that the program uses, for somebody who may look at
//! more of it than the program can at the moment.

use lemu::{Computer, Machine};

const PAGE: u64 = 4096;
/// The most that is looked at in one request.
const LARGEST: u64 = 1 << 30;

/// Where the bytes from `addr` on are in memory, up to the first page that is
/// not there: physical addresses, and how many bytes lie together from each.
fn places(machine: &Machine, addr: u64, size: u64) -> Vec<(u64, u64)> {
    let size = size.min(LARGEST);
    let mut places: Vec<(u64, u64)> = vec![];
    let mut done = 0;
    while done < size {
        let at = addr.wrapping_add(done);
        let part = (PAGE - at % PAGE).min(size - done);
        // A kernel may have locked itself out of the memory of its processes.
        let place = machine.translate(at);
        let Some(place) = place.or_else(|| Some(machine.page(at)?.addr)) else {
            break;
        };
        match places.last_mut() {
            Some((start, length)) if start.checked_add(*length) == Some(place) => *length += part,
            _ => places.push((place, part)),
        }
        done += part;
    }
    places
}

/// The bytes from `addr` on, as many as there are. Devices have none.
pub fn read(machine: &Machine, addr: u64, size: u64) -> Vec<u8> {
    let mut bytes = vec![];
    for (mut place, mut size) in places(machine, addr, size) {
        // Memory may end within what lies together, which it does with a page.
        while size > 0 {
            let part = (PAGE - place % PAGE).min(size);
            let start = bytes.len();
            bytes.resize(start + part as usize, 0);
            if !machine.read(place, &mut bytes[start..]) {
                bytes.truncate(start);
                return bytes;
            }
            place += part;
            size -= part;
        }
    }
    bytes
}
