//! ELF executables, 32 and 64 bits, little-endian. Every offset and count
//! comes from the file, so all of them are checked before use.

use std::ops::Range;

const MAGIC: &[u8] = b"\x7fELF";
const FLAG_RVC: u32 = 1;
/// Which numbers are passed in floating point registers; 0 for none.
const FLOAT_ABI: u32 = 6;

/// The machine number of RISC-V.
pub const RISCV: u16 = 243;
/// The machine number of AArch64.
pub const AARCH64: u16 = 183;

/// A loadable part of the program. Memory past `data` is zero.
#[derive(Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    /// Where the bytes go: the physical address.
    pub addr: u64,
    /// Where the program sees them once it translates addresses.
    pub virtual_addr: u64,
    pub data: &'a [u8],
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    /// No type, as for labels in assembly and symbols made by the linker.
    Label,
    Object,
    Function,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol<'a> {
    pub name: &'a str,
    pub addr: u64,
    pub size: u64,
    pub kind: SymbolKind,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Elf<'a> {
    /// Linked for the addresses in the file. Otherwise whoever loads it chooses
    /// where it goes.
    pub is_fixed: bool,
    /// The architecture it is for, such as [`RISCV`].
    pub machine: u16,
    pub is_64_bit: bool,
    /// Architecture-specific flags.
    pub flags: u32,
    /// As in the file, which may be a virtual address.
    pub entry: u64,
    pub segments: Vec<Segment<'a>>,
    /// Virtual addresses of instructions: the executable sections, or the
    /// executable segments when the file has no such section.
    pub code: Vec<Range<u64>>,
    /// Named symbols defined in a section, in file order.
    pub symbols: Vec<Symbol<'a>>,
}

/// Bytes with the widths of one ELF class. Offsets given to its methods are
/// constants inside an entry whose length has been checked.
#[derive(Clone, Copy)]
struct Entry<'a> {
    bytes: &'a [u8],
    wide: bool,
}

impl Entry<'_> {
    fn half(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.bytes[at], self.bytes[at + 1]])
    }

    fn word(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.bytes[at..at + 4].try_into().expect("4 bytes"))
    }

    /// A field that is as wide as an address, given its place in each class.
    fn native(&self, at32: usize, at64: usize) -> u64 {
        if self.wide {
            u64::from_le_bytes(self.bytes[at64..at64 + 8].try_into().expect("8 bytes"))
        } else {
            self.word(at32).into()
        }
    }

    /// The same field where the classes differ only in its place.
    fn placed(&self, at32: usize, at64: usize) -> u32 {
        self.word(if self.wide { at64 } else { at32 })
    }
}

fn slice<'a>(file: &'a [u8], offset: u64, len: u64, what: &str) -> Result<&'a [u8], String> {
    let start = usize::try_from(offset).ok();
    let len = usize::try_from(len).ok();
    start
        .zip(len)
        .and_then(|(start, len)| file.get(start..)?.get(..len))
        .ok_or_else(|| format!("truncated ELF file: {what} extends past the end"))
}

/// Entries of a header table, whose entry size is fixed by the class.
fn table<'a>(
    file: &'a [u8],
    wide: bool,
    offset: u64,
    count: u16,
    (stated, size): (u16, usize),
    what: &str,
) -> Result<impl Iterator<Item = Entry<'a>> + use<'a>, String> {
    let mut bytes: &[u8] = &[];
    if count > 0 {
        if usize::from(stated) != size {
            return Err(format!(
                "malformed ELF file: {what} entries of {stated} bytes"
            ));
        }
        bytes = slice(file, offset, u64::from(count) * size as u64, what)?;
    }
    Ok(bytes
        .chunks_exact(size)
        .map(move |bytes| Entry { bytes, wide }))
}

fn range(addr: u64, size: u64, what: &str) -> Result<Range<u64>, String> {
    let end = addr
        .checked_add(size)
        .ok_or_else(|| format!("malformed ELF file: {what} at {addr:#x} wraps around"))?;
    Ok(addr..end)
}

pub fn is_elf(file: &[u8]) -> bool {
    file.starts_with(MAGIC)
}

