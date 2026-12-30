//! Tells an operating system what the machine has.

use super::{Config, Device};
use crate::device_tree::Tree;

/// The number by which the serial line refers to its clock.
const CLOCK: u32 = 1;

/// The devicetree of a machine.
pub(super) fn device_tree(config: &Config) -> Vec<u8> {
    let uarts = || {
        let is_uart = |device: &&_| matches!(device, (_, _, Device::Uart(_)));
        config.devices.iter().filter(is_uart)
    };
    let mut tree = Tree::default();
    tree.node("", |tree| {
        tree.numbers("#address-cells", &[2]);
        tree.numbers("#size-cells", &[2]);
        tree.texts("compatible", &["linux,dummy-virt"]);
        tree.texts("model", &["lemu,virt"]);
        if let Some((addr, _, _)) = uarts().next() {
            let path = format!("/pl011@{addr:x}");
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
            tree.node("cpu@0", |tree| {
                tree.texts("device_type", &["cpu"]);
                tree.texts("compatible", &["arm,armv8"]);
                // The affinity in MPIDR_EL1.
                tree.numbers("reg", &[0]);
                if config.psci {
                    tree.texts("enable-method", &["psci"]);
                }
            });
        });
        if config.psci {
            tree.node("psci", |tree| {
                tree.texts("compatible", &["arm,psci-1.0", "arm,psci-0.2"]);
                tree.texts("method", &["hvc"]);
            });
        }
        if uarts().next().is_some() {
            tree.node("apb-pclk", |tree| {
                tree.texts("compatible", &["fixed-clock"]);
                tree.numbers("#clock-cells", &[0]);
                // Any will do: sending takes no time, whatever the divisor.
                tree.numbers("clock-frequency", &[24_000_000]);
                tree.numbers("phandle", &[CLOCK]);
            });
        }
        for (addr, size, _) in uarts() {
            tree.node(&format!("pl011@{addr:x}"), |tree| {
                tree.texts("compatible", &["arm,pl011", "arm,primecell"]);
                tree.range(*addr, *size);
                tree.numbers("clocks", &[CLOCK, CLOCK]);
                tree.texts("clock-names", &["uartclk", "apb_pclk"]);
            });
        }
    });
    tree.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_tree::tests::properties;

    #[test]
    fn it_describes_the_machine_that_there_is() {
        let numbers =
            |numbers: &[u32]| -> Vec<u8> { numbers.iter().flat_map(|n| n.to_be_bytes()).collect() };
        let mut config = Config::virt();
        config.ram[0].1 = 5 << 30;
        let found = properties(&device_tree(&config));
        let clock = &found["/apb-pclk/phandle"];
        for (path, value) in [
            ("/memory@40000000/device_type", b"memory\0".to_vec()),
            (
                "/memory@40000000/reg",
                numbers(&[0, 0x4000_0000, 1, 1 << 30]),
            ),
            ("/chosen/stdout-path", b"/pl011@9000000\0".into()),
            ("/cpus/cpu@0/reg", numbers(&[0])),
            ("/cpus/cpu@0/enable-method", b"psci\0".into()),
            ("/psci/compatible", b"arm,psci-1.0\0arm,psci-0.2\0".into()),
            ("/psci/method", b"hvc\0".into()),
            ("/apb-pclk/compatible", b"fixed-clock\0".into()),
            (
                "/pl011@9000000/compatible",
                b"arm,pl011\0arm,primecell\0".into(),
            ),
            ("/pl011@9000000/reg", numbers(&[0, 0x900_0000, 0, 0x1000])),
            ("/pl011@9000000/clocks", [&clock[..], clock].concat()),
        ] {
            assert_eq!(found.get(path), Some(&value), "{path}");
        }
        // Nothing that is not there: an interrupt controller, a timer or a disk.
        let nodes = found.keys().map(|path| path.split('/').nth(1).unwrap());
        let nodes: std::collections::BTreeSet<_> = nodes
            .filter(|name| !name.starts_with(['#', 'c', 'm']))
            .collect();
        assert_eq!(
            nodes.into_iter().collect::<Vec<_>>(),
            ["apb-pclk", "pl011@9000000", "psci"]
        );

        config.devices.clear();
        config.psci = false;
        let found = properties(&device_tree(&config));
        for path in ["/chosen/stdout-path", "/apb-pclk/phandle", "/psci/method"] {
            assert!(!found.contains_key(path), "{path}");
        }
        assert!(!found.contains_key("/cpus/cpu@0/enable-method"));
    }
}
