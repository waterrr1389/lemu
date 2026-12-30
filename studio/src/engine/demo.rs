//! The built-in example: a sensor monitor (`demo/monitor.c`) whose window
//! overflows into its alarm limit when a frame claims one sample too many.

pub const ELF: &[u8] = include_bytes!("../../demo/monitor.elf");

const LIMIT: u64 = 70;
/// Valid samples, eight sample slots, and a timestamp in milliseconds.
const FRAMES: [[u64; 10]; 12] = [
    [6, 41, 38, 44, 40, 39, 43, 0, 0, 250],
    [8, 45, 52, 47, 71, 49, 44, 50, 46, 500],
    [7, 58, 49, 55, 51, 60, 53, 50, 0, 750],
    [5, 62, 57, 74, 59, 61, 0, 0, 0, 1000],
    [8, 66, 59, 63, 68, 57, 64, 61, 60, 1250],
    [8, 69, 72, 65, 77, 70, 68, 73, 66, 1500],
    [7, 81, 74, 69, 78, 72, 76, 70, 0, 1750],
    [8, 79, 83, 75, 71, 80, 68, 77, 74, 2000],
    [6, 73, 70, 76, 69, 71, 74, 0, 0, 2250],
    [8, 67, 71, 64, 70, 66, 69, 63, 68, 2500],
    [7, 58, 62, 60, 65, 57, 61, 59, 0, 2750],
    [8, 51, 55, 49, 54, 52, 50, 56, 53, 3000],
];
/// The frame whose sample count the fork raises beyond the window's size.
const FORKED: usize = 4;

fn inputs() -> Vec<u64> {
    let valid = FRAMES.iter().flat_map(|f| &f[1..=f[0] as usize]);
    let alarms = valid.filter(|&&sample| sample > LIMIT).count() as u64;
    let mut words = vec![LIMIT];
    words.extend(FRAMES.iter().flatten());
    words.push(alarms);
    words
}

/// The same with one frame that announces a sample more than there is room for.
pub fn faulty_inputs() -> Vec<u64> {
    let mut words = inputs();
    words[1 + FORKED * FRAMES[0].len()] += 1;
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemu::{
        Computer, Location, Program, Stop, Symbols,
        history::{Execution, WrittenBy},
        riscv::{Board, Input, Machine},
    };

    /// Runs the example to its end, which has to come with this exit code.
    fn run(answers: Vec<u64>, code: u64) -> (Execution<Machine>, Symbols) {
        let program = Program::load("monitor.elf", ELF).unwrap();
        let config = Board::find("basic").unwrap().config();
        let mut execution = Execution::new(program.machine_with(config).unwrap());
        for answer in answers {
            assert!(execution.provide(Input::Answer(answer)));
        }
        assert_eq!(execution.run(100_000), Stop::Halted(code));
        (execution, Symbols::clone(&program.symbols))
    }

    #[test]
    fn the_example_goes_wrong_through_the_overflowing_window() {
        let ((good, symbols), (bad, _)) = (run(inputs(), 0), run(faulty_inputs(), 1));

        // The round that overflows still prints the right result.
        let lines = |run: &Execution<Machine>| {
            let text = String::from_utf8(run.recording().output().to_vec()).unwrap();
            text.lines().map(String::from).collect::<Vec<_>>()
        };
        assert_eq!(lines(&good)[..5], lines(&bad)[..5]);
        assert_ne!(lines(&good)[5], lines(&bad)[5]);

        let limit = Location::Memory {
            addr: symbols.find("limit").unwrap().addr,
            size: 4,
        };
        let writer = |run: &Execution<Machine>| {
            let recording = run.recording();
            let Some(WrittenBy::Step(step)) = recording.last_write(limit, recording.end()) else {
                panic!("nothing wrote the limit");
            };
            let pc = recording.at(step).unwrap().pc_of(0);
            symbols.function_at(pc).unwrap().name.clone()
        };
        assert_eq!(writer(&good), "main");
        assert_eq!(writer(&bad), "push_sample");
    }
}
