//! The steps of WebAssembly programs, one at a time. What each does is in `hardware/riscv/program.muru`, and
//! `docs/design.md` describes their code. All of the stack is in memory here.

use super::riscv::extend;
use super::{Quick, get, put};
use prepare::steps::{cause, step};

/// The bytes of a load or store, by its number: how many, and for a load whether the others are zeros and whether the value
/// is an `i32`
pub fn shape(op: u8) -> (u8, bool, bool) {
    match op {
        0x28 | 0x36 | 0x3e => (4, true, true),
        0x35 => (4, true, false),
        0x34 => (4, false, false),
        0x2c => (1, false, true),
        0x30 => (1, false, false),
        0x2d | 0x31 | 0x3a | 0x3c => (1, true, false),
        0x2e => (2, false, true),
        0x32 => (2, false, false),
        0x2f | 0x33 | 0x3b | 0x3d => (2, true, false),
        _ => (8, true, false),
    }
}

/// A step as it is in the code: which, its number, and how many units it has
#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub op: u8,
    pub n: u32,
    pub size: u32,
}

/// `first` has the first four units.
pub fn step_at(first: u64) -> Step {
    let (op, small, long) = (first as u8, first as u32 >> 8 & 255, (first >> 16) as u32);
    match op as u16 {
        step::WIDE => Step { op: small as u8, n: long, size: 3 },
        step::CONST_32 => Step { op, n: long, size: 3 },
        step::CONST_I32 | step::CONST_I64 => Step { op, n: small as i8 as i32 as u32, size: 1 },
        step::FAR | step::CALL => Step { op, n: small, size: 4 },
        step::UNLESS | step::HOST | step::BR | step::BR_IF | step::RETURN | step::CALL_INDIRECT => {
            Step { op, n: small, size: 2 }
        }
        step::RETURN_CALL | step::CONST_64 => Step { op, n: small, size: 5 },
        _ => Step { op, n: small, size: 1 },
    }
}

/// Steps with one value, and those with two. An `i32` has zeros in the upper half.
fn number(op: u8, a: u64, b: u64) -> Result<u64, u64> {
    let (na, nb) = (a as u32, b as u32);
    let (ia, ib) = (na as i32, nb as i32);
    let (la, lb) = (a as i64, b as i64);
    let narrow = |n: u32| n as u64;
    Ok(match op {
        0x45 => (nb == 0) as u64,
        0x46 => (na == nb) as u64,
        0x47 => (na != nb) as u64,
        0x48 => (ia < ib) as u64,
        0x49 => (na < nb) as u64,
        0x4a => (ia > ib) as u64,
        0x4b => (na > nb) as u64,
        0x4c => (ia <= ib) as u64,
        0x4d => (na <= nb) as u64,
        0x4e => (ia >= ib) as u64,
        0x4f => (na >= nb) as u64,
        0x50 => (b == 0) as u64,
        0x51 => (a == b) as u64,
        0x52 => (a != b) as u64,
        0x53 => (la < lb) as u64,
        0x54 => (a < b) as u64,
        0x55 => (la > lb) as u64,
        0x56 => (a > b) as u64,
        0x57 => (la <= lb) as u64,
        0x58 => (a <= b) as u64,
        0x59 => (la >= lb) as u64,
        0x5a => (a >= b) as u64,
        0x67 => narrow(nb.leading_zeros()),
        0x68 => narrow(nb.trailing_zeros()),
        0x69 => narrow(nb.count_ones()),
        0x6a => narrow(na.wrapping_add(nb)),
        0x6b => narrow(na.wrapping_sub(nb)),
        0x6c => narrow(na.wrapping_mul(nb)),
        0x6d..=0x70 if nb == 0 => return Err(cause::DIVIDE),
        0x6d => narrow(ia.checked_div(ib).ok_or(cause::OVERFLOW)? as u32),
        0x6e => narrow(na / nb),
        0x6f => narrow(ia.wrapping_rem(ib) as u32),
        0x70 => narrow(na % nb),
        0x71 => narrow(na & nb),
        0x72 => narrow(na | nb),
        0x73 => narrow(na ^ nb),
        0x74 => narrow(na << (nb & 31)),
        0x75 => narrow((ia >> (nb & 31)) as u32),
        0x76 => narrow(na >> (nb & 31)),
        0x77 => narrow(na.rotate_left(nb & 31)),
        0x78 => narrow(na.rotate_right(nb & 31)),
        0x79 => b.leading_zeros() as u64,
        0x7a => b.trailing_zeros() as u64,
        0x7b => b.count_ones() as u64,
        0x7c => a.wrapping_add(b),
        0x7d => a.wrapping_sub(b),
        0x7e => a.wrapping_mul(b),
        0x7f..=0x82 if b == 0 => return Err(cause::DIVIDE),
        0x7f => la.checked_div(lb).ok_or(cause::OVERFLOW)? as u64,
        0x80 => a / b,
        0x81 => la.wrapping_rem(lb) as u64,
        0x82 => a % b,
        0x83 => a & b,
        0x84 => a | b,
        0x85 => a ^ b,
        0x86 => a << (b & 63),
        0x87 => (la >> (b & 63)) as u64,
        0x88 => a >> (b & 63),
        0x89 => a.rotate_left(nb & 63),
        0x8a => a.rotate_right(nb & 63),
        0xa7 => narrow(nb),
        0xac => ib as i64 as u64,
        0xc0 => narrow(nb as i8 as i32 as u32),
        0xc1 => narrow(nb as i16 as i32 as u32),
        0xc2 => b as i8 as i64 as u64,
        0xc3 => b as i16 as i64 as u64,
        0xc4 => ib as i64 as u64,
        _ => return Err(cause::UNREACHABLE),
    })
}

