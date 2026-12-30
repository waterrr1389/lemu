//! A disk by the virtio specification, version 1: the block device (5.2),
//! connected by memory-mapped registers (4.2) and one split queue (2.7).

use crate::{
    Access, AccessKind, DiskTransfer,
    device::{Loaded, Stored, part},
    memory::{PAGE, Ram},
};
use std::fmt;

const SECTOR: u64 = 512;
/// Most requests that wait at a time, and most parts that one can have.
pub(crate) const QUEUE: u16 = 256;

/// Features: how many parts the data of a request can have, that there is a
/// request to flush, and version 1 of the specification.
const SEG_MAX: u64 = 1 << 2;
const FLUSH: u64 = 1 << 9;
const VERSION_1: u64 = 1 << 32;
const FEATURES: u64 = SEG_MAX | FLUSH | VERSION_1;

/// Bits of the device status.
const DRIVER_OK: u32 = 4;
const FEATURES_OK: u32 = 8;
const NEEDS_RESET: u32 = 0x40;

/// Reasons for an interrupt.
const USED: u32 = 1;
const CONFIGURATION: u32 = 2;

/// A place for a disk, with or without one in it. What the disk contains is
/// part of the machine, and copies share what they have not written.
///
/// Requests complete within the step that announces them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Disk {
    contents: Option<Contents>,
    offered_half: u32,
    accepted_half: u32,
    accepted: u64,
    queue_selected: u32,
    queue: Queue,
    status: u32,
    interrupts: u32,
}

#[derive(Clone, PartialEq)]
struct Contents(Ram);

impl Eq for Contents {}

impl fmt::Debug for Contents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} bytes", self.size())
    }
}

impl Contents {
    fn size(&self) -> u64 {
        self.0.ranges().map(|range| range.end).sum()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Queue {
    size: u16,
    ready: bool,
    /// Addresses of the three parts, as the driver has written them.
    descriptors: u64,
    available: u64,
    used: u64,
    /// Requests served, which wraps around. They are served in order, so it
    /// counts for both rings.
    served: u16,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            size: QUEUE,
            ready: false,
            descriptors: 0,
            available: 0,
            used: 0,
            served: 0,
        }
    }
}

/// The driver did something that makes no sense, and has to reset the device.
struct Broken;

/// Bytes that a device writes to memory, and where.
type Writes = Vec<(u64, Vec<u8>)>;

/// What serving a request amounts to.
pub(crate) struct Served {
    /// What has to be written to memory.
    pub writes: Writes,
    /// What moved between the disk and memory.
    pub moved: Vec<DiskTransfer>,
}

impl Served {
    /// The writes as an observer hears of them: in parts of eight bytes, with
    /// physical addresses.
    pub fn accesses(&self) -> impl Iterator<Item = Access> {
        self.writes.iter().flat_map(|(addr, bytes)| {
            let addrs = (*addr..).step_by(8);
            addrs.zip(bytes.chunks(8)).map(|(addr, part)| {
                let mut value = [0; 8];
                value[..part.len()].copy_from_slice(part);
                Access {
                    addr,
                    virt: addr,
                    value: u64::from_le_bytes(value),
                    size: part.len() as u8,
                    kind: AccessKind::Transfer,
                }
            })
        })
    }
}

/// The parts of a request: address and length.
#[derive(Default)]
struct Parts(Vec<(u64, u32)>);

impl Parts {
    fn len(&self) -> u64 {
        self.0.iter().map(|part| u64::from(part.1)).sum()
    }

    /// `len` bytes after the first `skip`, or as many as there are.
    fn slice(&self, mut skip: u64, mut len: u64) -> impl Iterator<Item = (u64, usize)> {
        self.0.iter().filter_map(move |&(addr, size)| {
            let skipped = skip.min(size.into());
            let taken = len.min(u64::from(size) - skipped);
            skip -= skipped;
            len -= taken;
            (taken > 0).then_some((addr + skipped, taken as usize))
        })
    }

