//! Tells an operating system what the machine has: a flattened devicetree by
//! the Devicetree Specification, version 17 of the format.

use super::{Config, Device, Xlen};

const MAGIC: u32 = 0xd00d_feed;
const VERSION: u32 = 17;
const OLDEST_COMPATIBLE: u32 = 16;
const HEADER: usize = 40;

const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROPERTY: u32 = 3;
const END: u32 = 9;

/// Numbers by which nodes refer to each other. Those for the interrupts of each
/// hart are in [`hart_interrupts`].
const PLIC: u32 = 2;
const FINISHER: u32 = 3;

fn hart_interrupts(hart: u8) -> u32 {
    match hart {
        0 => 1,
        _ => FINISHER + u32::from(hart),
    }
}

/// Two interrupts of each hart, for a device that raises them.
fn interrupts_of_harts(harts: u8, numbers: [u32; 2]) -> Vec<u32> {
    let of_hart = |hart| numbers.map(|number| [hart_interrupts(hart), number]);
    (0..harts).flat_map(of_hart).flatten().collect()
}

#[derive(Default)]
struct Tree {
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

    fn node(&mut self, name: &str, contents: impl FnOnce(&mut Self)) {
        self.number(BEGIN_NODE);
        self.bytes(&[name.as_bytes(), &[0]].concat());
        contents(self);
        self.number(END_NODE);
    }

