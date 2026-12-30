//! Programs that come with Studio.

use super::demo;

pub struct Example {
    pub title: &'static str,
    pub about: &'static str,
    /// File name, for those who look for the source in `demo/`.
    pub name: &'static str,
    pub file: &'static [u8],
    pub disk: Option<&'static [u8]>,
    /// Name of the [`Board`](lemu::riscv::Board) it runs on.
    pub board: &'static str,
    /// Numbers it will ask for.
    pub answers: fn() -> Vec<u64>,
}

pub const EXAMPLES: &[Example] = &[
    Example {
        title: "Breakout",
        about: "A ball, a paddle and a wall of bricks. Run it, click its screen, and play with the \
                arrow keys. If you miss, go back and try again from there.",
        name: "breakout.elf",
        file: include_bytes!("../../demo/breakout.elf"),
        disk: None,
        board: "nemu",
        answers: Vec::new,
    },
    Example {
        title: "Calculator",
        about: "It waits for you to type something like 2 * (3 + 4) into its console. Every \
                parenthesis is another level of calls.",
        name: "calculator.elf",
        file: include_bytes!("../../demo/calculator.elf"),
        disk: None,
        board: "nemu",
        answers: Vec::new,
    },
    Example {
        title: "Overflow",
        about: "A sensor monitor whose last check fails. One frame announced a sample too many, \
                and something else was overwritten long before anybody noticed.",
        name: "monitor.elf",
        file: demo::ELF,
        disk: None,
        board: "basic",
        answers: demo::faulty_inputs,
    },
    Example {
        title: "Lost count",
        about: "Two tasks add 1000 each to the same total, which ends up smaller than 2000. A \
                timer switches between them, sometimes at the wrong moment.",
        name: "race.elf",
        file: include_bytes!("../../demo/race.elf"),
        disk: None,
        board: "basic",
        answers: Vec::new,
    },
    Example {
        title: "xv6",
        about: "A small Unix for teaching, by MIT. Run it until its shell appears, then type ls \
                or usertests -q into the console.",
        name: "kernel",
        file: include_bytes!("../../../web/programs/xv6/kernel"),
        disk: Some(include_bytes!("../../../web/programs/xv6/fs.img")),
        board: "virt",
        answers: Vec::new,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::keys::machine_key;
    use lemu::{
        Computer, Inspect, Program, Stop,
        history::Execution,
        riscv::{Board, Input, Machine},
    };

    fn open(name: &str) -> (Execution<Machine>, Program) {
        let example = EXAMPLES.iter().find(|e| e.name == name).unwrap();
        let program = Program::load(name, example.file).unwrap();
        let mut config = Board::find(example.board).unwrap().config();
        if let Some(disk) = example.disk {
            assert!(config.insert_disk(disk));
        }
        let machine = program.machine_with(config).unwrap();
        (Execution::new(machine), program)
    }

    fn printed(run: &Execution<Machine>) -> String {
        String::from_utf8(run.recording().output().to_vec()).unwrap()
    }

    #[test]
    fn the_calculator_computes_what_is_typed() {
        let (mut run, _) = open("calculator.elf");
        for byte in "2 * (3 + 4) - -1\n7 / 0\n1 + \n3 4\n12\x7f\n\n".bytes() {
            assert!(run.send(Input::Serial(byte)));
        }
        assert_eq!(run.run(10_000_000), Stop::Halted(0));
        let printed = printed(&run);
        let answers: Vec<_> = printed.lines().skip(2).step_by(2).collect();
        assert_eq!(
            answers,
            [
                "15",
                "division by zero",
                "a number is missing",
                "something is left over",
                "1"
            ]
        );
    }

    #[test]
    fn breakout_is_drawn_and_played() {
        let (mut run, program) = open("breakout.elf");
        let paddle = program.symbols.find("paddle").unwrap().addr;
        let at = |run: &Execution<Machine>| {
            let mut bytes = [0; 4];
            assert!(run.machine().read(paddle, &mut bytes));
            u32::from_le_bytes(bytes)
        };
        assert_eq!(run.run(1_000_000), Stop::Limit);
        let screen = run.machine().screen().unwrap();
        let brick = (35 * screen.width + 5) as usize;
        assert_eq!(screen.pixels[brick] & 0xff_ffff, 0xe0_6c75);

        let (before, code) = (at(&run), machine_key("left").unwrap());
        assert!(run.send(Input::Key { code, down: true }));
        assert_eq!(run.run(1_000_000), Stop::Limit);
        assert!(at(&run) < before);
        // Nobody holds the ball up for long.
        run.run(20_000_000);
        assert!(printed(&run).contains("missed"));
    }

    #[test]
    fn two_tasks_lose_count() {
        let (mut run, _) = open("race.elf");
        assert_eq!(run.run(1_000_000), Stop::Halted(1));
        let printed = printed(&run);
        let total = printed.trim_end().trim_end_matches('.').rsplit(' ').next();
        let total: u32 = total.unwrap().parse().unwrap();
        assert!((1000..2000).contains(&total), "{printed}");
    }

    #[test]
    fn xv6_lists_its_files() {
        let (mut run, _) = open("kernel");
        let until = |run: &mut Execution<Machine>, text: &str| {
            for _ in 0..1000 {
                if printed(run).contains(text) {
                    return;
                }
                assert_eq!(run.run(1_000_000), Stop::Limit);
            }
            panic!("no {text} in {}", printed(run));
        };
        until(&mut run, "init: starting sh\n$ ");
        for byte in "ls\n".bytes() {
            assert!(run.send(Input::Serial(byte)));
        }
        until(&mut run, "README");
    }
}