    fn read(&self, ram: &Ram, skip: u64, len: u64) -> Result<Vec<u8>, Broken> {
        let mut bytes = vec![];
        for (addr, len) in self.slice(skip, len) {
            let start = bytes.len();
            bytes.resize(start + len, 0);
            read(ram, addr, &mut bytes[start..])?;
        }
        Ok(bytes)
    }
}

fn read(ram: &Ram, addr: u64, bytes: &mut [u8]) -> Result<(), Broken> {
    let place = ram.offset(addr, bytes.len()).ok_or(Broken)?;
    ram.read(place, bytes);
    Ok(())
}

fn read_array<const N: usize>(ram: &Ram, addr: u64) -> Result<[u8; N], Broken> {
    let mut bytes = [0; N];
    read(ram, addr, &mut bytes)?;
    Ok(bytes)
}

fn read_u16(ram: &Ram, addr: u64) -> Result<u16, Broken> {
    read_array(ram, addr).map(u16::from_le_bytes)
}

impl Queue {
    /// Follows a chain of descriptors. Gives the parts that the device reads
    /// and those that it writes, all of them in RAM.
    fn request(&self, ram: &Ram, head: u16) -> Result<(Parts, Parts), Broken> {
        const NEXT: u16 = 1;
        const WRITE: u16 = 2;
        const INDIRECT: u16 = 4;
        let (mut readable, mut writable) = (Parts::default(), Parts::default());
        let mut index = head;
        for _ in 0..self.size {
            if index >= self.size {
                return Err(Broken);
            }
            let descriptor = self.descriptors.wrapping_add(16 * u64::from(index));
            let addr = u64::from_le_bytes(read_array(ram, descriptor)?);
            let size = u32::from_le_bytes(read_array(ram, descriptor.wrapping_add(8))?);
            let flags = read_u16(ram, descriptor.wrapping_add(12))?;
            if flags & INDIRECT != 0 || ram.offset(addr, size as usize).is_none() {
                return Err(Broken);
            }
            if flags & WRITE != 0 {
                writable.0.push((addr, size));
            } else if writable.0.is_empty() {
                readable.0.push((addr, size));
            } else {
                return Err(Broken);
            }
            if flags & NEXT == 0 {
                return Ok((readable, writable));
            }
            index = read_u16(ram, descriptor.wrapping_add(14))?;
        }
        // The chain goes in a circle.
        Err(Broken)
    }
}

impl Disk {
    /// A disk with these contents, filled up with zeros to whole sectors.
    pub fn new(image: &[u8]) -> Self {
        let size = (image.len() as u64).next_multiple_of(SECTOR);
        let mut contents = Ram::new([(0, size)]);
        for (page, bytes) in image.chunks(PAGE).enumerate() {
            if bytes.iter().any(|&byte| byte != 0) {
                // Nobody watches the pages of a disk.
                let _ = contents.write(page * PAGE, bytes);
            }
        }
        contents.freeze();
        Self {
            contents: Some(Contents(contents)),
            ..Self::default()
        }
    }

    /// Bytes on the disk, if there is one.
    pub fn size(&self) -> Option<u64> {
        self.contents.as_ref().map(Contents::size)
    }

    /// Reads from the disk. False if any byte is beyond its end.
    pub fn read(&self, offset: u64, bytes: &mut [u8]) -> bool {
        let Some(Contents(ram)) = &self.contents else {
            return false;
        };
        let place = ram.offset(offset, bytes.len());
        place.map(|place| ram.read(place, bytes)).is_some()
    }

    pub(crate) fn freeze(&mut self) {
        if let Some(contents) = &mut self.contents {
            contents.0.freeze();
        }
    }

    /// Bytes this disk needs beyond what it shares with `other`.
    pub(crate) fn unshared(&self, other: &Self) -> u64 {
        match (&self.contents, &other.contents) {
            (Some(a), Some(b)) => a.0.unshared(&b.0),
            _ => 0,
        }
    }

    /// Whether nothing was written to these bytes of the disk since `earlier`.
    pub(crate) fn unwritten_since(&self, earlier: &Self, offset: u64, len: u64) -> bool {
        let (Some(a), Some(b)) = (&self.contents, &earlier.contents) else {
            return false;
        };
        let place = a.0.offset(offset, len as usize);
        place.is_some_and(|place| a.0.unwritten_since(&b.0, place, len as usize))
    }

