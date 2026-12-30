//! Writes a flattened devicetree by the Devicetree Specification, version 17 of
//! the format.

const MAGIC: u32 = 0xd00d_feed;
const VERSION: u32 = 17;
const OLDEST_COMPATIBLE: u32 = 16;
const HEADER: usize = 40;

const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROPERTY: u32 = 3;
const END: u32 = 9;

/// A tree that is being written.
#[derive(Default)]
pub(crate) struct Tree {
    structure: Vec<u8>,
    names: Vec<u8>,
}

impl Tree {
    fn number(&mut self, number: u32) {
        self.structure.extend(number.to_be_bytes());
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.structure.extend(bytes);
        let padded = self.structure.len().next_multiple_of(4);
        self.structure.resize(padded, 0);
    }

    pub fn node(&mut self, name: &str, contents: impl FnOnce(&mut Self)) {
        self.number(BEGIN_NODE);
        self.bytes(&[name.as_bytes(), &[0]].concat());
        contents(self);
        self.number(END_NODE);
    }

    pub fn property(&mut self, name: &str, value: &[u8]) {
        let name = [name.as_bytes(), &[0]].concat();
        // A name may be found at the end of another.
        let known = self.names.windows(name.len()).position(|at| at == name);
        let offset = known.unwrap_or_else(|| {
            self.names.extend(&name);
            self.names.len() - name.len()
        });
        self.number(PROPERTY);
        self.number(value.len() as u32);
        self.number(offset as u32);
        self.bytes(value);
    }

    pub fn numbers(&mut self, name: &str, numbers: &[u32]) {
        let bytes: Vec<u8> = numbers.iter().flat_map(|n| n.to_be_bytes()).collect();
        self.property(name, &bytes);
    }

    pub fn texts(&mut self, name: &str, texts: &[&str]) {
        let bytes: Vec<u8> = texts
            .iter()
            .flat_map(|text| text.bytes().chain([0]))
            .collect();
        self.property(name, &bytes);
    }

    /// Address and size, two numbers each.
    pub fn range(&mut self, addr: u64, size: u64) {
        self.ranges(&[(addr, size)]);
    }

    /// The same for several places that belong together.
    pub fn ranges(&mut self, ranges: &[(u64, u64)]) {
        let numbers = ranges.iter().flat_map(|&(addr, size)| [addr, size]);
        let halves = numbers.flat_map(|n| [(n >> 32) as u32, n as u32]);
        self.numbers("reg", &halves.collect::<Vec<_>>());
    }

    pub fn finish(mut self) -> Vec<u8> {
        self.number(END);
        // After the header comes an empty list of reserved memory.
        let structure = HEADER + 16;
        let names = structure + self.structure.len();
        let header = [
            MAGIC,
            (names + self.names.len()) as u32,
            structure as u32,
            names as u32,
            HEADER as u32,
            VERSION,
            OLDEST_COMPATIBLE,
            0, // the hart that starts
            self.names.len() as u32,
            self.structure.len() as u32,
        ];
        let mut out: Vec<u8> = header.iter().flat_map(|n| n.to_be_bytes()).collect();
        out.resize(structure, 0);
        out.extend(self.structure);
        out.extend(self.names);
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Reads a tree by the specification: every property by its path.
    pub fn properties(tree: &[u8]) -> BTreeMap<String, Vec<u8>> {
        let word = |at: usize| u32::from_be_bytes(tree[at..at + 4].try_into().unwrap());
        let text = |at: usize| {
            let len = tree[at..].iter().position(|&byte| byte == 0).unwrap();
            std::str::from_utf8(&tree[at..at + len]).unwrap()
        };
        assert_eq!((word(0), word(4) as usize), (MAGIC, tree.len()));
        let (mut at, names) = (word(8) as usize, word(12) as usize);
        assert_eq!(at + word(36) as usize, names);
        assert_eq!(names + word(32) as usize, tree.len());
        let mut path = vec![];
        let mut found = BTreeMap::new();
        loop {
            let token = word(at);
            at += 4;
            match token {
                BEGIN_NODE => {
                    path.push(text(at));
                    at += (text(at).len() + 1).next_multiple_of(4);
                }
                END_NODE => assert!(path.pop().is_some()),
                PROPERTY => {
                    let len = word(at) as usize;
                    let name = text(names + word(at + 4) as usize);
                    let value = tree[at + 8..at + 8 + len].to_vec();
                    let place = format!("{}/{name}", path.join("/"));
                    assert!(found.insert(place, value).is_none(), "{name} twice");
                    at += 8 + len.next_multiple_of(4);
                }
                END => break,
                other => panic!("token {other} at {at:#x}"),
            }
        }
        assert!(path.is_empty() && at == names);
        found
    }
}