    fn property(&mut self, name: &str, value: &[u8]) {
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

    fn numbers(&mut self, name: &str, numbers: &[u32]) {
        let bytes: Vec<u8> = numbers.iter().flat_map(|n| n.to_be_bytes()).collect();
        self.property(name, &bytes);
    }

    fn texts(&mut self, name: &str, texts: &[&str]) {
        let bytes: Vec<u8> = texts
            .iter()
            .flat_map(|text| text.bytes().chain([0]))
            .collect();
        self.property(name, &bytes);
    }

    /// Address and size, two numbers each.
    fn range(&mut self, addr: u64, size: u64) {
        let halves = |n: u64| [(n >> 32) as u32, n as u32];
        self.numbers("reg", &[halves(addr), halves(size)].concat());
    }

    fn finish(mut self) -> Vec<u8> {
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

/// The names of the instruction set extensions, the single letters first.
fn extensions(config: &Config) -> Vec<&'static str> {
    let mut names = vec!["i", "m", "a"];
    if config.float {
        names.extend(["f", "d"]);
    }
    if config.compressed {
        names.push("c");
    }
    names.extend(["zicntr", "zicsr", "zifencei"]);
    if config.supervisor {
        names.extend(["sstc", "svadu"]);
    }
    names
}

fn hart(tree: &mut Tree, config: &Config, number: u8) {
    let (base, paging) = match config.xlen {
        Xlen::Rv32 => ("rv32i", "riscv,sv32"),
        Xlen::Rv64 => ("rv64i", "riscv,sv39"),
    };
    let extensions = extensions(config);
    let mut isa = base[..4].to_owned();
    for name in &extensions {
        if name.len() > 1 {
            isa.push('_');
        }
        isa.push_str(name);
    }
    tree.texts("device_type", &["cpu"]);
    tree.numbers("reg", &[number.into()]);
    tree.texts("status", &["okay"]);
    tree.texts("compatible", &["riscv"]);
    // The one text is the older form of the other two properties.
    tree.texts("riscv,isa", &[&isa]);
    tree.texts("riscv,isa-base", &[base]);
    tree.texts("riscv,isa-extensions", &extensions);
    if config.supervisor {
        tree.texts("mmu-type", &[paging]);
    }
    tree.node("interrupt-controller", |tree| {
        tree.numbers("#interrupt-cells", &[1]);
        tree.property("interrupt-controller", &[]);
        tree.texts("compatible", &["riscv,cpu-intc"]);
        tree.numbers("phandle", &[hart_interrupts(number)]);
    });
}

/// Given the number of harts.
type Properties = fn(&mut Tree, u8);

/// What a device is called here, and its properties besides the address. `None`
/// if operating systems have no driver for it.
fn describe(device: &Device) -> Option<(&'static str, Properties)> {
    Some(match device {
        Device::Clint(_) => ("clint", |tree, harts| {
            tree.texts("compatible", &["sifive,clint0", "riscv,clint0"]);
            let interrupts = interrupts_of_harts(harts, [3, 7]);
            tree.numbers("interrupts-extended", &interrupts);
        }),
        Device::Plic(_) => ("interrupt-controller", |tree, harts| {
            tree.texts("compatible", &["sifive,plic-1.0.0", "riscv,plic0"]);
            tree.numbers("#address-cells", &[0]);
            tree.numbers("#interrupt-cells", &[1]);
            tree.property("interrupt-controller", &[]);
            let interrupts = interrupts_of_harts(harts, [11, 9]);
            tree.numbers("interrupts-extended", &interrupts);
            tree.numbers("riscv,ndev", &[super::plic::SOURCES as u32 - 1]);
            tree.numbers("phandle", &[PLIC]);
        }),
        Device::Uart(_) => ("serial", |tree, _| {
            tree.texts("compatible", &["ns16550a"]);
            // Any will do: sending takes no time, whatever the divisor.
            tree.numbers("clock-frequency", &[3_686_400]);
        }),
        Device::Disk(_) => ("virtio_mmio", |tree, _| {
            tree.texts("compatible", &["virtio,mmio"]);
        }),
        Device::Finisher => ("test", |tree, _| {
            tree.texts("compatible", &["sifive,test1", "sifive,test0", "syscon"]);
            tree.numbers("phandle", &[FINISHER]);
        }),
        _ => return None,
    })
}

/// The devicetree of a machine.
pub(super) fn device_tree(config: &Config) -> Vec<u8> {
    let mut tree = Tree::default();
    let wires = config
        .devices
        .iter()
        .find_map(|(_, _, device)| match device {
            Device::Plic(plic) => Some(&plic.wires[..]),
            _ => None,
        });
    let wires = wires.unwrap_or_default();
    tree.node("", |tree| {
        tree.numbers("#address-cells", &[2]);
        tree.numbers("#size-cells", &[2]);
        tree.texts("compatible", &["riscv-virtio"]);
        tree.texts("model", &["lemu,virt"]);
        let has = |wanted: fn(&Device) -> bool| {
            let mut devices = config.devices.iter();
            devices.find(|(_, _, device)| wanted(device))
        };
        if let Some((addr, _, _)) = has(|device| matches!(device, Device::Uart(_))) {
            let path = format!("/soc/serial@{addr:x}");
            tree.node("chosen", |tree| tree.texts("stdout-path", &[&path]));
        }
        for &(addr, size) in &config.ram {
            tree.node(&format!("memory@{addr:x}"), |tree| {
                tree.texts("device_type", &["memory"]);
                tree.range(addr, size);
            });
        }
        tree.node("cpus", |tree| {
            tree.numbers("#address-cells", &[1]);
            tree.numbers("#size-cells", &[0]);
            tree.numbers("timebase-frequency", &[super::device::TICKS_PER_SECOND]);
            for number in 0..config.harts {
                tree.node(&format!("cpu@{number}"), |tree| hart(tree, config, number));
            }
        });
        if has(|device| matches!(device, Device::Finisher)).is_some() {
            tree.node("poweroff", |tree| {
                tree.texts("compatible", &["syscon-poweroff"]);
                tree.numbers("regmap", &[FINISHER]);
                tree.numbers("offset", &[0]);
                tree.numbers("value", &[0x5555]);
            });
        }
        tree.node("soc", |tree| {
            tree.numbers("#address-cells", &[2]);
            tree.numbers("#size-cells", &[2]);
            tree.texts("compatible", &["simple-bus"]);
            tree.property("ranges", &[]);
            for (addr, size, device) in &config.devices {
                let Some((name, contents)) = describe(device) else {
                    continue;
                };
                tree.node(&format!("{name}@{addr:x}"), |tree| {
                    tree.range(*addr, *size);
                    contents(tree, config.harts);
                    if let Some((source, _)) = wires.iter().find(|wire| wire.1 == *addr) {
                        tree.numbers("interrupt-parent", &[PLIC]);
                        tree.numbers("interrupts", &[u32::from(*source)]);
                    }
                });
            }
        });
    });
    tree.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Reads a tree by the specification: every property by its path.
    fn properties(tree: &[u8]) -> BTreeMap<String, Vec<u8>> {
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

    #[test]
    fn it_describes_the_machine_that_there_is() {
        let numbers =
            |numbers: &[u32]| -> Vec<u8> { numbers.iter().flat_map(|n| n.to_be_bytes()).collect() };
        let mut config = Config::virt();
        config.ram[0].1 = 5 << 30;
        let found = properties(&device_tree(&config));
        for (path, value) in [
            (
                "/memory@80000000/reg",
                numbers(&[0, 0x8000_0000, 1, 1 << 30]),
            ),
            ("/chosen/stdout-path", b"/soc/serial@10000000\0".into()),
            ("/cpus/timebase-frequency", numbers(&[10_000_000])),
            ("/cpus/cpu@0/mmu-type", b"riscv,sv39\0".into()),
            ("/soc/serial@10000000/interrupts", numbers(&[10])),
            ("/soc/serial@10000000/interrupt-parent", numbers(&[PLIC])),
            (
                "/soc/interrupt-controller@c000000/phandle",
                numbers(&[PLIC]),
            ),
            ("/soc/virtio_mmio@10001000/interrupts", numbers(&[1])),
            (
                "/soc/virtio_mmio@10001000/reg",
                numbers(&[0, 0x1000_1000, 0, 0x1000]),
            ),
        ] {
            assert_eq!(found.get(path), Some(&value), "{path}");
        }
        assert!(!found.contains_key("/soc/clint@2000000/interrupts"));

        config.harts = 3;
        let found = properties(&device_tree(&config));
        for hart in 0..3 {
            let own = |name: &str| &found[&format!("/cpus/cpu@{hart}/{name}")];
            assert_eq!(own("reg"), &numbers(&[hart]));
            // Machine mode first, by which drivers count the contexts.
            let handle = own("interrupt-controller/phandle");
            let lines = &found["/soc/interrupt-controller@c000000/interrupts-extended"];
            let lines = &lines[hart as usize * 16..][..16];
            let expected = [&handle[..], &numbers(&[11]), handle, &numbers(&[9])];
            assert_eq!(lines, expected.concat());
        }
        let handles = found.iter().filter(|(path, _)| path.ends_with("/phandle"));
        let handles: std::collections::BTreeSet<_> = handles.map(|(_, handle)| handle).collect();
        assert_eq!(handles.len(), 5);
        assert!(!found.contains_key("/cpus/cpu@3/reg"));

        let small = Config {
            device_tree: true,
            ..Config::default()
        };
        let found = properties(&device_tree(&small));
        let isa = &found["/cpus/cpu@0/riscv,isa"];
        assert_eq!(isa, b"rv32imac_zicntr_zicsr_zifencei\0");
        assert!(!found.contains_key("/cpus/cpu@0/mmu-type"));
        assert!(!found.contains_key("/chosen/stdout-path"));
    }
}