    /// Whether it asks for an interrupt.
    pub(crate) fn interrupt(&self) -> bool {
        self.interrupts != 0
    }

    pub(crate) fn load(&self, offset: u64, size: u8) -> Loaded {
        if offset >= 0x100 {
            // The capacity in sectors, and the most parts that data can have.
            let sectors = self.size().unwrap_or(0) / SECTOR;
            let segments = u64::from(QUEUE - 2) << 32;
            return match offset - 0x100 {
                at @ 0..8 => part(sectors, at, size),
                at @ 8..16 => part(segments, at - 8, size),
                at => part(0, at % 8, size),
            };
        }
        if size != 4 || !offset.is_multiple_of(4) {
            return Loaded::Fault;
        }
        // There is one queue, number 0.
        let queue = (self.queue_selected == 0).then_some(&self.queue);
        let value = match offset {
            0x00 => u32::from_le_bytes(*b"virt"),
            0x04 => 2,
            // A block device, or none.
            0x08 => 2 * u32::from(self.contents.is_some()),
            // Drivers written for QEMU look for its name.
            0x0c => u32::from_le_bytes(*b"QEMU"),
            0x10 if self.offered_half < 2 => (FEATURES >> (32 * self.offered_half)) as u32,
            0x34 => queue.map_or(0, |_| QUEUE.into()),
            0x44 => queue.is_some_and(|queue| queue.ready).into(),
            0x60 => self.interrupts,
            0x70 => self.status,
            // Length and address of shared memory, which it does not have.
            0xb0..=0xbc => !0,
            _ => 0,
        };
        Loaded::Value(value.into())
    }

    /// Writes four bytes at `offset`.
    pub(crate) fn store(&mut self, offset: u64, value: u32) -> Stored {
        if !offset.is_multiple_of(4) {
            return Stored::Fault;
        }
        let low = |old: u64| old >> 32 << 32 | u64::from(value);
        let high = |old: u64| old & 0xffff_ffff | u64::from(value) << 32;
        let mut unused = Queue::default();
        let queue = match self.queue_selected {
            0 => &mut self.queue,
            _ => &mut unused,
        };
        match offset {
            0x14 => self.offered_half = value,
            0x20 if self.status & FEATURES_OK == 0 => {
                match self.accepted_half {
                    0 => self.accepted = low(self.accepted),
                    1 => self.accepted = high(self.accepted),
                    _ => {}
                };
            }
            0x24 => self.accepted_half = value,
            0x30 => self.queue_selected = value,
            0x38 if value.is_power_of_two() && value <= QUEUE.into() => queue.size = value as u16,
            0x44 => {
                if value & 1 == 1 && !queue.ready {
                    queue.served = 0;
                }
                queue.ready = value & 1 == 1;
            }
            0x50 if value == 0 => return Stored::Notify,
            0x64 => self.interrupts &= !value,
            0x70 if value == 0 => {
                *self = Self {
                    contents: self.contents.take(),
                    ..Self::default()
                };
            }
            0x70 => {
                let mut value = value | self.status & NEEDS_RESET;
                if self.accepted & !FEATURES != 0 {
                    value &= !FEATURES_OK;
                }
                // Drivers do not have to accept version 1: that of xv6 does
                // not, and works with QEMU all the same.
                self.status = value;
            }
            0x80 => queue.descriptors = low(queue.descriptors),
            0x84 => queue.descriptors = high(queue.descriptors),
            0x90 => queue.available = low(queue.available),
            0x94 => queue.available = high(queue.available),
            0xa0 => queue.used = low(queue.used),
            0xa4 => queue.used = high(queue.used),
            _ => {}
        }
        Stored::Done
    }

    /// Serves the next request, if one waits, and gives what has to be written
    /// to `ram` before it is called again. A driver makes at most [`QUEUE`] wait,
    /// but a request can overwrite the queue and so make another one, forever.
    pub(crate) fn serve(&mut self, ram: &Ram) -> Option<Served> {
        let running = self.status & (DRIVER_OK | NEEDS_RESET) == DRIVER_OK;
        if !running || !self.queue.ready {
            return None;
        }
        self.serve_next(ram).unwrap_or_else(|Broken| {
            self.status |= NEEDS_RESET;
            self.interrupts |= CONFIGURATION;
            None
        })
    }

