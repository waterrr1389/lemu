//! Memory at the addresses that the program uses, for somebody who may look at
//! more of it than the program can at the moment.

use crate::load::Target;
use lemu::{Edit, OnHart};

const PAGE: u64 = 4096;
/// The most that is looked at in one request.
const LARGEST: u64 = 1 << 30;

/// Where the bytes from `addr` on are in memory, up to the first page that is
/// not there: physical addresses, and how many bytes lie together from each.
pub fn places<C: Target>(machine: OnHart<C>, addr: u64, size: u64) -> Vec<(u64, u64)> {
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

/// The same if all of the bytes are there.
pub fn whole<C: Target>(machine: OnHart<C>, addr: u64, size: u64) -> Option<Vec<(u64, u64)>> {
    let places = places(machine, addr, size);
    let found: u64 = places.iter().map(|place| place.1).sum();
    (found == size).then_some(places)
}

/// The bytes from `addr` on, as many as there are. Devices have none.
pub fn read<C: Target>(machine: OnHart<C>, addr: u64, size: u64) -> Vec<u8> {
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

/// The edits that put bytes to `addr`; none if they are there already.
pub fn write<C: Target>(machine: OnHart<C>, addr: u64, bytes: &[u8]) -> Result<Vec<Edit>, String> {
    let places = whole(machine, addr, bytes.len() as u64)
        .ok_or_else(|| format!("there is no memory at all of the addresses from {addr:x}"))?;
    if read(machine, addr, bytes.len() as u64) == bytes {
        return Ok(vec![]);
    }
    let mut rest = bytes;
    let edits = places.into_iter().map(|(addr, size)| {
        let (part, after) = rest.split_at(size as usize);
        rest = after;
        let bytes = part.into();
        Edit::Memory { addr, bytes }
    });
    Ok(edits.collect())
}
