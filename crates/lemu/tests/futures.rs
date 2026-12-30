//! One past, several futures: the experiment this library exists for.

use lemu::{
    Computer, Stop,
    riscv::{Config, Ebreak, Input, Machine},
};

/// Waits in a loop. The interrupt handler ends the run with its cause.
const WAITING: [u32; 9] = [
    0x0000_0297, // auipc t0, 0
    0x01c2_8293, // addi t0, t0, 28
    0x3052_9073, // csrw mtvec, t0
    0xfff0_0313, // li t1, -1
    0x3043_1073, // csrw mie, t1
    0x3004_6073, // csrsi mstatus, 8
    0x0000_006f, // j .
    0x3420_2573, // handler: csrr a0, mcause
    0x0010_0073, // ebreak
];

#[test]
fn hundreds_of_forks_take_different_interrupts() {
    let image: Vec<u8> = WAITING.iter().flat_map(|i| i.to_le_bytes()).collect();
    let mut machine = Machine::new(Config {
        ebreak: Ebreak::Halt,
        ..Config::default()
    })
    .unwrap();
    assert!(machine.write(0x8000_0000, &image));
    let stop = machine.run_until(100, |m| m.pc() == 0x8000_0018);
    assert_eq!(stop, Stop::Met);

    let past = machine.snapshot();
    let futures: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..300)
            .map(|i| {
                let past = &past;
                scope.spawn(move || {
                    let mut vm = past.fork();
                    vm.run(i);
                    let cause = [3, 7, 11][i as usize % 3];
                    assert!(vm.send(Input::Interrupt { hart: 0, cause }));
                    (cause, vm.run(1000))
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    for (cause, stop) in futures {
        assert_eq!(stop, Stop::Halted(1 << 31 | u64::from(cause)));
    }
    // None of this touched the past.
    assert!(machine == past.fork());
}
