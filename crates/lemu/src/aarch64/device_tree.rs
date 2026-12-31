//! Tells an operating system what the machine has.

use super::{Config, Device, gic, gic3};
use crate::device_tree::Tree;
use std::ops::Range;

// Numbers by which nodes refer to each other.
/// The clock of the serial line.
const CLOCK: u32 = 1;
const GIC: u32 = 2;

/// An interrupt that is there as long as its line is high.
const HIGH: u32 = 4;
/// Where the flags of a PPI have a bit for each processor that has it, if the
/// controller is a GICv2.
const PROCESSORS: u32 = 8;

/// The devicetree of a machine that has its RAM disk at `initrd`.
pub(super) fn device_tree(config: &Config, initrd: Option<&Range<u64>>) -> Vec<u8> {
    let uarts = || {
        let is_uart = |device: &&_| matches!(device, (_, _, Device::Uart(_)));
        config.devices.iter().filter(is_uart)
    };
    let mut devices = config.devices.iter();
    let wires = devices.find_map(|(_, _, device)| Some(device.controller()?.wires()));
    let interrupt = |tree: &mut Tree, addr: u64| {
        let mut wires = wires.unwrap_or_default().iter();
        if let Some(&(spi, _)) = wires.find(|wire| wire.1 == addr) {
            tree.numbers("interrupts", &[0, spi.into(), HIGH]);
        }
    };
    let mut tree = Tree::default();
    tree.node("", |tree| {
        tree.numbers("#address-cells", &[2]);
        tree.numbers("#size-cells", &[2]);
        tree.texts("compatible", &["linux,dummy-virt"]);
        tree.texts("model", &["lemu,virt"]);
        if wires.is_some() {
            tree.numbers("interrupt-parent", &[GIC]);
        }
        let console = uarts().next();
        let arguments = config.arguments.as_deref();
        if console.is_some() || arguments.is_some() || initrd.is_some() {
            tree.node("chosen", |tree| {
                if let Some((addr, _, _)) = console {
                    tree.texts("stdout-path", &[&format!("/pl011@{addr:x}")]);
                }
                if let Some(arguments) = arguments {
                    tree.texts("bootargs", &[arguments]);
                }
                if let Some(initrd) = initrd {
                    tree.property("linux,initrd-start", &initrd.start.to_be_bytes());
                    tree.property("linux,initrd-end", &initrd.end.to_be_bytes());
                }
            });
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
            for hart in 0..config.harts {
                tree.node(&format!("cpu@{hart}"), |tree| {
                    tree.texts("device_type", &["cpu"]);
                    tree.texts("compatible", &["arm,armv8"]);
                    // The affinity in MPIDR_EL1.
                    tree.numbers("reg", &[hart.into()]);
                    if config.psci {
                        tree.texts("enable-method", &["psci"]);
                    }
                });
            }
        });
        if config.psci {
            tree.node("psci", |tree| {
                tree.texts("compatible", &["arm,psci-1.0", "arm,psci-0.2"]);
                tree.texts("method", &["hvc"]);
            });
        }
        if wires.is_some() {
            tree.node("timer", |tree| {
                tree.texts("compatible", &["arm,armv8-timer"]);
                // For the secure, physical and virtual timer and that of EL2, in this
                // order. The machine has the second and the third.
                let ppis = [13, 14, 11, 10];
                let is_gic3 = |device: &(u64, u64, Device)| matches!(device.2, Device::Gic3(_));
                let processors = match config.devices.iter().any(is_gic3) {
                    true => 0,
                    false => (1 << config.harts) - 1,
                };
                let ppis = ppis.map(|ppi| [1, ppi, processors << PROCESSORS | HIGH]);
                tree.numbers("interrupts", &ppis.concat());
                tree.property("always-on", &[]);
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
        for &(addr, size, ref device) in &config.devices {
            match device {
                Device::External => {}
                Device::Uart(_) => tree.node(&format!("pl011@{addr:x}"), |tree| {
                    tree.texts("compatible", &["arm,pl011", "arm,primecell"]);
                    tree.range(addr, size);
                    interrupt(tree, addr);
                    tree.numbers("clocks", &[CLOCK, CLOCK]);
                    tree.texts("clock-names", &["uartclk", "apb_pclk"]);
                }),
                Device::Gic(_) => tree.node(&format!("intc@{addr:x}"), |tree| {
                    tree.texts("compatible", &["arm,cortex-a15-gic"]);
                    let interface = addr + gic::INTERFACE;
                    tree.ranges(&[
                        (addr, gic::DISTRIBUTOR_END),
                        (interface, gic::SIZE - gic::INTERFACE),
                    ]);
                    tree.numbers("#interrupt-cells", &[3]);
                    tree.numbers("#address-cells", &[0]);
                    tree.property("interrupt-controller", &[]);
                    tree.numbers("phandle", &[GIC]);
                }),
                Device::Gic3(_) => tree.node(&format!("intc@{addr:x}"), |tree| {
                    tree.texts("compatible", &["arm,gic-v3"]);
                    let cores = u64::from(config.harts);
                    tree.ranges(&[
                        (addr, gic3::DISTRIBUTOR_END),
                        (
                            addr + gic3::REDISTRIBUTORS,
                            cores * gic3::REDISTRIBUTOR_SIZE,
                        ),
                    ]);
                    tree.numbers("#redistributor-regions", &[1]);
                    tree.numbers("#interrupt-cells", &[3]);
                    tree.numbers("#address-cells", &[0]);
                    tree.property("interrupt-controller", &[]);
                    tree.numbers("phandle", &[GIC]);
                }),
                Device::Disk(_) => tree.node(&format!("virtio_mmio@{addr:x}"), |tree| {
                    tree.texts("compatible", &["virtio,mmio"]);
                    tree.range(addr, size);
                    interrupt(tree, addr);
                    tree.property("dma-coherent", &[]);
                }),
            }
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
        let found = properties(&device_tree(&config, None));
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
            ("/pl011@9000000/interrupts", numbers(&[0, 1, 4])),
            ("/interrupt-parent", found["/intc@8000000/phandle"].clone()),
            ("/intc@8000000/compatible", b"arm,cortex-a15-gic\0".to_vec()),
            (
                "/intc@8000000/reg",
                numbers(&[0, 0x800_0000, 0, 0x1000, 0, 0x801_0000, 0, 0x2000]),
            ),
            ("/intc@8000000/interrupt-controller", vec![]),
            ("/timer/compatible", b"arm,armv8-timer\0".into()),
            (
                "/timer/interrupts",
                numbers(&[1, 13, 0x104, 1, 14, 0x104, 1, 11, 0x104, 1, 10, 0x104]),
            ),
            (
                "/virtio_mmio@a000200/reg",
                numbers(&[0, 0xa00_0200, 0, 0x200]),
            ),
            ("/virtio_mmio@a000200/interrupts", numbers(&[0, 17, 4])),
        ] {
            assert_eq!(found.get(path), Some(&value), "{path}");
        }
        assert!(!found.contains_key("/cpus/cpu@1/reg"));
        let places = found.keys().filter(|path| path.starts_with("/virtio_mmio"));
        let places = places.filter(|path| path.ends_with("/reg"));
        assert_eq!(places.count(), 8);

        config.harts = 3;
        let found = properties(&device_tree(&config, None));
        for (hart, there) in [(0, true), (1, true), (2, true), (3, false)] {
            let reg = found.get(&format!("/cpus/cpu@{hart}/reg"));
            assert_eq!(reg, there.then(|| numbers(&[hart])).as_ref());
        }
        assert_eq!(found["/cpus/cpu@2/enable-method"], b"psci\0");
        assert_eq!(found["/timer/interrupts"][8..12], numbers(&[0x704]));

        config.devices.clear();
        config.psci = false;
        let found = properties(&device_tree(&config, None));
        for path in [
            "/chosen/stdout-path",
            "/apb-pclk/phandle",
            "/psci/method",
            "/interrupt-parent",
            "/timer/interrupts",
        ] {
            assert!(!found.contains_key(path), "{path}");
        }
        assert!(!found.contains_key("/cpus/cpu@0/enable-method"));
    }

    /// By `Documentation/devicetree/bindings/interrupt-controller/arm,gic-v3.yaml` of
    /// Linux, the flags of a PPI have no processors, and one region can have all
    /// redistributors.
    #[test]
    fn it_describes_a_gicv3() {
        let numbers =
            |numbers: &[u32]| -> Vec<u8> { numbers.iter().flat_map(|n| n.to_be_bytes()).collect() };
        for (harts, redistributors) in [(1, 0x2_0000), (3, 0x6_0000)] {
            let gicv3 = Config {
                harts,
                ..Config::virt_gicv3()
            };
            let mut found = properties(&device_tree(&gicv3, None));
            for (path, value) in [
                ("/intc@8000000/compatible", b"arm,gic-v3\0".to_vec()),
                (
                    "/intc@8000000/reg",
                    numbers(&[0, 0x800_0000, 0, 0x1_0000, 0, 0x80a_0000, 0, redistributors]),
                ),
                ("/intc@8000000/#redistributor-regions", numbers(&[1])),
                (
                    "/timer/interrupts",
                    numbers(&[1, 13, 4, 1, 14, 4, 1, 11, 4, 1, 10, 4]),
                ),
            ] {
                assert_eq!(found.remove(path), Some(value), "{path}");
            }
            // Everything else is as with a GICv2.
            let gicv2 = Config {
                harts,
                ..Config::virt()
            };
            let mut others = properties(&device_tree(&gicv2, None));
            for path in [
                "/intc@8000000/compatible",
                "/intc@8000000/reg",
                "/timer/interrupts",
            ] {
                others.remove(path);
            }
            assert_eq!(found, others);
        }
    }

    #[test]
    fn it_tells_of_a_command_line_and_a_ram_disk() {
        let start = 0x4_4000_0000_u64.to_be_bytes().to_vec();
        let end = 0x4_4000_0003_u64.to_be_bytes().to_vec();
        let mut virt = Config::virt();
        virt.arguments = Some("console=ttyAMA0 a=\"b c\"".into());
        let mut bare = Config::default();
        bare.arguments.clone_from(&virt.arguments);
        for (config, properties_there) in [(&virt, 4), (&bare, 3)] {
            let initrd = 0x4_4000_0000..0x4_4000_0003;
            let found = properties(&device_tree(config, Some(&initrd)));
            let text = b"console=ttyAMA0 a=\"b c\"\0";
            assert_eq!(found["/chosen/bootargs"], text);
            assert_eq!(found["/chosen/linux,initrd-start"], start);
            assert_eq!(found["/chosen/linux,initrd-end"], end);
            let chosen = found.keys().filter(|path| path.starts_with("/chosen/"));
            assert_eq!(chosen.count(), properties_there);
        }
        for config in [Config::virt(), Config::default()] {
            let found = properties(&device_tree(&config, None));
            for path in ["bootargs", "linux,initrd-start", "linux,initrd-end"] {
                assert!(!found.contains_key(&format!("/chosen/{path}")), "{path}");
            }
        }
    }
}