    fn serve_next(&mut self, ram: &Ram) -> Result<Option<Served>, Broken> {
        const NO_INTERRUPT: u16 = 1;
        let queue = &self.queue;
        let slot = u64::from(queue.served % queue.size);
        let available = |offset| queue.available.wrapping_add(offset);
        let waiting = read_u16(ram, available(2))?.wrapping_sub(queue.served);
        if waiting == 0 {
            return Ok(None);
        }
        let entry = queue.used.wrapping_add(4 + 8 * slot);
        let count = queue.used.wrapping_add(2);
        let reachable = |addr, len| ram.offset(addr, len).is_some();
        if waiting > queue.size || !reachable(entry, 8) || !reachable(count, 2) {
            return Err(Broken);
        }
        let quiet = read_u16(ram, available(0))? & NO_INTERRUPT != 0;
        let head = read_u16(ram, available(4 + 2 * slot))?;
        let (readable, writable) = queue.request(ram, head)?;
        let served = queue.served.wrapping_add(1);

        let (mut answer, written) = self.execute(ram, &readable, &writable)?;
        let used = u64::from(head) | written << 32;
        answer.writes.push((entry, used.to_le_bytes().into()));
        answer.writes.push((count, served.to_le_bytes().into()));
        self.queue.served = served;
        if !quiet {
            self.interrupts |= USED;
        }
        Ok(Some(answer))
    }