/// Whether a step of `number` has one value
pub fn has_one(op: u8) -> bool {
    matches!(op, 0x45 | 0x50 | 0x67..=0x69 | 0x79..=0x7b | 0xa7 | 0xac | 0xc0..=0xc4)
}

impl Quick {
    /// What an item of the stack is. Outside of the memory of the computer it is 0.
    pub fn slot(&mut self, n: u64) -> u64 {
        let at = self.state().stack.wrapping_add(n as u32 as u64 * 8);
        self.word(at)
    }

    pub(super) fn set_slot(&mut self, n: u64, value: u64) {
        let at = self.state().stack.wrapping_add(n as u32 as u64 * 8);
        self.set_word(at, value);
    }

    /// Does the next step. An error or a call of the kernel gives what `enter` says then, and the state is that before the
    /// step after an error.
    pub(super) fn step(&mut self) -> Result<(), u64> {
        let s = self.state();
        let (at, fp, sp) = (s.at, s.fp, s.sp);
        let place = s.code.wrapping_add(at * 2);
        let first = self.word(place);
        let Step { op, n, size } = step_at(first);
        let n = n as u64;
        let far = |by: u64| (at.wrapping_add(by)) as u32 as u64;
        let next = far(size as u64);
        // Where the values of the step are: the last one, and the one before it
        let (z, y) = (sp.wrapping_sub(1), sp.wrapping_sub(2));
        // A short branch goes somewhere, and leaves so much of the stack.
        let jump = |left: u64| {
            let height = first >> 8 & 255;
            (far((first >> 16) as i16 as u64), if height == 255 { left } else { fp + height })
        };
        let unit = |i: u32| first >> (16 * i) & 0xffff;
        let (to, height) = match op as u16 {
            step::GET => {
                let v = self.slot(fp + n);
                self.set_slot(sp, v);
                (next, sp + 1)
            }
            step::SET | step::TEE => {
                let v = self.slot(z);
                self.set_slot(fp + n, v);
                (next, if op as u16 == step::SET { z } else { sp })
            }
            step::CONST_I32 | step::CONST_32 => {
                self.set_slot(sp, n);
                (next, sp + 1)
            }
            step::CONST_I64 => {
                self.set_slot(sp, n as i32 as u64);
                (next, sp + 1)
            }
            step::CONST_64 => {
                let v = self.word(place.wrapping_add(2));
                self.set_slot(sp, v);
                (next, sp + 1)
            }
            // `drop`
            0x1a => (next, z),
            step::SELECT => {
                if self.slot(z) as u32 == 0 {
                    let v = self.slot(y);
                    self.set_slot(sp.wrapping_sub(3), v);
                }
                (next, y)
            }
            // `memory.size`
            0x3f => {
                let v = self.state().size >> 16;
                self.set_slot(sp, v);
                (next, sp + 1)
            }
            step::GLOBAL_GET => {
                let from = self.state().globals.wrapping_add(n * 8);
                let v = self.word(from);
                self.set_slot(sp, v);
                (next, sp + 1)
            }
            step::GLOBAL_SET => {
                let (to, v) = (self.state().globals.wrapping_add(n * 8), self.slot(z));
                self.set_word(to, v);
                (next, z)
            }
            0x28..=0x35 => {
                let (size, zeros, short) = shape(op);
                let from = self.slot(z);
                let from = self.place(from, n, size).ok_or(cause::MEMORY)?;
                let v = extend(self.bytes_at(from, size), size, zeros);
                self.set_slot(z, if short { v as u32 as u64 } else { v });
                (next, sp)
            }
            0x36..=0x3e => {
                let size = shape(op).0;
                let to = self.slot(y);
                let to = self.place(to, n, size).ok_or(cause::MEMORY)?;
                let v = self.slot(z);
                self.set_bytes_at(to, size, v);
                (next, y)
            }
            0x45.. => {
                let one = has_one(op);
                let (a, b) = (if one { 0 } else { self.slot(y) }, self.slot(z));
                let (v, to) = (number(op, a, b)?, if one { z } else { y });
                self.set_slot(to, v);
                (next, to + 1)
            }
            step::UNLESS | step::BR_IF => {
                let yes = self.slot(z) as u32 != 0;
                if yes == (op as u16 == step::BR_IF) { jump(z) } else { (next, z) }
            }
            step::BR => jump(sp),
            step::FAR => {
                let base = fp + unit(1);
                (0..n).for_each(|i| {
                    let v = self.slot(sp.wrapping_sub(n) + i);
                    self.set_slot(base + i, v);
                });
                (far(first >> 32), base + n)
            }
            step::BR_TABLE => {
                let (most, i) = (first >> 16 & 0xffff_ffff, self.slot(z) as u32 as u64);
                (far(3 + i.min(most) * 4), z)
            }
            step::CALL => return self.enter(first >> 32, sp.wrapping_sub(n), unit(1), next),
            step::CALL_INDIRECT => {
                let i = self.slot(z) as u32 as u64;
                if i >= self.state().entries {
                    return Err(cause::TABLE);
                }
                let from = self.state().table.wrapping_add(i * 8);
                let item = self.word(from);
                match item >> 32 & 0xffff {
                    0 => return Err(cause::EMPTY | i << 8),
                    kind if kind != unit(1) => return Err(cause::TYPE),
                    _ => return self.enter(item as u32 as u64, z.wrapping_sub(n), item >> 48, next),
                }
            }
            step::RETURN_CALL => {
                let at = fp + unit(2);
                if at as i32 >= self.state().most as i32 {
                    return Err(cause::STACK);
                }
                let link = self.slot(fp + unit(1));
                let to = self.word(place.wrapping_add(6)) as u32 as u64;
                (0..n).for_each(|i| {
                    let v = self.slot(sp.wrapping_sub(n) + i);
                    self.set_slot(fp + i, v);
                });
                self.set_slot(at, link);
                (to, at + 1)
            }
            step::RETURN => {
                let link = self.slot(fp + unit(1));
                (0..n).for_each(|i| {
                    let v = self.slot(sp.wrapping_sub(n) + i);
                    self.set_slot(fp + i, v);
                });
                self.state().fp = link >> 32;
                (link as u32 as u64, fp + n)
            }
            step::HOST => {
                let s = self.state();
                (s.at, s.sp) = (next, sp.wrapping_sub(n) as u32 as u64);
                return Err(cause::HOST | unit(1) << 8);
            }
            step::COPY | step::FILL => {
                let [to, from, all] = [sp.wrapping_sub(3), y, z].map(|i| self.slot(i) as u32 as u64);
                let s = self.state();
                let (memory, most) = (s.memory, s.size);
                let copies = op as u16 == step::COPY;
                if to + all > most || copies && from + all > most {
                    return Err(cause::MEMORY);
                }
                self.bulk(memory.wrapping_add(to), copies.then(|| memory.wrapping_add(from)).ok_or(from as u8), all);
                (next, sp.wrapping_sub(3))
            }
            _ => return Err(cause::UNREACHABLE),
        };
        let s = self.state();
        (s.at, s.sp) = (to, height as u32 as u64);
        Ok(())
    }

