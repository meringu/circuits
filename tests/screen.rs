//! The signals of the screen, and the whole computer with it.

use circuits::graphics::compile::compile;
use circuits::machine::{Machine, RAM};
use circuits::quick::Clock;
use circuits::{fast::Fast, load, open};
use std::path::{Path, PathBuf};

fn file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
}

/// The signals of two pictures are those of VGA, and have the pixels that were in memory.
#[test]
fn signals() {
    let net = open(&file("hardware/screen.muru")).unwrap_or_else(|e| panic!("{e}"));
    let mut screen = Fast::new(&net).unwrap();
    let input = |n: &str| net.inputs.iter().position(|i| i.name == n).unwrap();
    let output = |n: &str| net.outputs.iter().position(|o| o.name == n).unwrap();
    let (ready, data) = (input("answer.ready"), input("answer.data"));
    let (asks, address) = (output("ask.on"), output("ask.address"));
    let signals = ["red", "green", "blue", "across", "down", "on"].map(|n| output(&format!("out.signal.{n}")));
    let start = 0x1000u64;
    let pixel = |x: u64, y: u64| (y * 640 + x).wrapping_mul(0x9e37_79b1) & 0xff_ffff;
    screen.input(input("change"), 1);
    screen.input(input("picture"), start);
    let (mut waited, mut tick, mut pictures) = (None, 0u64, 0);
    while pictures < 3 {
        screen.input(ready, waited.is_some() as u64);
        screen.input(data, waited.unwrap_or(0));
        screen.run(1);
        let (x, y) = (tick % 800, tick / 800 % 525);
        let on = x < 640 && y < 480 && pictures > 0;
        let shown = if on { pixel(x, y) } else { 0 };
        let right = [shown >> 16, shown >> 8 & 255, shown & 255, !(656..752).contains(&x) as u64, 0, on as u64];
        let mut got = signals.map(|s| screen.output(s));
        assert_eq!(got[4], !(490..492).contains(&y) as u64, "line {y}");
        got[4] = 0;
        assert_eq!(got, right, "{x}, {y} of picture {pictures}");
        // The memory answers in the next tick.
        waited = (screen.output(asks) == 1 && waited.is_none()).then(|| {
            let n = (screen.output(address) - start) / 4;
            pixel(n % 640, n / 640) | pixel((n + 1) % 640, (n + 1) / 640) << 32
        });
        tick += 1;
        pictures = tick / (800 * 525);
    }
}

/// A RISC-V program that writes numbers to addresses, as a table says, and turns the computer off when the graphics
/// processor has nothing left to do
fn program(writes: &[(u64, u64)]) -> Vec<u8> {
    const TABLE: usize = 0x100;
    let load = |to: u32, from: u32, at: u32| at << 20 | from << 15 | 3 << 12 | to << 7 | 0x03;
    let mut code = vec![
        // x5 = the table, 0x100 after the start
        5 << 7 | 0x17,
        (TABLE as u32) << 20 | 5 << 15 | 5 << 7 | 0x13,
        load(6, 5, 0),
        load(7, 5, 8),
        // If x6 is 0, leaves out the next three instructions.
        6 << 15 | 8 << 8 | 0x63,
        7 << 20 | 6 << 15 | 3 << 12 | 0x23,
        16 << 20 | 5 << 15 | 5 << 7 | 0x13,
        // Back to the first load: 5 instructions
        0xfedf_f06f,
        // x6 = 0x11001000
        0x11001 << 12 | 6 << 7 | 0x37,
        load(7, 6, 16),
        // Back to the load as long as x7 isn't 0
        0xfe03_9ee3,
        // Writes 0x5555 to 0x100000.
        0x100 << 12 | 6 << 7 | 0x37,
        5 << 12 | 7 << 7 | 0x37,
        0x555 << 20 | 7 << 15 | 7 << 7 | 0x13,
        7 << 20 | 6 << 15 | 2 << 12 | 0x23,
    ];
    code.resize(TABLE / 4, 0);
    let table = writes.iter().flat_map(|(at, value)| [*at, *value]).chain([0]).flat_map(u64::to_le_bytes);
    code.into_iter().flat_map(u32::to_le_bytes).chain(table).collect()
}

#[test]
fn computer() {
    const LIST: usize = 0x1000;
    const JOB: usize = 0x2000;
    const PICTURE: usize = 0x10_0000;
    let list = load(&file("pictures/plasma.muru"), compile).unwrap_or_else(|e| panic!("{e}")).bytes();
    // Only a part of the screen, as the circuit takes a while
    let job = [0, LIST as u32, 40, 30, 60, 20, PICTURE as u32, 640 * 4, 1f32.to_bits()];
    let job: Vec<u8> = job.iter().flat_map(|n| n.to_le_bytes()).collect();
    let program = program(&[
        (0x1100_0008, RAM + PICTURE as u64),
        (0x1100_1000, RAM),
        (0x1100_1008, 256 << 20),
        (0x1100_1010, JOB as u64),
    ]);
    let net = open(&file("hardware/computer.muru")).unwrap_or_else(|e| panic!("{e}"));
    let machines = [Machine::both(&net).unwrap(), Machine::new(&net).unwrap(), Machine::quick(Clock::Instructions)];
    let pictures = machines.map(|mut machine| {
        machine.plug_screen().unwrap();
        for (at, bytes) in [(0, &program), (LIST, &list), (JOB, &job)] {
            machine.ram()[at..at + bytes.len()].copy_from_slice(bytes);
        }
        machine.run(3_000_000);
        assert_eq!(machine.off, Some(0));
        machine.off = None;
        // The circuit looks at the new address when it starts a picture.
        machine.run(800 * 525);
        machine.picture().expect("the screen is on").to_vec()
    });
    let at = |x: usize, y: usize| &pictures[0][(y * 640 + x) * 4..][..4];
    assert!(at(40, 30) != [0; 4] && at(99, 49) != [0; 4] && at(100, 49) == [0; 4] && at(99, 50) == [0; 4]);
    assert!(pictures[0] == pictures[1] && pictures[1] == pictures[2]);
}
