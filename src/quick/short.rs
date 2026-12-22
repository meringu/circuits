//! The instructions of 16 bits, each turned into the one of 32 bits that does the same, as `hardware/riscv/short.muru` does.
//! What isn't an instruction gives 0.

fn signed(n: u32, bits: u32) -> u32 {
    ((n << (32 - bits)) as i32 >> (32 - bits)) as u32
}

fn immediate(n: u32, from: u32, what: u32, to: u32, kind: u32) -> u32 {
    n << 20 | from << 15 | what << 12 | to << 7 | kind
}

fn store(n: u32, value: u32, base: u32, what: u32) -> u32 {
    (n >> 5) << 25 | value << 20 | base << 15 | what << 12 | (n & 31) << 7 | 0x23
}

fn two(high: u32, b: u32, a: u32, what: u32, to: u32, kind: u32) -> u32 {
    high << 25 | b << 20 | a << 15 | what << 12 | to << 7 | kind
}

pub fn expand(c: u32) -> u32 {
    // Some bits of the instruction, moved to another place
    let bits = |right: u32, mask: u32| c >> right & mask;
    let left = |by: u32, mask: u32| c << by & mask;
    let (full, other) = (bits(7, 31), bits(2, 31));
    let (a, b) = (8 + bits(7, 7), 8 + bits(2, 7));
    let shift = bits(7, 0x20) | other;
    let six = signed(shift, 6);
    let word = bits(7, 0x38) | bits(4, 4) | left(1, 0x40);
    let double = bits(7, 0x38) | left(1, 0xc0);
    match (c & 3) << 3 | bits(13, 7) {
        0 => match bits(7, 0x30) | bits(1, 0x3c0) | bits(4, 4) | bits(2, 8) {
            0 => 0,
            n => immediate(n, 2, 0, b, 0x13),
        },
        2 => immediate(word, a, 2, b, 0x03),
        3 => immediate(double, a, 3, b, 0x03),
        6 => store(word, b, a, 2),
        7 => store(double, b, a, 3),
        8 => immediate(six, full, 0, full, 0x13),
        9 if full != 0 => immediate(six, full, 0, full, 0x1b),
        10 => immediate(six, 0, 0, full, 0x13),
        11 if six == 0 => 0,
        11 if full == 2 => {
            let n = bits(3, 0x200) | bits(2, 0x10) | left(1, 0x40) | left(4, 0x180) | left(3, 0x20);
            immediate(signed(n, 10), 2, 0, 2, 0x13)
        }
        11 => six << 12 | full << 7 | 0x37,
        12 => match bits(10, 3) {
            0 => immediate(shift, a, 5, a, 0x13),
            1 => immediate(shift | 0x400, a, 5, a, 0x13),
            2 => immediate(six, a, 7, a, 0x13),
            _ => match bits(10, 4) | bits(5, 3) {
                0 => two(0x20, b, a, 0, a, 0x33),
                1 => two(0, b, a, 4, a, 0x33),
                2 => two(0, b, a, 6, a, 0x33),
                3 => two(0, b, a, 7, a, 0x33),
                4 => two(0x20, b, a, 0, a, 0x3b),
                5 => two(0, b, a, 0, a, 0x3b),
                _ => 0,
            },
        },
        13 => {
            let low = bits(7, 0x10) | bits(2, 0xe) | left(3, 0x20);
            let high = bits(1, 0x340) | left(2, 0x400) | left(1, 0x80);
            let n = signed(bits(1, 0x800) | low | high, 12);
            (n >> 20) << 31 | (n & 0x7fe) << 20 | (n & 0x800) << 9 | n & 0xff000 | 0x6f
        }
        what @ (14 | 15) => {
            let low = bits(7, 0x18) | bits(2, 6) | left(3, 0x20);
            let n = signed(bits(4, 0x100) | left(1, 0xc0) | low, 9);
            let high = (n >> 12) << 31 | (n & 0x7e0) << 20;
            high | a << 15 | (what - 14) << 12 | (n & 0x1e) << 7 | (n & 0x800) >> 4 | 0x63
        }
        16 => immediate(shift, full, 1, full, 0x13),
        18 if full != 0 => immediate(bits(7, 0x20) | bits(2, 0x1c) | left(4, 0xc0), 2, 2, full, 0x03),
        19 if full != 0 => immediate(bits(7, 0x20) | bits(2, 0x18) | left(4, 0x1c0), 2, 3, full, 0x03),
        20 => match (bits(12, 1), full, other) {
            (0, 0, _) => 0,
            (0, a, 0) => immediate(0, a, 0, 0, 0x67),
            (0, to, b) => two(0, b, 0, 0, to, 0x33),
            (_, 0, 0) => 0x0010_0073,
            (_, a, 0) => immediate(0, a, 0, 1, 0x67),
            (_, to, b) => two(0, b, to, 0, to, 0x33),
        },
        22 => store(bits(7, 0x3c) | bits(1, 0xc0), other, 2, 2),
        23 => store(bits(7, 0x38) | bits(1, 0x1c0), other, 2, 3),
        _ => 0,
    }
}