    /// Calls the function at `to`, whose locals start at `fp`, and whose link goes `locals` after that.
    fn enter(&mut self, to: u64, fp: u64, locals: u64, back: u64) -> Result<(), u64> {
        let link = (fp + locals) as u32 as u64;
        if link as i32 >= self.state().most as i32 {
            return Err(cause::STACK);
        }
        let from = self.state().fp;
        self.set_slot(link, back | from << 32);
        let s = self.state();
        (s.at, s.fp, s.sp) = (to, fp as u32 as u64, link + 1);
        Ok(())
    }

    /// Where a load or store goes. Nothing if some of it is outside of the program's memory.
    fn place(&mut self, at: u64, offset: u64, size: u8) -> Option<u64> {
        let (at, s) = (at as u32 as u64 + offset, self.state());
        (at + size as u64 <= s.size).then(|| s.memory.wrapping_add(at))
    }

    fn bytes_at(&mut self, at: u64, size: u8) -> u64 {
        match self.in_ram(at, size as u64) {
            Some(at) => get(self.ram(), at, size),
            None => 0,
        }
    }

    fn set_bytes_at(&mut self, at: u64, size: u8, value: u64) {
        if let Some(at) = self.in_ram(at, size as u64) {
            put(self.ram(), at, size, value);
        }
    }

    pub(super) fn word(&mut self, at: u64) -> u64 {
        self.bytes_at(at, 8)
    }

    fn set_word(&mut self, at: u64, value: u64) {
        self.set_bytes_at(at, 8, value);
    }

    fn bulk(&mut self, to: u64, from: Result<u64, u8>, size: u64) {
        let Some(to) = self.in_ram(to, size).map(|n| n as usize) else { return };
        let end = to + size as usize;
        match from {
            Err(byte) => self.ram()[to..end].fill(byte),
            Ok(from) => {
                if let Some(from) = self.in_ram(from, size).map(|n| n as usize) {
                    self.ram().copy_within(from..from + size as usize, to);
                }
            }
        }
    }
}