impl<'a> Elf<'a> {
    pub fn parse(file: &'a [u8]) -> Result<Self, String> {
        if !is_elf(file) {
            return Err("not an ELF file".into());
        }
        let ident = slice(file, 0, 20, "the header")?;
        if ident[5] != 1 {
            return Err("big-endian ELF files are not supported".into());
        }
        let wide = match ident[4] {
            1 => false,
            2 => true,
            class => return Err(format!("malformed ELF file: class {class}")),
        };
        let header = Entry {
            bytes: slice(file, 0, if wide { 64 } else { 52 }, "the header")?,
            wide,
        };
        let is_fixed = match header.half(16) {
            2 => true,
            3 => false,
            _ => return Err("not a linked program or library".into()),
        };
        // The fields after the flags are 16 bits wide in both classes.
        let flags_at = if wide { 48 } else { 36 };
        let count_at = |index: usize| header.half(flags_at + 4 + 2 * index);

        let mut segments = vec![];
        let mut executable = vec![];
        let programs = table(
            file,
            wide,
            header.native(28, 32),
            count_at(2),
            (count_at(1), if wide { 56 } else { 32 }),
            "program header",
        )?;
        for program in programs {
            let size = program.native(20, 40);
            if program.word(0) != 1 || size == 0 {
                continue;
            }
            let stored = program.native(16, 32);
            if stored > size {
                return Err("malformed ELF file: a segment is larger in the file than \
                     in memory"
                    .into());
            }
            // A machine starts without address translation, so bytes go to
            // their load address. Startup code that relocates data expects
            // exactly that.
            let addr = program.native(12, 24);
            let virtual_addr = program.native(8, 16);
            range(addr, size, "a segment")?;
            let seen = range(virtual_addr, size, "a segment")?;
            segments.push(Segment {
                addr,
                virtual_addr,
                data: slice(file, program.native(4, 8), stored, "a segment")?,
                size,
            });
            if program.placed(24, 4) & 1 != 0 {
                executable.push(seen);
            }
        }
        if segments.is_empty() {
            return Err("the ELF file has nothing to load".into());
        }

        let sections: Vec<_> = table(
            file,
            wide,
            header.native(32, 40),
            count_at(4),
            (count_at(3), if wide { 64 } else { 40 }),
            "section header",
        )?
        .collect();
        let contents = |section: &Entry, what| {
            slice(file, section.native(16, 24), section.native(20, 32), what)
        };
        let mut code = vec![];
        for section in &sections {
            let size = section.native(20, 32);
            // Allocated and executable.
            if section.native(8, 8) & 6 == 6 && size != 0 {
                code.push(range(section.native(12, 16), size, "a section")?);
            }
        }
        if code.is_empty() {
            code = executable;
        }
        code.sort_by_key(|r| (r.start, r.end));

        let mut symbols = vec![];
        // A stripped library still has the names that others link to.
        let table = |kind| sections.iter().find(|s| s.word(4) == kind);
        if let Some(symtab) = table(2).or_else(|| table(11)) {
            let bytes = contents(symtab, "the symbol table")?;
            let strtab = sections
                .get(symtab.placed(24, 40) as usize)
                .ok_or("malformed ELF file: the symbol table has no string table")?;
            let names = contents(strtab, "the string table")?;
            symbols = bytes
                .chunks_exact(if wide { 24 } else { 16 })
                .filter_map(|bytes| named(Entry { bytes, wide }, names))
                .collect();
        }
        Ok(Self {
            is_fixed,
            machine: header.half(18),
            is_64_bit: wide,
            flags: header.word(flags_at),
            entry: header.native(24, 24),
            segments,
            code,
            symbols,
        })
    }

    /// Whether the program passes floating point numbers in registers for them.
    /// One that does not may have such instructions all the same.
    pub fn passes_floats(&self) -> bool {
        self.flags & FLOAT_ABI != 0
    }

    /// Whether the program may have compressed RISC-V instructions.
    pub fn has_compressed(&self) -> bool {
        self.flags & FLAG_RVC != 0
    }
}

/// `None` for symbols that name no place in the program: undefined and
/// absolute ones, sections, files and the `$x` and `$d` mapping symbols.
fn named<'a>(symbol: Entry, names: &'a [u8]) -> Option<Symbol<'a>> {
    let (info, section) = if symbol.wide {
        (symbol.bytes[4], symbol.half(6))
    } else {
        (symbol.bytes[12], symbol.half(14))
    };
    let kind = match info & 0xf {
        0 => SymbolKind::Label,
        1 => SymbolKind::Object,
        2 => SymbolKind::Function,
        _ => return None,
    };
    if section == 0 || section >= 0xff00 {
        return None;
    }
    let name = names.get(symbol.word(0) as usize..)?;
    let name = &name[..name.iter().position(|&b| b == 0)?];
    let name = std::str::from_utf8(name).ok()?;
    (!name.is_empty() && !name.starts_with('$')).then(|| Symbol {
        name,
        addr: symbol.native(4, 8),
        size: symbol.native(8, 16),
        kind,
    })
}
