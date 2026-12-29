//! Memory at the addresses that the program uses, which may be translated.
//!
//! What is written down about the past, and what is looked for there, has
//! physical addresses: the same place can have several others, and they change.

use lemu::{Computer, OnHart};

/// The smallest range that is translated as a whole.
const PAGE: u64 = 4096;
/// The largest range that is looked at, page by page.
const LARGEST: u64 = 1 << 32;

/// The physical address of `size` bytes, if they lie together in memory. `None`
/// also for more than 4 GiB.
pub fn physical<C: Computer>(computer: OnHart<C>, addr: u64, size: u64) -> Option<u64> {
    if size > LARGEST {
        return None;
    }
    let last = addr.checked_add(size.saturating_sub(1))?;
    let start = computer.translate(addr)?;
    let together = |page: u64| {
        let next = page * PAGE;
        computer.translate(next) == start.checked_add(next - addr)
    };
    (addr / PAGE + 1..=last / PAGE)
        .all(together)
        .then_some(start)
}

/// Fills `buf` with what the program would load from `addr`. False if any byte
/// is not memory for it.
pub fn read<C: Computer>(computer: OnHart<C>, addr: u64, buf: &mut [u8]) -> bool {
    read_from(computer, addr, buf, |at| computer.translate(at))
}

/// The same for instructions. Loads may go elsewhere, as those of firmware that
/// looks into the memory of its caller.
pub fn read_code<C: Computer>(computer: OnHart<C>, addr: u64, buf: &mut [u8]) -> bool {
    read_from(computer, addr, buf, |at| Some(computer.page(at)?.addr))
}

fn read_from<C: Computer>(
    computer: OnHart<C>,
    addr: u64,
    buf: &mut [u8],
    place: impl Fn(u64) -> Option<u64>,
) -> bool {
    let mut done = 0;
    while done < buf.len() {
        let at = addr.wrapping_add(done as u64);
        let size = ((PAGE - at % PAGE) as usize).min(buf.len() - done);
        let piece = &mut buf[done..done + size];
        if !place(at).is_some_and(|from| computer.read(from, piece)) {
            return false;
        }
        done += size;
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    use lemu::{
        Config, Machine,
        riscv::{RAM_BASE, Xlen},
    };

    const SATP: u16 = 0x180;
    const MSTATUS: u16 = 0x300;
    const PMPCFG0: u16 = 0x3a0;
    const PMPADDR0: u16 = 0x3b0;

    /// Loads as in supervisor mode, with four pages from `PAGE` on: two that lie
    /// together in memory, one from elsewhere, and none.
    fn translated() -> Machine {
        let mut machine = Machine::new(Config {
            xlen: Xlen::Rv64,
            supervisor: true,
            pmp: 16,
            ..Config::default()
        })
        .unwrap();
        let entry = |page: u64, flags: u64| ((RAM_BASE + page * PAGE) >> 2 | flags).to_le_bytes();
        let table = |page: u64, index: u64| RAM_BASE + page * PAGE + index * 8;
        for page in 4..16 {
            assert!(machine.write(RAM_BASE + page * PAGE, &[page as u8; PAGE as usize]));
        }
        assert!(machine.write(table(1, 0), &entry(2, 1)));
        assert!(machine.write(table(2, 0), &entry(3, 1)));
        for (index, page) in [(1, 8), (2, 9), (3, 5)] {
            assert!(machine.write(table(3, index), &entry(page, 0xc7)));
        }
        assert!(machine.set_control_of(0, PMPADDR0, u64::MAX));
        assert!(machine.set_control_of(0, PMPCFG0, 0x1f));
        assert!(machine.set_control_of(0, SATP, 8 << 60 | (RAM_BASE + PAGE) >> 12));
        assert!(machine.set_control_of(0, MSTATUS, 1 << 17 | 1 << 11));
        machine
    }

    #[test]
    fn reads_follow_the_page_tables() {
        let machine = translated();
        let mut bytes = [0; 4];
        assert!(read(OnHart::next(&machine), 3 * PAGE - 2, &mut bytes));
        assert_eq!(bytes, [9, 9, 5, 5]);
        assert!(!read(OnHart::next(&machine), 4 * PAGE - 2, &mut bytes));
        assert!(!read(OnHart::next(&machine), 0, &mut bytes));
    }

    #[test]
    fn a_range_has_one_place_only_if_its_pages_lie_together() {
        let machine = translated();
        let place = RAM_BASE + 8 * PAGE;
        assert_eq!(
            physical(OnHart::next(&machine), PAGE + 8, 8),
            Some(place + 8)
        );
        assert_eq!(
            physical(OnHart::next(&machine), PAGE, 2 * PAGE),
            Some(place)
        );
        assert_eq!(physical(OnHart::next(&machine), PAGE, 2 * PAGE + 1), None);
        assert_eq!(physical(OnHart::next(&machine), 3 * PAGE, PAGE + 1), None);
        // Without translation every address stands for itself.
        let plain = Machine::new(Config {
            xlen: Xlen::Rv64,
            ..Config::default()
        })
        .unwrap();
        for (addr, size) in [(0, LARGEST), (u64::MAX - 7, 8), (u64::MAX, 1), (5, 0)] {
            assert_eq!(physical(OnHart::next(&plain), addr, size), Some(addr));
        }
        for (addr, size) in [(0, LARGEST + 1), (0, u64::MAX), (u64::MAX - 7, 9)] {
            assert_eq!(physical(OnHart::next(&plain), addr, size), None);
        }
    }
}
