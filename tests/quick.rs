//! What only the fast processor needs. `tests/riscv.rs` and `tests/program.rs` compare it with the circuit.

use circuits::machine::RAM;
use circuits::quick::{Clock, Quick, Stop, expand};
use circuits::{compile, fast::Fast};
use std::path::Path;

/// Every instruction of 16 bits becomes the same one of 32 bits as in the circuit.
#[test]
fn short_instructions() {
    let source = "import \"short.muru\"\ntype State = State(last : i32)\ntype In = In(code : i32)\ntype Out = Out(full : i32)\n\
                  export start : State\nstart = State(0)\nexport step : (State, In) -> (State, Out)\n\
                  step(_, in) = (State(in.code), Out(short.expand(in.code & 0xffff)))\n";
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("hardware/riscv");
    let net = compile("short", source, &|f| std::fs::read(folder.join(f)).ok()).unwrap_or_else(|e| panic!("{e}"));
    let mut fast = Fast::new(&net).unwrap();
    for code in (0..0x10000).filter(|c| c & 3 != 3) {
        fast.input(0, code as u64);
        fast.run(1);
        assert_eq!(fast.output(0) as u32, expand(code), "{code:#06x}");
    }
}

/// Numbers that look random, the same each time
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u32 {
        (self.next() >> 8) as u32 % n as u32
    }
}

/// Holds the address of a part of the memory in the programs below. Nothing else writes to it.
const DATA: u32 = 31;

/// An instruction, now and then one that does not exist
fn instruction(r: &mut Random, left: u32) -> u32 {
    loop {
        let code = any_instruction(r, left);
        let (kind, op, high) = (code & 0x7f, code >> 12 & 7, code >> 25);
        let exists = match kind {
            0x33 => high != 0x20 || matches!(op, 0 | 5),
            0x3b => match high {
                0 => matches!(op, 0 | 1 | 5),
                0x20 => matches!(op, 0 | 5),
                _ => matches!(op, 0 | 4..),
            },
            0x03 => op != 7,
            0x63 => !matches!(op, 2 | 3),
            _ => true,
        };
        if exists || r.below(100) == 0 {
            return code;
        }
    }
}

fn any_instruction(r: &mut Random, left: u32) -> u32 {
    let (to, a, b) = (r.below(12), r.below(12), r.below(12));
    let op = r.below(8);
    let near = r.below(4096) << 20;
    let high = [0, 0x20, 1, 1][r.below(4) as usize] << 25;
    // Mostly a multiple of the size
    let place = |r: &mut Random| r.below(32) * 8 + if r.below(200) == 0 { r.below(8) } else { 0 };
    let registers = |kind: u32| high | b << 20 | a << 15 | op << 12 | to << 7 | kind;
    match r.below(12) {
        0 | 1 => near | a << 15 | (op & 6) << 12 | to << 7 | 0x13,
        2 => (r.below(64) | (r.below(2) * 0x400)) << 20 | a << 15 | 5 << 12 | to << 7 | 0x13,
        3 => near | a << 15 | to << 7 | 0x1b,
        4 => r.next() as u32 & 0xffff_f000 | to << 7 | [0x37, 0x17][r.below(2) as usize],
        5 | 6 => registers(0x33),
        7 => registers(0x3b),
        8 => place(r) << 20 | DATA << 15 | op << 12 | to << 7 | 0x03,
        9 => {
            let n = place(r);
            (n >> 5) << 25 | b << 20 | DATA << 15 | (op & 3) << 12 | (n & 31) << 7 | 0x23
        }
        10 => {
            let kind = [0, 1, 2, 3, 4, 8, 12, 16, 20, 24, 28][r.below(11) as usize];
            let b = if kind == 2 { 0 } else { b };
            kind << 27 | b << 20 | DATA << 15 | (2 + r.below(2)) << 12 | to << 7 | 0x2f
        }
        // Over up to 7 instructions, forwards
        _ => {
            let far = (1 + r.below(left.clamp(1, 7) as u64)) * 4;
            (far >> 5 & 63) << 25 | b << 20 | a << 15 | op << 12 | (far >> 1 & 15) << 8 | 0x63
        }
    }
}

/// Programs in a loop end in the same state whether they get code of their own or not.
#[test]
fn kernel_code() {
    let mut r = Random(1);
    let (mut slow, mut fast) = (Quick::new(Clock::Instructions, u32::MAX), Quick::new(Clock::Instructions, 1));
    let (mut long, mut errors) = (0, 0);
    for n in 0..1500 {
        let count = 1 + r.below(60);
        let mut program: Vec<u32> = (0..count).map(|i| instruction(&mut r, count - i)).collect();
        // Three times: addi x30, x30, -1; bne x30, x0, start; and then `wfi`, where errors go too
        program.push(0xffff_0f13);
        let far = -((count as i32 + 1) * 4) as u32;
        let far = (far >> 12 & 1) << 31 | (far >> 5 & 63) << 25 | (far >> 1 & 15) << 8 | (far >> 11 & 1) << 7;
        program.push(far | 30 << 15 | 1 << 12 | 0x63);
        program.push(0x1050_0073);
        let end = RAM + (count as u64 + 2) * 4;
        let numbers: Vec<u64> = (0..12)
            .map(|_| match r.below(5) {
                0 => r.below(100) as u64,
                1 => -(r.below(100) as i64) as u64,
                2 => 1 << r.below(64),
                3 => r.next() as i32 as u64,
                _ => r.next(),
            })
            .collect();
        for q in [&mut slow, &mut fast] {
            for (i, code) in program.iter().enumerate() {
                q.ram()[i * 4..i * 4 + 4].copy_from_slice(&code.to_le_bytes());
            }
            q.ram()[4096..4096 + 512].iter_mut().enumerate().for_each(|(i, b)| *b = (i * 37 + n) as u8);
            q.forget();
            *q.state() = Default::default();
            let s = q.state();
            s.x[1..12].copy_from_slice(&numbers[1..]);
            (s.x[30], s.x[DATA as usize]) = (3, RAM + 4096);
            (s.pc, s.vector, s.alarm) = (RAM, end, u64::MAX);
            let (_, stop) = q.run(100_000);
            assert!(matches!(stop, Stop::Asleep), "program {n}: {stop:?}");
        }
        assert_eq!(slow.state(), fast.state(), "program {n}: {program:08x?}, {numbers:x?}");
        assert_eq!(slow.ram()[4096..4096 + 512], fast.ram()[4096..4096 + 512], "program {n}: {program:08x?}");
        long += (slow.state().done > 60) as u32;
        errors += (slow.state().cause != 0) as u32;
    }
    println!("{long} programs did more than 60 instructions, and {errors} ended with an error");
    assert!(long > 200 && errors > 50);
}
