//! ELF32 little-endian RISC-V executables. Every offset and count comes from
//! the file, so all of them are checked before use.

use std::ops::Range;

const MAGIC: &[u8] = b"\x7fELF";
const FLAG_RVC: u32 = 1;

/// A loadable part of the program. Memory past `data` is zero.
#[derive(Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    pub addr: u32,
    pub data: &'a [u8],
    pub size: u32,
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
    pub addr: u32,
    pub size: u32,
    pub kind: SymbolKind,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Elf<'a> {
    pub entry: u32,
    pub segments: Vec<Segment<'a>>,
    /// Address ranges holding instructions: the executable sections, or the
    /// executable segments when the file has no such section.
    pub code: Vec<Range<u32>>,
    /// Named symbols defined in a section, in file order.
    pub symbols: Vec<Symbol<'a>>,
}

fn half(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn slice<'a>(file: &'a [u8], offset: u32, len: usize, what: &str) -> Result<&'a [u8], String> {
    file.get(offset as usize..)
        .and_then(|rest| rest.get(..len))
        .ok_or_else(|| format!("truncated ELF file: {what} extends past the end"))
}

/// Entries of a header table whose entry size is fixed by ELF32.
fn table<'a>(
    file: &'a [u8],
    offset: u32,
    count: u16,
    entry: (u16, usize),
    what: &str,
) -> Result<std::slice::ChunksExact<'a, u8>, String> {
    if count == 0 {
        return Ok([].chunks_exact(entry.1));
    }
    if usize::from(entry.0) != entry.1 {
        return Err(format!(
            "malformed ELF file: {what} entries of {} bytes",
            entry.0
        ));
    }
    let bytes = slice(file, offset, usize::from(count) * entry.1, what)?;
    Ok(bytes.chunks_exact(entry.1))
}

fn range(addr: u32, size: u32, what: &str) -> Result<Range<u32>, String> {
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
        match half(ident, 18) {
            243 => {}
            other => return Err(format!("not a RISC-V program (ELF machine {other})")),
        }
        if ident[4] != 1 {
            return Err("64-bit RISC-V programs (ELF64) are not supported yet, only RV32".into());
        }
        let header = slice(file, 0, 52, "the header")?;
        if half(header, 16) != 2 {
            return Err("not a linked executable; object files and shared or \
                 position-independent files cannot be run"
                .into());
        }
        if word(header, 36) & FLAG_RVC != 0 {
            return Err("compressed instructions (RVC) are not supported; \
                 build for rv32im without the C extension"
                .into());
        }

        let mut segments = vec![];
        let mut executable = vec![];
        let entry = (half(header, 42), 32);
        for program in table(
            file,
            word(header, 28),
            half(header, 44),
            entry,
            "program header",
        )? {
            let (kind, size) = (word(program, 0), word(program, 20));
            if kind != 1 || size == 0 {
                continue;
            }
            let stored = word(program, 16);
            if stored > size {
                return Err("malformed ELF file: a segment is larger in the file than \
                     in memory"
                    .into());
            }
            // Without address translation, bytes go to their load address.
            // Startup code that relocates data expects exactly that.
            let addr = word(program, 12);
            range(addr, size, "a segment")?;
            segments.push(Segment {
                addr,
                data: slice(file, word(program, 4), stored as usize, "a segment")?,
                size,
            });
            if word(program, 24) & 1 != 0 {
                executable.push(range(word(program, 8), size, "a segment")?);
            }
        }
        if segments.is_empty() {
            return Err("the ELF file has nothing to load".into());
        }

        let entry = (half(header, 46), 40);
        let sections: Vec<_> = table(
            file,
            word(header, 32),
            half(header, 48),
            entry,
            "section header",
        )?
        .collect();
        let mut code = vec![];
        for section in &sections {
            // Allocated and executable.
            if word(section, 8) & 6 == 6 && word(section, 20) != 0 {
                code.push(range(word(section, 12), word(section, 20), "a section")?);
            }
        }
        if code.is_empty() {
            code = executable;
        }
        code.sort_by_key(|r| (r.start, r.end));

        let mut symbols = vec![];
        if let Some(symtab) = sections.iter().find(|s| word(s, 4) == 2) {
            let bytes = slice(
                file,
                word(symtab, 16),
                word(symtab, 20) as usize,
                "the symbol table",
            )?;
            let strtab = sections
                .get(word(symtab, 24) as usize)
                .ok_or("malformed ELF file: the symbol table has no string table")?;
            let names = slice(
                file,
                word(strtab, 16),
                word(strtab, 20) as usize,
                "the string table",
            )?;
            symbols = bytes
                .chunks_exact(16)
                .filter_map(|symbol| named(symbol, names))
                .collect();
        }
        Ok(Self {
            entry: word(header, 24),
            segments,
            code,
            symbols,
        })
    }
}

/// `None` for symbols that name no place in the program: undefined and
/// absolute ones, sections, files and the `$x` and `$d` mapping symbols.
fn named<'a>(symbol: &[u8], names: &'a [u8]) -> Option<Symbol<'a>> {
    let section = half(symbol, 14);
    let kind = match symbol[12] & 0xf {
        0 => SymbolKind::Label,
        1 => SymbolKind::Object,
        2 => SymbolKind::Function,
        _ => return None,
    };
    if section == 0 || section >= 0xff00 {
        return None;
    }
    let name = names.get(word(symbol, 0) as usize..)?;
    let name = &name[..name.iter().position(|&b| b == 0)?];
    let name = std::str::from_utf8(name).ok()?;
    (!name.is_empty() && !name.starts_with('$')).then(|| Symbol {
        name,
        addr: word(symbol, 4),
        size: word(symbol, 8),
        kind,
    })
}
