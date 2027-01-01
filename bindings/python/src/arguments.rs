//! What the methods accept beyond plain numbers.

use lemu::{Accesses, Breakpoints, Symbols, Turns, Watch};
use pyo3::{
    exceptions::{PyKeyError, PyOSError, PyOverflowError, PyValueError},
    prelude::*,
};
use std::path::PathBuf;

/// A program, or what one is given, as a path or as the contents of the file.
#[derive(FromPyObject)]
pub enum File {
    Contents(Vec<u8>),
    Path(PathBuf),
}

impl File {
    pub fn read(self) -> PyResult<Vec<u8>> {
        match self {
            Self::Contents(bytes) => Ok(bytes),
            Self::Path(path) => std::fs::read(&path)
                .map_err(|e| PyOSError::new_err(format!("{}: {e}", path.display()))),
        }
    }
}

#[derive(FromPyObject)]
pub enum Address {
    Number(u64),
    Name(String),
}

/// A range of memory; a single address is one byte.
#[derive(FromPyObject)]
pub enum Range {
    Sized(Address, u64),
    Byte(Address),
}

#[derive(FromPyObject)]
pub enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> Default for OneOrMany<T> {
    fn default() -> Self {
        Self::Many(vec![])
    }
}

impl<T> OneOrMany<T> {
    fn into_vec(self) -> Vec<T> {
        match self {
            Self::One(one) => vec![one],
            Self::Many(many) => many,
        }
    }
}

/// The address of a symbol, or of one plus an offset, as in `table+0x10`.
pub fn find(symbols: &Symbols, name: &str) -> PyResult<u64> {
    let plain = |name: &str| symbols.find(name.trim()).map(|symbol| symbol.addr);
    let with_offset = || {
        let (name, offset) = name.rsplit_once('+')?;
        let offset = offset.trim();
        let offset = match offset.strip_prefix("0x") {
            Some(digits) => u64::from_str_radix(digits, 16).ok()?,
            None => offset.parse().ok()?,
        };
        plain(name)?.checked_add(offset)
    };
    plain(name)
        .or_else(with_offset)
        .ok_or_else(|| PyKeyError::new_err(format!("there is no symbol {name}")))
}

impl Address {
    pub fn resolve(self, symbols: &Symbols) -> PyResult<u64> {
        match self {
            Self::Number(number) => Ok(number),
            Self::Name(name) => find(symbols, &name),
        }
    }
}

impl Range {
    pub fn resolve(self, symbols: &Symbols) -> PyResult<(u64, u64)> {
        let (addr, size) = match self {
            Self::Sized(addr, size) => (addr.resolve(symbols)?, size),
            Self::Byte(addr) => (addr.resolve(symbols)?, 1),
        };
        if size == 0 {
            return Err(PyValueError::new_err("a range of memory has a size"));
        }
        Ok((addr, size))
    }
}

/// Size of a number in memory.
pub fn number_size(size: usize) -> PyResult<usize> {
    if (1..=8).contains(&size) {
        Ok(size)
    } else {
        Err(PyValueError::new_err("a number has 1 to 8 bytes"))
    }
}

/// The bytes of a number that may be negative.
pub fn number_bytes(value: i128, size: usize) -> PyResult<Vec<u8>> {
    let bits = 8 * number_size(size)?;
    if value >= 1 << bits || value < -(1 << (bits - 1)) {
        let message = format!("{value} does not fit into {size} bytes");
        return Err(PyOverflowError::new_err(message));
    }
    Ok(value.to_le_bytes()[..size].to_vec())
}

pub fn breakpoints(
    symbols: &Symbols,
    code: OneOrMany<Address>,
    reads: OneOrMany<Range>,
    writes: OneOrMany<Range>,
) -> PyResult<Breakpoints> {
    let mut places = Breakpoints::default();
    for addr in code.into_vec() {
        places.code.insert(addr.resolve(symbols)?);
    }
    for (ranges, accesses) in [(reads, Accesses::Reads), (writes, Accesses::Writes)] {
        for range in ranges.into_vec() {
            let (addr, size) = range.resolve(symbols)?;
            places.watches.push(Watch {
                addr,
                size,
                accesses,
            });
        }
    }
    Ok(places)
}

/// Turns with this mean and seed, or the usual ones.
pub fn turns(harts: u8, mean: Option<u32>, seed: Option<u64>) -> PyResult<Turns> {
    if harts < 2 {
        return Err(PyValueError::new_err("only several harts take turns"));
    }
    let usual = Turns::default();
    let turns = Turns {
        mean: mean.unwrap_or(usual.mean),
        seed: seed.or(usual.seed),
    };
    if turns.mean == 0 {
        return Err(PyValueError::new_err("a turn has at least one step"));
    }
    Ok(turns)
}