    /// Gives what to write to memory, and how many bytes of the request that
    /// fills from its beginning.
    fn execute(
        &mut self,
        ram: &Ram,
        readable: &Parts,
        writable: &Parts,
    ) -> Result<(Served, u64), Broken> {
        const HEADER: u64 = 16;
        const DONE: u8 = 0;
        const FAILED: u8 = 1;
        const UNSUPPORTED: u8 = 2;
        // The last byte is for the outcome.
        let (Some(sent), Some(room)) = (
            readable.len().checked_sub(HEADER),
            writable.len().checked_sub(1),
        ) else {
            return Err(Broken);
        };
        let header = readable.read(ram, 0, HEADER)?;
        let (kind, sector) = header.split_at(8);
        let sector = u64::from_le_bytes(sector.try_into().expect("8 bytes"));

        // The place of whole sectors that are all on the disk. Checking this
        // first also bounds the work for one request.
        let disk = self.contents.as_mut().ok_or(Broken)?;
        let size = disk.size();
        let disk = &mut disk.0;
        let place = |len: u64| {
            let offset = sector.checked_mul(SECTOR)?;
            let fits = offset <= size && len <= size - offset;
            (fits && len.is_multiple_of(SECTOR)).then_some(offset as usize)
        };
        let mut data = vec![];
        let mut moved = vec![];
        let mut report = |place: usize, parts: &Parts, skip, len, to_disk| {
            let mut offset = place as u64;
            moved.extend(parts.slice(skip, len).map(|(addr, len)| {
                let len = len as u64;
                offset += len;
                DiskTransfer {
                    offset: offset - len,
                    addr,
                    len,
                    to_disk,
                }
            }));
        };
        let outcome = match kind[0..4] {
            // Read.
            [0, 0, 0, 0] => match place(room) {
                Some(place) => {
                    data.resize(room as usize, 0);
                    disk.read(place, &mut data);
                    report(place, writable, 0, room, false);
                    DONE
                }
                None => FAILED,
            },
            // Write.
            [1, 0, 0, 0] => match place(sent) {
                Some(place) => {
                    let _ = disk.write(place, &readable.read(ram, HEADER, sent)?);
                    report(place, readable, HEADER, sent, true);
                    DONE
                }
                None => FAILED,
            },
            // Flush. Nothing is ever held back.
            [4, 0, 0, 0] => DONE,
            // The name of the disk.
            [8, 0, 0, 0] => {
                data = b"lemu\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0".into();
                data.truncate(room as usize);
                DONE
            }
            _ => UNSUPPORTED,
        };

        let mut rest = &data[..];
        let mut writes: Writes = vec![];
        for (addr, len) in writable.slice(0, data.len() as u64) {
            let (now, later) = rest.split_at(len);
            writes.push((addr, now.into()));
            rest = later;
        }
        let last = writable.slice(room, 1).map(|(addr, _)| addr);
        writes.extend(last.map(|addr| (addr, vec![outcome])));
        let filled = data.len() as u64;
        Ok((Served { writes, moved }, filled + u64::from(filled == room)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 0x8000_0000;
    const AVAILABLE: u64 = BASE + 0x1000;
    const USED_RING: u64 = BASE + 0x2000;
    const HEADER: u64 = BASE + 0x3000;
    const DATA: u64 = BASE + 0x4000;
    const STATUS: u64 = BASE + 0x5000;
    const WRITE: u16 = 2;

    /// A disk with a driver of eight queue entries.
    struct Driver {
        ram: Ram,
        disk: Disk,
        requests: u16,
        /// Bytes that went from or to the disk.
        moved: u64,
    }

    impl Driver {
        fn new() -> Self {
            // Every sector is filled with its number.
            let image: Vec<u8> = (0..16 * 512).map(|at| (at / 512) as u8).collect();
            let mut driver = Self {
                ram: Ram::new([(BASE, 1 << 20)]),
                disk: Disk::new(&image),
                requests: 0,
                moved: 0,
            };
            driver.start(!0);
            driver
        }

        fn start(&mut self, accepted: u32) {
            self.requests = 0;
            self.write(AVAILABLE, &[0; 4]);
            for (offset, value) in [
                (0x70, 0),
                (0x70, 3),
                (0x24, 0),
                (0x20, FEATURES as u32 & accepted),
                (0x70, 11),
                (0x30, 0),
                (0x38, 8),
                (0x80, BASE as u32),
                (0x90, AVAILABLE as u32),
                (0xa0, USED_RING as u32),
                (0x44, 1),
                (0x70, 15),
            ] {
                assert!(matches!(self.disk.store(offset, value), Stored::Done));
            }
        }

        fn register(&self, offset: u64) -> u64 {
            match self.disk.load(offset, 4) {
                Loaded::Value(value) => value,
                _ => panic!("no register at {offset:#x}"),
            }
        }

        fn write(&mut self, addr: u64, bytes: &[u8]) {
            let place = self.ram.offset(addr, bytes.len()).unwrap();
            let _ = self.ram.write(place, bytes);
        }

        fn read<const N: usize>(&self, addr: u64) -> [u8; N] {
            read_array(&self.ram, addr).ok().unwrap()
        }

        /// Makes a request of these parts available, beginning at descriptor
        /// `head`.
        fn offer(&mut self, head: u16, kind: u32, sector: u64, parts: &[(u64, u32, u16)]) {
            self.write(HEADER, &u64::from(kind).to_le_bytes());
            self.write(HEADER + 8, &sector.to_le_bytes());
            for (i, &(addr, len, flags)) in parts.iter().enumerate() {
                let index = head + i as u16;
                let more = u16::from(i + 1 < parts.len());
                let at = BASE + 16 * u64::from(index);
                self.write(at, &addr.to_le_bytes());
                self.write(at + 8, &len.to_le_bytes());
                self.write(at + 12, &(flags | more).to_le_bytes());
                self.write(at + 14, &(index + 1).to_le_bytes());
            }
            let slot = AVAILABLE + 4 + 2 * u64::from(self.requests % 8);
            self.write(slot, &head.to_le_bytes());
            self.requests = self.requests.wrapping_add(1);
            self.write(AVAILABLE + 2, &self.requests.to_le_bytes());
        }

        /// Lets the disk work. Gives the number of requests it served.
        fn notify(&mut self) -> usize {
            assert!(matches!(self.disk.store(0x50, 0), Stored::Notify));
            let mut served = 0;
            while let Some(answer) = self.disk.serve(&self.ram) {
                for (addr, bytes) in answer.writes {
                    self.write(addr, &bytes);
                }
                for moved in answer.moved {
                    let len = moved.len as usize;
                    let (mut there, mut here) = (vec![0; len], vec![0; len]);
                    assert!(self.disk.read(moved.offset, &mut there));
                    assert!(read(&self.ram, moved.addr, &mut here).is_ok());
                    assert_eq!(there, here, "{moved:?}");
                    self.moved += moved.len;
                }
                served += 1;
            }
            served
        }

        /// One request in the usual three parts. Gives the outcome and how
        /// many bytes the disk says it wrote.
        fn request(&mut self, kind: u32, sector: u64, len: u32, flags: u16) -> (u8, u32) {
            let slot = USED_RING + 4 + 8 * u64::from(self.requests % 8);
            let parts = [(HEADER, 16, 0), (DATA, len, flags), (STATUS, 1, WRITE)];
            self.offer(2, kind, sector, &parts);
            self.write(STATUS, &[0xff]);
            assert_eq!(self.notify(), 1);
            let served = u16::from_le_bytes(self.read(USED_RING + 2));
            assert_eq!(served, self.requests);
            assert_eq!(self.read(slot), 2u32.to_le_bytes());
            let [outcome] = self.read(STATUS);
            (outcome, u32::from_le_bytes(self.read(slot + 4)))
        }

        fn is_broken(&self) -> bool {
            self.register(0x70) & u64::from(NEEDS_RESET) != 0
        }
    }

    #[test]
    fn it_says_what_it_is() {
        let mut driver = Driver::new();
        let numbers = [0, 4, 8, 0xc, 0x34, 0x100, 0x104, 0x10c].map(|at| driver.register(at));
        let expected = [0x7472_6976, 2, 2, 0x554d_4551, 256, 16, 0, 254];
        assert_eq!(numbers, expected);
        driver.disk.store(0x14, 1);
        assert_eq!(driver.register(0x10), 1);
        driver.disk.store(0x30, 1);
        assert_eq!((driver.register(0x34), driver.register(0x44)), (0, 0));
        assert!(matches!(driver.disk.load(0, 1), Loaded::Fault));
        let empty = Disk::default();
        assert!(matches!(empty.load(8, 4), Loaded::Value(0)));
    }

    #[test]
    fn sectors_are_read_and_written() {
        let mut driver = Driver::new();
        assert_eq!(driver.request(0, 3, 1024, WRITE), (0, 1025));
        assert_eq!(driver.read(DATA + 511), [3, 4]);
        assert_eq!(driver.register(0x60), 1);
        driver.disk.store(0x64, 1);
        assert!(!driver.disk.interrupt());

        let before = driver.disk.clone();
        driver.write(DATA, &[9; 512]);
        assert_eq!(driver.request(1, 15, 512, 0), (0, 1));
        let last = |disk: &Disk| {
            let mut bytes = [0; 2];
            assert!(disk.read(15 * 512 - 1, &mut bytes));
            bytes
        };
        assert_eq!((last(&before), last(&driver.disk)), ([14, 15], [14, 9]));
        assert!(!driver.disk.read(16 * 512 - 1, &mut [0; 2]));
        assert_eq!(driver.disk.size(), Some(16 * 512));
    }

    #[test]
    fn requests_that_cannot_be_done_fail() {
        let mut driver = Driver::new();
        for (sector, len) in [(16, 512), (15, 1024), (0, 511), (u64::MAX, 512)] {
            assert_eq!(driver.request(0, sector, len, WRITE), (1, 0));
            assert_eq!(driver.request(1, sector, len, 0), (1, 1));
        }
        assert_eq!(driver.request(99, 0, 512, WRITE), (2, 0));
        assert_eq!(driver.request(4, 0, 0, 0), (0, 1));
        assert_eq!(driver.request(8, 0, 20, WRITE), (0, 21));
        assert_eq!(&driver.read::<5>(DATA), b"lemu\0");
        assert!(!driver.is_broken());
    }

    #[test]
    fn how_a_request_is_divided_does_not_matter() {
        let mut driver = Driver::new();
        let parts = [
            (HEADER, 7, 0),
            (HEADER + 7, 9, 0),
            (DATA, 100, WRITE),
            (DATA + 0x800, 412, WRITE),
            (DATA + 100, 513, WRITE),
        ];
        driver.offer(0, 0, 5, &parts);
        assert_eq!(driver.notify(), 1);
        assert_eq!(driver.read(DATA + 99), [5, 6]);
        assert_eq!(driver.read(DATA + 0x800 + 411), [5]);
        assert_eq!(driver.read(DATA + 100 + 511), [6, 0]);
        // Header and data in one part, going through the queue more than once.
        for _ in 0..20 {
            driver.write(HEADER + 16, &[7; 512]);
            driver.offer(6, 1, 1, &[(HEADER, 528, 0), (STATUS, 1, WRITE)]);
            assert_eq!(driver.notify(), 1);
        }
        assert_eq!(driver.request(0, 1, 512, WRITE), (0, 513));
        assert_eq!(driver.read(DATA), [7]);
        assert_eq!(driver.moved, 1024 + 20 * 512 + 512);
    }

    #[test]
    fn several_requests_are_served_in_order() {
        let mut driver = Driver::new();
        driver.write(DATA, &[8; 512]);
        let (header, status) = ((HEADER, 16, 0), (STATUS, 1, WRITE));
        // Both use the same header, so both read.
        driver.offer(0, 0, 1, &[header, (DATA, 512, WRITE), status]);
        driver.offer(3, 0, 2, &[header, (DATA, 512, WRITE), status]);
        // The driver does not want an interrupt.
        driver.write(AVAILABLE, &[1, 0]);
        assert_eq!(driver.notify(), 2);
        assert_eq!(driver.read(DATA), [2]);
        let heads = [4, 12].map(|at| driver.read::<1>(USED_RING + at));
        assert_eq!(heads, [[0], [3]]);
        assert_eq!(driver.register(0x60), 0);
    }

    #[test]
    fn a_driver_that_makes_no_sense_has_to_reset() {
        let (header, status) = ((HEADER, 16, 0), (STATUS, 1, WRITE));
        let outside = (BASE - 1, 512, WRITE);
        let beyond = (BASE + (1 << 20) - 4, u32::MAX, WRITE);
        let backwards = [(HEADER, 16, WRITE), (HEADER, 16, 0), status];
        let cases: [&[_]; 6] = [
            &[header, outside, status],
            &[header, beyond, status],
            &backwards,
            &[(HEADER, 15, 0), status],
            &[header],
            &[(HEADER, 16, 4), status],
        ];
        for parts in cases {
            let mut driver = Driver::new();
            driver.offer(0, 0, 0, parts);
            assert_eq!(driver.notify(), 0);
            assert!(driver.is_broken());
            assert_eq!(driver.register(0x60), 2);
            driver.start(0);
            assert_eq!(driver.request(0, 0, 512, WRITE), (0, 513));
        }
        // A chain that goes in a circle, one that leaves the table, and more
        // requests than there can be.
        type Mistake = fn(&mut Driver);
        let mistakes: [Mistake; 3] = [
            |driver| driver.write(BASE + 14, &[0, 0]),
            |driver| driver.write(BASE + 14, &[8, 0]),
            |driver| driver.write(AVAILABLE + 2, &[9, 0]),
        ];
        for mistake in mistakes {
            let mut driver = Driver::new();
            driver.offer(0, 0, 0, &[header, (DATA, 512, WRITE), status]);
            mistake(&mut driver);
            assert_eq!(driver.notify(), 0);
            assert!(driver.is_broken());
        }
    }

    #[test]
    fn nothing_happens_before_the_driver_is_ready() {
        let mut driver = Driver::new();
        let parts = [(HEADER, 16, 0), (DATA, 512, WRITE), (STATUS, 1, WRITE)];
        driver.offer(0, 0, 0, &parts);
        driver.disk.store(0x70, 11);
        assert_eq!(driver.notify(), 0);
        driver.disk.store(0x70, 15);
        assert_eq!(driver.notify(), 1);
        // Features that were not offered cannot be accepted.
        driver.disk.store(0x70, 0);
        driver.disk.store(0x20, 1);
        driver.disk.store(0x70, 11);
        assert_eq!(driver.register(0x70), 3);
    }
}
