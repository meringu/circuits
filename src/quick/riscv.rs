//! The instructions of the kernel, one at a time. What each does is in `hardware/riscv/core.muru`.

use super::short::expand;
use super::{Quick, State, Stop, get, put};
use crate::machine::{RAM, RAM_SIZE, Request};

/// An instruction, taken apart
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    Bad,
    /// The number says how many bytes, and whether the others are zeros.
    Load(u8, bool),
    Store(u8),
    /// The second number is a register, or `n`
    Alu(Alu, bool),
    /// The same with 32 bits
    Word(Alu, bool),
    /// `lui`, or `auipc` with the place added
    Upper,
    Here,
    Branch(Test),
    Jump,
    JumpTo,
    Atomic(u8, bool),
    Fence,
    FenceCode,
    Enter,
    Flush,
    Control,
    Call,
    Break,
    Return,
    Wait,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Alu {
    Add,
    Sub,
    Left,
    Less,
    Below,
    Xor,
    Right,
    RightSigned,
    Or,
    And,
    Mul,
    High,
    HighMixed,
    HighPlain,
    Div,
    DivPlain,
    Rem,
    RemPlain,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Test {
    Same,
    Other,
    Less,
    NotLess,
    Below,
    NotBelow,
}

#[derive(Clone, Copy, Debug)]
pub struct Instruction {
    pub what: What,
    pub to: u8,
    pub a: u8,
    pub b: u8,
    pub size: u8,
    /// The number in it, or all of it for those that need more
    pub n: i32,
}

impl Instruction {}

const PLAIN: [Alu; 8] = [Alu::Add, Alu::Left, Alu::Less, Alu::Below, Alu::Xor, Alu::Right, Alu::Or, Alu::And];
const LONG: [Alu; 8] =
    [Alu::Mul, Alu::High, Alu::HighMixed, Alu::HighPlain, Alu::Div, Alu::DivPlain, Alu::Rem, Alu::RemPlain];

/// Takes the instruction apart that starts with these bytes.
pub fn decode(bytes: u32) -> Instruction {
    let short = bytes & 3 != 3;
    let c = if short { expand(bytes & 0xffff) } else { bytes };
    let (op, high) = ((c >> 12 & 7) as usize, c >> 25);
    let (to, a, b) = ((c >> 7 & 31) as u8, (c >> 15 & 31) as u8, (c >> 20 & 31) as u8);
    let near = c as i32 >> 20;
    let plain = high == 0 || high == 32 && (op == 0 || op == 5);
    let alu = |other: bool| match (op, other) {
        (0, true) => Alu::Sub,
        (5, true) => Alu::RightSigned,
        _ => PLAIN[op],
    };
    let of = |n: i32| (n, c as i32);
    let (what, (n, _)) = match if c & 3 == 3 { c >> 2 & 31 } else { 31 } {
        0 if op != 7 => (What::Load(1 << (op & 3), op > 3), of(near)),
        2 if op == 0 => (What::Enter, of(0)),
        2 if op == 1 => (What::Flush, of(0)),
        3 if op == 0 => (What::Fence, of(0)),
        3 if op == 1 => (What::FenceCode, of(0)),
        4 if op & 3 != 1 => (What::Alu(alu(false), false), of(near)),
        4 if high & 126 == 0 || op == 5 && high & 126 == 32 => {
            (What::Alu(alu(high != 0 && high != 1), false), of(near & 63))
        }
        5 => (What::Here, of((c & 0xffff_f000) as i32)),
        6 if op == 0 => (What::Word(Alu::Add, false), of(near)),
        6 if op == 1 && high == 0 || op == 5 && (high == 0 || high == 32) => {
            (What::Word(alu(high == 32), false), of(b as i32))
        }
        8 if op < 4 => (What::Store(1 << op), of((c as i32 >> 25) << 5 | to as i32)),
        11 if op == 2 || op == 3 => {
            let n = c >> 27;
            let good = (n < 5 || n & 3 == 0) && (n != 2 || b == 0);
            (if good { What::Atomic(n as u8, op == 2) } else { What::Bad }, of(if good { 0 } else { c as i32 }))
        }
        12 if high == 1 => (What::Alu(LONG[op], true), of(0)),
        12 if plain => (What::Alu(alu(high == 32), true), of(0)),
        13 => (What::Upper, of((c & 0xffff_f000) as i32)),
        14 if high == 1 && (op == 0 || op > 3) => (What::Word(LONG[op], true), of(0)),
        14 if plain && (op == 0 || op == 1 || op == 5) => (What::Word(alu(high == 32), true), of(0)),
        24 if op != 2 && op != 3 => {
            let test = [
                Test::Same,
                Test::Other,
                Test::Same,
                Test::Same,
                Test::Less,
                Test::NotLess,
                Test::Below,
                Test::NotBelow,
            ];
            let far = (c as i32 >> 31) << 12 | (c << 4 & 0x800 | c >> 20 & 0x7e0 | c >> 7 & 0x1e) as i32;
            (What::Branch(test[op]), of(far))
        }
        25 if op == 0 => (What::JumpTo, of(near)),
        27 => (What::Jump, of((c as i32 >> 31) << 20 | (c & 0xff000 | c >> 9 & 0x800 | c >> 20 & 0x7fe) as i32)),
        28 if op & 3 != 0 => (What::Control, of(c as i32)),
        28 if c == 0x0000_0073 => (What::Call, of(0)),
        28 if c == 0x0010_0073 => (What::Break, of(0)),
        28 if c == 0x3020_0073 => (What::Return, of(0)),
        28 if c == 0x1050_0073 => (What::Wait, of(0)),
        _ => (What::Bad, of(c as i32)),
    };
    Instruction { what, to, a, b, size: if short { 2 } else { 4 }, n }
}

pub fn alu(op: Alu, a: u64, b: u64) -> u64 {
    let (sa, sb) = (a as i64, b as i64);
    match op {
        Alu::Add => a.wrapping_add(b),
        Alu::Sub => a.wrapping_sub(b),
        Alu::Left => a << (b & 63),
        Alu::Less => (sa < sb) as u64,
        Alu::Below => (a < b) as u64,
        Alu::Xor => a ^ b,
        Alu::Right => a >> (b & 63),
        Alu::RightSigned => (sa >> (b & 63)) as u64,
        Alu::Or => a | b,
        Alu::And => a & b,
        Alu::Mul => a.wrapping_mul(b),
        Alu::High => ((sa as i128 * sb as i128) >> 64) as u64,
        Alu::HighMixed => ((sa as i128 * b as i128) >> 64) as u64,
        Alu::HighPlain => ((a as u128 * b as u128) >> 64) as u64,
        Alu::Div if b == 0 => u64::MAX,
        Alu::Div => sa.wrapping_div(sb) as u64,
        Alu::DivPlain => a.checked_div(b).unwrap_or(u64::MAX),
        Alu::Rem if b == 0 => a,
        Alu::Rem => sa.wrapping_rem(sb) as u64,
        Alu::RemPlain => a.checked_rem(b).unwrap_or(a),
    }
}

pub fn word(op: Alu, a: u64, b: u64) -> u64 {
    let (a, b) = (a as u32, b as u32);
    let (sa, sb) = (a as i32, b as i32);
    let n = match op {
        Alu::Add => a.wrapping_add(b),
        Alu::Sub => a.wrapping_sub(b),
        Alu::Left => a << (b & 31),
        Alu::Right => a >> (b & 31),
        Alu::RightSigned => (sa >> (b & 31)) as u32,
        Alu::Mul => a.wrapping_mul(b),
        Alu::Div if b == 0 => u32::MAX,
        Alu::Div => sa.wrapping_div(sb) as u32,
        Alu::DivPlain => a.checked_div(b).unwrap_or(u32::MAX),
        Alu::Rem if b == 0 => a,
        Alu::Rem => sa.wrapping_rem(sb) as u32,
        Alu::RemPlain => a.checked_rem(b).unwrap_or(a),
        _ => unreachable!("there is no such instruction"),
    };
    n as i32 as u64
}

fn test(t: Test, a: u64, b: u64) -> bool {
    match t {
        Test::Same => a == b,
        Test::Other => a != b,
        Test::Less => (a as i64) < b as i64,
        Test::NotLess => a as i64 >= b as i64,
        Test::Below => a < b,
        Test::NotBelow => a >= b,
    }
}

fn atomic(n: u8, short: bool, old: u64, new: u64) -> u64 {
    let signed = |n: u64| if short { n as i32 as i64 } else { n as i64 };
    let plain = |n: u64| if short { n as u32 as u64 } else { n };
    let either = |first: bool| if first { old } else { new };
    match n {
        0 => old.wrapping_add(new),
        1 => new,
        4 => old ^ new,
        8 => old | new,
        12 => old & new,
        16 => either(signed(old) < signed(new)),
        20 => either(signed(old) >= signed(new)),
        24 => either(plain(old) < plain(new)),
        _ => either(plain(old) >= plain(new)),
    }
}

/// `n` has this many bytes, and the others become zeros or copies of its sign.
pub fn extend(n: u64, size: u8, zeros: bool) -> u64 {
    let by = 64 - size as u32 * 8;
    if zeros { n << by >> by } else { ((n << by) as i64 >> by) as u64 }
}

/// The addresses of the clock, `mtime` and the like
const CLOCK: u64 = 0x200;

fn merge(old: u64, new: u64, mask: u8) -> u64 {
    let bits = (0..8).filter(|i| mask >> i & 1 != 0).fold(0, |b, i| b | 0xff << (i * 8));
    old & !bits | new & bits
}

impl State {
    pub fn set(&mut self, to: u8, value: u64) {
        self.x[to as usize] = value;
        self.x[0] = 0;
    }

    pub fn trap(&mut self, cause: u64, value: u64) {
        (self.before, self.on) = (self.on, 0);
        (self.back, self.cause, self.value) = (self.pc, cause, value);
        self.reserved = 0;
        self.pc = self.vector;
    }
}

impl Quick {
    /// Does the instruction at `pc`. After an error the state is as before it.
    pub(super) fn instruction(&mut self, i: Instruction) -> Result<(), Stop> {
        let s = self.state();
        let (a, b) = (s.x[i.a as usize], s.x[i.b as usize]);
        let (pc, near) = (s.pc, i.n as i64 as u64);
        let mut next = pc.wrapping_add(i.size as u64);
        match i.what {
            What::Alu(op, second) => s.set(i.to, alu(op, a, if second { b } else { near })),
            What::Word(op, second) => s.set(i.to, word(op, a, if second { b } else { near })),
            What::Load(size, zeros) => {
                let n = self.load(a.wrapping_add(near), size)?;
                self.state().set(i.to, extend(n, size, zeros));
            }
            What::Store(size) => self.store(a.wrapping_add(near), size, b)?,
            What::Upper => s.set(i.to, near),
            What::Here => s.set(i.to, pc.wrapping_add(near)),
            What::Branch(t) => {
                if test(t, a, b) {
                    next = pc.wrapping_add(near);
                }
            }
            What::Jump => {
                s.set(i.to, next);
                next = pc.wrapping_add(near);
            }
            What::JumpTo => {
                s.set(i.to, next);
                next = a.wrapping_add(near) & !1;
            }
            What::Atomic(n, short) => self.atomic(i, n, short, a, b)?,
            What::Fence | What::Flush => {}
            What::FenceCode => self.forget(),
            What::Control => self.control(i.n as u32, a, i)?,
            What::Call => return Err(Stop::Error(11, 0)),
            What::Break => return Err(Stop::Error(3, pc)),
            What::Return => {
                (s.on, s.before) = (s.before, 1);
                next = s.back;
                (s.pc, s.done) = (next, s.done.wrapping_add(1));
                return Err(Stop::Look);
            }
            What::Wait => {
                if self.waiting() == 0 {
                    return Err(Stop::Asleep);
                }
            }
            What::Bad => return Err(Stop::Error(2, i.n as u32 as u64)),
            What::Enter => unreachable!("`Quick` does this one"),
        }
        self.state().pc = next;
        // The instruction that writes this register sets what it is afterwards.
        if !std::mem::take(&mut self.wrote_done) {
            let s = self.state();
            s.done = s.done.wrapping_add(1);
        }
        if std::mem::take(&mut self.look) { Err(Stop::Look) } else { Ok(()) }
    }

    fn load(&mut self, at: u64, size: u8) -> Result<u64, Stop> {
        if at & (size as u64 - 1) != 0 {
            return Err(Stop::Error(4, at));
        }
        let place = at.wrapping_sub(RAM);
        if place < RAM_SIZE {
            return Ok(get(self.ram(), place, size));
        }
        let by = (at & 7) * 8;
        if at >> 16 == CLOCK {
            let now = self.now();
            let s = self.state();
            let word = match at & 0xfff8 {
                0 => s.software,
                0x4000 => s.alarm,
                0xbff8 => now,
                _ => 0,
            };
            return Ok(word >> by);
        }
        self.device(Request { write: false, address: at, data: 0, mask: 0 }).map(|n| n >> by)
    }

    fn store(&mut self, at: u64, size: u8, value: u64) -> Result<(), Stop> {
        if at & (size as u64 - 1) != 0 {
            return Err(Stop::Error(6, at));
        }
        let place = at.wrapping_sub(RAM);
        if place < RAM_SIZE {
            put(self.ram(), place, size, value);
            return Ok(());
        }
        let by = at & 7;
        let (data, mask) = (value << (by * 8), (((1u32 << size) - 1) << by) as u8);
        if at >> 16 != CLOCK {
            return self.device(Request { write: true, address: at, data, mask }).map(|_| ());
        }
        let now = self.now();
        let s = self.state();
        match at & 0xfff8 {
            0 if mask & 1 != 0 => s.software = data & 1,
            0x4000 => s.alarm = merge(s.alarm, data, mask),
            0xbff8 => {
                let time = merge(now, data, mask);
                self.set_time(time);
            }
            _ => return Ok(()),
        }
        self.look = true;
        Ok(())
    }

    fn atomic(&mut self, i: Instruction, n: u8, short: bool, at: u64, new: u64) -> Result<(), Stop> {
        let size = if short { 4 } else { 8 };
        if at & (size as u64 - 1) != 0 {
            return Err(Stop::Error(if n == 2 { 4 } else { 6 }, at));
        }
        let value = match n {
            2 => {
                let old = self.load(at, size)?;
                let s = self.state();
                (s.reserved, s.place) = (1, at);
                s.set(i.to, extend(old, size, false));
                return Ok(());
            }
            3 => {
                let s = self.state();
                let good = s.reserved != 0 && s.place == at;
                if good {
                    self.store(at, size, new)?;
                }
                !good as u64
            }
            _ => {
                let old = extend(self.load(at, size)?, size, false);
                self.store(at, size, atomic(n, short, old, new))?;
                old
            }
        };
        let s = self.state();
        s.reserved = 0;
        s.set(i.to, value);
        Ok(())
    }

    fn control(&mut self, code: u32, a: u64, i: Instruction) -> Result<(), Stop> {
        let n = code >> 20;
        let op = code >> 12 & 7;
        let writes = op & 3 == 1 || i.a != 0;
        let Some(old) = self.read_control(n).filter(|_| n < 0xc00 || !writes) else {
            return Err(Stop::Error(2, code as u64));
        };
        if writes {
            let given = if op & 4 != 0 { i.a as u64 } else { a };
            // Only the time and what waits change by themselves, and those can't be written.
            let value = match op & 3 {
                1 => given,
                2 => old | given,
                _ => old & !given,
            };
            self.write_control(n, value);
        }
        self.state().set(i.to, old);
        Ok(())
    }

    fn read_control(&mut self, n: u32) -> Option<u64> {
        let (now, ticks, waiting) = (self.now(), self.ticks(), self.pending());
        let s = self.state();
        Some(match n {
            0x300 => 0x1800 | s.on << 3 | s.before << 7,
            0x301 => 0x8000_0000_0080_1105,
            0x304 => s.enabled,
            0x305 => s.vector,
            0x340 => s.scratch,
            0x341 => s.back,
            0x342 => s.cause,
            0x343 => s.value,
            0x344 => waiting,
            0xb00 | 0xc00 => ticks,
            0xb02 | 0xc02 => s.done,
            0xc01 => now,
            0xf11..=0xf15 => 0,
            0x7c0 => s.code,
            0x7c1 => s.memory,
            0x7c2 => s.size,
            0x7c3 => s.stack,
            0x7c4 => s.most,
            0x7c5 => s.globals,
            0x7c6 => s.table,
            0x7c7 => s.entries,
            0x7c8 => s.at,
            0x7c9 => s.fp,
            0x7ca => s.sp,
            0x7cb => 0,
            0x7d0..=0x7df => {
                let at = s.sp + (n as u64 & 15);
                self.slot(at)
            }
            _ => return None,
        })
    }

    fn write_control(&mut self, n: u32, v: u64) {
        let s = self.state();
        let low = v as u32 as u64;
        match n {
            0x300 => {
                (s.on, s.before) = (v >> 3 & 1, v >> 7 & 1);
                self.look = true;
            }
            0x304 => {
                s.enabled = v & 0x888;
                self.look = true;
            }
            0x305 => s.vector = v & !3,
            0x340 => s.scratch = v,
            0x341 => s.back = v & !1,
            0x342 => s.cause = v,
            0x343 => s.value = v,
            0xb00 => self.set_ticks(v),
            0xb02 => {
                s.done = v;
                self.wrote_done = true;
            }
            0x7c0 => {
                s.code = v & !7;
                self.forget_steps();
            }
            0x7c1 => s.memory = v & !7,
            0x7c2 => s.size = v & 0x1_ffff_ffff,
            0x7c3 => s.stack = v & !7,
            0x7c4 => s.most = low,
            0x7c5 => s.globals = v & !7,
            0x7c6 => s.table = v & !7,
            0x7c7 => s.entries = low,
            0x7c8 => s.at = low,
            0x7c9 => s.fp = low,
            0x7ca => s.sp = low,
            0x7cb => {
                let at = s.sp;
                s.sp = (at + 1) as u32 as u64;
                self.set_slot(at, v);
            }
            _ => {}
        }
    }
}
