//! Memory at the addresses that the program uses, which may be translated.
//!
//! What is written down about the past, and what is looked for there, has
//! physical addresses: the same place can have several others, and they change.

use rvbranch::Computer;

/// The smallest range that is translated as a whole.
const PAGE: u64 = 4096;

/// The physical address of `size` bytes, if they lie together in memory.
pub fn physical<C: Computer>(computer: &C, addr: u64, size: u64) -> Option<u64> {
    let start = computer.translate(addr)?;
    let mut next = (addr / PAGE + 1) * PAGE;
    while next < addr.checked_add(size)? {
        if computer.translate(next)? != start + (next - addr) {
            return None;
        }
        next += PAGE;
    }
    Some(start)
}

/// Fills `buf` with what the program would load from `addr`. False if any byte
/// is not memory for it.
pub fn read<C: Computer>(computer: &C, addr: u64, buf: &mut [u8]) -> bool {
    let mut done = 0;
    while done < buf.len() {
        let at = addr.wrapping_add(done as u64);
        let size = ((PAGE - at % PAGE) as usize).min(buf.len() - done);
        let piece = &mut buf[done..done + size];
        if !computer
            .translate(at)
            .is_some_and(|from| computer.read(from, piece))
        {
            return false;
        }
        done += size;
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    use rvbranch::{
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
        assert!(machine.set_csr(PMPADDR0, u64::MAX));
        assert!(machine.set_csr(PMPCFG0, 0x1f));
        assert!(machine.set_csr(SATP, 8 << 60 | (RAM_BASE + PAGE) >> 12));
        assert!(machine.set_csr(MSTATUS, 1 << 17 | 1 << 11));
        machine
    }

    #[test]
    fn reads_follow_the_page_tables() {
        let machine = translated();
        let mut bytes = [0; 4];
        assert!(read(&machine, 3 * PAGE - 2, &mut bytes));
        assert_eq!(bytes, [9, 9, 5, 5]);
        assert!(!read(&machine, 4 * PAGE - 2, &mut bytes));
        assert!(!read(&machine, 0, &mut bytes));
    }

    #[test]
    fn a_range_has_one_place_only_if_its_pages_lie_together() {
        let machine = translated();
        let place = RAM_BASE + 8 * PAGE;
        assert_eq!(physical(&machine, PAGE + 8, 8), Some(place + 8));
        assert_eq!(physical(&machine, PAGE, 2 * PAGE), Some(place));
        assert_eq!(physical(&machine, PAGE, 2 * PAGE + 1), None);
        assert_eq!(physical(&machine, 3 * PAGE, PAGE + 1), None);
    }
}
