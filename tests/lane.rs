//! The arithmetic of the graphics processor, compared with that of Rust.

use circuits::{fast::Fast, graphics::list::value, open};
use std::path::Path;

/// Numbers whose bits look random, with many zeros, infinities, NaNs and numbers near to each other among them
struct Random(u64);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        let v = self.0.wrapping_mul(0x2545_f491_4f6c_dd1d);
        let (n, sign) = ((v >> 16) as u32, (v as u32 & 1) << 31);
        sign | match v >> 60 {
            0 => [0, 0x7f80_0000, 0x7fc0_0000, 0x7f80_0001, 1, 0x7f_ffff, 0x80_0000, 0x7f7f_ffff][n as usize & 7],
            1 => 0x3f80_0000 + (n & 7),
            2 => n & 0xff_ffff,
            3 => (n % 300) & 0x7fff_ffff,
            // Around the largest `i32`, and halves
            4 => 0x4f00_0000 + (n & 0xf) - 8,
            5 => ((n % 4096) as f32 / 2.0).to_bits(),
            6 | 7 => 0x4000_0000 + (n & 0x3ff_ffff),
            _ => n & 0x7fff_ffff,
        }
    }
}

#[test]
fn every_operation_is_right() {
    let net = open(&Path::new(env!("CARGO_MANIFEST_DIR")).join("hardware/lane.muru")).unwrap_or_else(|e| panic!("{e}"));
    let mut lane = Fast::new(&net).unwrap();
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for op in 8..64u8 {
        for _ in 0..if op == 47 || op == 48 { 30_000 } else { 100_000 } {
            let (a, b) = (random.next(), random.next());
            [op as u32, a, b].into_iter().enumerate().for_each(|(i, v)| lane.input(i, v as u64));
            lane.run(1);
            while lane.output(0) == 0 {
                lane.run(1);
            }
            let (got, right) = (lane.output(1) as u32, value(op, a, b));
            assert_eq!(got, right, "operation {op} of {a:#010x} and {b:#010x}: {got:#010x}, not {right:#010x}");
        }
    }
}
