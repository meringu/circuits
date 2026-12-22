//! Hot parts of the kernel, as WebAssembly modules for the engine of the host.
//!
//! A part has what can be reached from its start by jumps to a fixed place. The registers are locals in it, and go back to
//! the state when it is left. For a call or a return it looks for a part at the new place and goes on there, and
//! otherwise ends. What it can't do, such as control registers and devices, is left to `riscv.rs`, one instruction at a time.

use super::flow::{Blocks, Code, Label, write};
use super::hot::{KERNEL_TYPE, Part, Units, memory, module, said};
use super::riscv::{Alu, Instruction, Test, What, decode};
use super::{JUMP_ITEMS, JUMPS, RAM_AT, Shared, State};
use crate::machine::{RAM, RAM_SIZE};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::mem::offset_of;
use wasm_encoder::{BlockType, Encode, Instruction as I, ValType};

/// More instructions than that aren't put in one part.
const MOST: usize = 400;

struct Block {
    start: u64,
    /// Nothing if the block isn't in this part
    steps: Vec<(u64, Instruction)>,
    next: Vec<usize>,
}

/// What a part does with an instruction
#[derive(PartialEq)]
enum Way {
    Next,
    /// To the place in the first number, or the next instruction
    Either(u64),
    To(u64),
    /// It ends here, before or after the instruction.
    Ends,
}

fn way(pc: u64, i: &Instruction) -> Way {
    let near = pc.wrapping_add(i.n as i64 as u64);
    match i.what {
        What::Branch(_) => Way::Either(near),
        What::Jump if i.to == 0 => Way::To(near),
        What::Alu(Alu::High | Alu::HighMixed, _) => Way::Ends,
        What::Atomic(16.., _) => Way::Ends,
        What::Alu(..) | What::Word(..) | What::Load(..) | What::Store(_) | What::Upper | What::Here => Way::Next,
        What::Fence | What::Atomic(..) => Way::Next,
        _ => Way::Ends,
    }
}

fn blocks(units: &Units, start: u64) -> Vec<Block> {
    let read = |pc: u64| {
        let at = (pc.wrapping_sub(RAM) / 2) as u32;
        let unit = |at: u32| units.get(at).unwrap_or(0) as u32;
        // Only the start of a part, and what it goes to, can be outside of the memory.
        if pc.wrapping_sub(RAM) < RAM_SIZE - 4 { decode(unit(at) | unit(at + 1) << 16) } else { decode(0) }
    };
    let mut found: BTreeMap<u64, Instruction> = BTreeMap::new();
    let (mut heads, mut open) = (BTreeSet::from([start]), VecDeque::from([start]));
    while let Some(pc) = open.pop_front() {
        if found.contains_key(&pc) {
            continue;
        }
        if found.len() == MOST {
            heads.insert(pc);
            continue;
        }
        let i = read(pc);
        found.insert(pc, i);
        let after = pc.wrapping_add(i.size as u64);
        match way(pc, &i) {
            // This goes on with the same block first, so that a block isn't cut without need.
            Way::Next => open.push_front(after),
            Way::Either(to) => {
                heads.extend([to, after]);
                open.extend([after, to]);
            }
            Way::To(to) => {
                heads.insert(to);
                open.push_back(to);
            }
            Way::Ends => {}
        }
    }
    let order: Vec<u64> = std::iter::once(start).chain(heads.iter().copied().filter(|h| *h != start)).collect();
    let number: HashMap<u64, usize> = order.iter().enumerate().map(|(i, pc)| (*pc, i)).collect();
    let block = |start: &u64| {
        let (mut pc, mut steps) = (*start, vec![]);
        loop {
            let Some(i) = found.get(&pc) else { return Block { start: *start, steps, next: vec![] } };
            steps.push((pc, *i));
            let after = pc.wrapping_add(i.size as u64);
            let next = match way(pc, i) {
                Way::Next if number.contains_key(&after) => vec![number[&after]],
                Way::Next => {
                    pc = after;
                    continue;
                }
                Way::Either(to) => vec![number[&to], number[&after]],
                Way::To(to) => vec![number[&to]],
                Way::Ends => vec![],
            };
            return Block { start: *start, steps, next };
        }
    };
    order.iter().map(block).collect()
}

macro_rules! state {
    ($field:ident) => {
        memory((offset_of!(Shared, state) + offset_of!(State, $field)) as u64, 3)
    };
}

fn register(n: u8) -> u64 {
    (offset_of!(Shared, state) + offset_of!(State, x)) as u64 + n as u64 * 8
}

// Locals: where to go on, how many instructions are left now and were at the start, two numbers, and what it says
const TO: u32 = 0;
const LEFT: u32 = 1;
const BEGAN: u32 = 2;
const A: u32 = 3;
const B: u32 = 4;
const FIRST: u32 = 5;

struct Writer {
    blocks: Vec<Block>,
    /// The local of each register that is used
    locals: [Option<u32>; 32],
    says: u32,
}

impl Writer {
    fn get(&self, c: &mut Code, n: u8) {
        c.add(if n == 0 { I::I64Const(0) } else { I::LocalGet(self.locals[n as usize].expect("it was looked for")) });
    }

    fn get_32(&self, c: &mut Code, n: u8) {
        self.get(c, n);
        c.add(I::I32WrapI64);
    }

    fn set(&self, c: &mut Code, n: u8) {
        c.add(if n == 0 { I::Drop } else { I::LocalSet(self.locals[n as usize].expect("it was looked for")) });
    }

    /// Ends before the instruction at `pc`. `back` of the instructions counted already aren't done.
    fn end(&self, c: &mut Code, says: i32, pc: u64, back: usize) {
        c.all(&[I::I64Const(pc as i64), I::LocalSet(TO)]);
        self.go(c, says, back);
    }

    /// Ends, with the place already in `TO`.
    fn go(&self, c: &mut Code, says: i32, back: usize) {
        if back != 0 {
            c.all(&[I::LocalGet(LEFT), I::I64Const(back as i64), I::I64Add, I::LocalSet(LEFT)]);
        }
        c.all(&[I::I32Const(says), I::LocalSet(self.says)]);
        c.go(Label::End(0));
    }

    /// Leaves the address in the module's memory for a load or store on the stack, and that of the computer in `B`. Ends if
    /// that is a device, or not a multiple of the size.
    fn address(&self, c: &mut Code, i: &Instruction, near: i64, size: u8, pc: u64, back: usize) {
        self.get(c, i.a);
        c.all(&[I::I64Const(near.wrapping_sub(RAM as i64)), I::I64Add, I::LocalTee(B)]);
        let by = size.trailing_zeros() as i64;
        if by != 0 {
            // The lowest bits come first then, so that one comparison is enough for both.
            c.all(&[I::I64Const(by), I::I64Rotr]);
        }
        c.all(&[I::I64Const((RAM_SIZE >> by) as i64), I::I64GeU]);
        c.open_if();
        self.end(c, said::STEP, pc, back);
        c.close();
        c.all(&[I::LocalGet(B), I::I32WrapI64]);
    }

    fn alu(&self, c: &mut Code, i: &Instruction, op: Alu, second: bool) {
        let near = i.n as i64;
        let a = |c: &mut Code| self.get(c, i.a);
        let b = |c: &mut Code| {
            if second {
                self.get(c, i.b)
            } else {
                c.add(I::I64Const(near));
            }
        };
        match op {
            Alu::HighPlain => {
                let half = [I::I64Const(32), I::I64ShrU];
                let low = [I::I64Const(0xffff_ffff), I::I64And];
                // The product of the low half of one and the high half of the other, and what the low halves carry
                a(c);
                c.all(&low);
                b(c);
                c.all(&low).add(I::I64Mul).all(&half);
                a(c);
                c.all(&half);
                b(c);
                c.all(&low).all(&[I::I64Mul, I::I64Add, I::LocalSet(A)]);
                a(c);
                c.all(&low);
                b(c);
                c.all(&half).all(&[I::I64Mul, I::LocalGet(A)]).all(&low).all(&[I::I64Add]).all(&half);
                c.add(I::LocalGet(A)).all(&half).add(I::I64Add);
                a(c);
                c.all(&half);
                b(c);
                c.all(&half).all(&[I::I64Mul, I::I64Add]);
            }
            Alu::Div | Alu::DivPlain | Alu::Rem | Alu::RemPlain => {
                let signed = matches!(op, Alu::Div | Alu::Rem);
                b(c);
                c.all(&[I::I64Eqz, I::If(BlockType::Result(ValType::I64))]);
                if matches!(op, Alu::Div | Alu::DivPlain) {
                    c.add(I::I64Const(-1));
                } else {
                    a(c);
                }
                c.add(I::Else);
                if signed {
                    // The one result that is too large for WebAssembly is among these.
                    b(c);
                    c.all(&[I::I64Const(-1), I::I64Eq, I::If(BlockType::Result(ValType::I64)), I::I64Const(0)]);
                    if op == Alu::Div {
                        a(c);
                        c.add(I::I64Sub);
                    }
                    c.add(I::Else);
                }
                a(c);
                b(c);
                c.add(match op {
                    Alu::Div => I::I64DivS,
                    Alu::DivPlain => I::I64DivU,
                    Alu::Rem => I::I64RemS,
                    _ => I::I64RemU,
                });
                if signed {
                    c.add(I::End);
                }
                c.add(I::End);
            }
            _ => {
                a(c);
                b(c);
                c.add(match op {
                    Alu::Add => I::I64Add,
                    Alu::Sub => I::I64Sub,
                    Alu::Left => I::I64Shl,
                    Alu::Less => I::I64LtS,
                    Alu::Below => I::I64LtU,
                    Alu::Xor => I::I64Xor,
                    Alu::Right => I::I64ShrU,
                    Alu::RightSigned => I::I64ShrS,
                    Alu::Or => I::I64Or,
                    Alu::And => I::I64And,
                    _ => I::I64Mul,
                });
                if matches!(op, Alu::Less | Alu::Below) {
                    c.add(I::I64ExtendI32U);
                }
            }
        }
        self.set(c, i.to);
    }

    fn word(&self, c: &mut Code, i: &Instruction, op: Alu, second: bool) {
        let a = |c: &mut Code| self.get_32(c, i.a);
        let b = |c: &mut Code| {
            if second {
                self.get_32(c, i.b)
            } else {
                c.add(I::I32Const(i.n));
            }
        };
        let plain = match op {
            Alu::Add => I::I32Add,
            Alu::Sub => I::I32Sub,
            Alu::Left => I::I32Shl,
            Alu::Right => I::I32ShrU,
            Alu::RightSigned => I::I32ShrS,
            Alu::Mul => I::I32Mul,
            _ => {
                // In 64 bits nothing is too large, so only 0 is special.
                let signed = matches!(op, Alu::Div | Alu::Rem);
                let wide = if signed { I::I64ExtendI32S } else { I::I64ExtendI32U };
                b(c);
                c.all(&[I::I32Eqz, I::If(BlockType::Result(ValType::I64))]);
                if matches!(op, Alu::Div | Alu::DivPlain) {
                    c.add(I::I64Const(-1));
                } else {
                    a(c);
                    c.add(I::I64ExtendI32S);
                }
                c.add(I::Else);
                a(c);
                c.add(wide.clone());
                b(c);
                c.add(wide);
                c.add(match op {
                    Alu::Div => I::I64DivS,
                    Alu::DivPlain => I::I64DivU,
                    Alu::Rem => I::I64RemS,
                    _ => I::I64RemU,
                });
                c.all(&[I::I32WrapI64, I::I64ExtendI32S, I::End]);
                return self.set(c, i.to);
            }
        };
        a(c);
        b(c);
        c.add(plain).add(I::I64ExtendI32S);
        self.set(c, i.to);
    }

    fn atomic(&self, c: &mut Code, i: &Instruction, n: u8, short: bool, pc: u64, back: usize) {
        let at = memory(RAM_AT as u64, if short { 2 } else { 3 });
        let size = if short { 4 } else { 8 };
        let store = if short { I::I64Store32(at) } else { I::I64Store(at) };
        let load = if short { I::I64Load32S(at) } else { I::I64Load(at) };
        let reserve = |c: &mut Code, on: i64| {
            c.all(&[I::I32Const(0), I::I64Const(on), I::I64Store(state!(reserved))]);
        };
        let place = [I::LocalGet(B), I::I64Const(RAM as i64), I::I64Add];
        self.address(c, i, 0, size, pc, back);
        match n {
            2 => {
                c.add(load);
                self.set(c, i.to);
                c.add(I::I32Const(0)).all(&place).add(I::I64Store(state!(place)));
                reserve(c, 1);
            }
            3 => {
                c.add(I::Drop).all(&place).all(&[I::I32Const(0), I::I64Load(state!(place)), I::I64Eq]);
                c.all(&[I::I32Const(0), I::I64Load(state!(reserved)), I::I32WrapI64, I::I32And, I::I64ExtendI32U]);
                c.all(&[I::LocalTee(A), I::I32WrapI64, I::If(BlockType::Empty), I::LocalGet(B), I::I32WrapI64]);
                self.get(c, i.b);
                c.all(&[store, I::End, I::LocalGet(A), I::I64Const(1), I::I64Xor]);
                self.set(c, i.to);
                reserve(c, 0);
            }
            _ => {
                c.all(&[load, I::LocalSet(A), I::LocalGet(B), I::I32WrapI64]);
                if n != 1 {
                    c.add(I::LocalGet(A));
                }
                self.get(c, i.b);
                match n {
                    0 => c.add(I::I64Add),
                    4 => c.add(I::I64Xor),
                    8 => c.add(I::I64Or),
                    12 => c.add(I::I64And),
                    _ => c,
                };
                c.all(&[store, I::LocalGet(A)]);
                self.set(c, i.to);
                reserve(c, 0);
            }
        }
    }

    /// `back` is how many instructions of the block there are from this one on.
    fn step(&self, c: &mut Code, pc: u64, i: &Instruction, back: usize) {
        let near = i.n as i64;
        let after = pc.wrapping_add(i.size as u64) as i64;
        match i.what {
            _ if way(pc, i) == Way::Ends && !matches!(i.what, What::Jump | What::JumpTo) => {
                self.end(c, said::STEP, pc, back);
            }
            What::Alu(op, second) => self.alu(c, i, op, second),
            What::Word(op, second) => self.word(c, i, op, second),
            What::Upper => {
                c.add(I::I64Const(near));
                self.set(c, i.to);
            }
            What::Here => {
                c.add(I::I64Const((pc as i64).wrapping_add(near)));
                self.set(c, i.to);
            }
            What::Load(size, zeros) => {
                self.address(c, i, near, size, pc, back);
                let at = memory(RAM_AT as u64, 0);
                c.add(match (size, zeros) {
                    (1, true) => I::I64Load8U(at),
                    (1, false) => I::I64Load8S(at),
                    (2, true) => I::I64Load16U(at),
                    (2, false) => I::I64Load16S(at),
                    (4, true) => I::I64Load32U(at),
                    (4, false) => I::I64Load32S(at),
                    _ => I::I64Load(at),
                });
                self.set(c, i.to);
            }
            What::Store(size) => {
                self.address(c, i, near, size, pc, back);
                self.get(c, i.b);
                let at = memory(RAM_AT as u64, 0);
                c.add(match size {
                    1 => I::I64Store8(at),
                    2 => I::I64Store16(at),
                    4 => I::I64Store32(at),
                    _ => I::I64Store(at),
                });
            }
            What::Atomic(n, short) => self.atomic(c, i, n, short, pc, back),
            What::Branch(test) => {
                // The condition stays for what comes next.
                self.get(c, i.a);
                self.get(c, i.b);
                c.add(match test {
                    Test::Same => I::I64Eq,
                    Test::Other => I::I64Ne,
                    Test::Less => I::I64LtS,
                    Test::NotLess => I::I64GeS,
                    Test::Below => I::I64LtU,
                    Test::NotBelow => I::I64GeU,
                });
            }
            What::Jump if i.to == 0 => {}
            What::Jump => {
                c.add(I::I64Const(after));
                self.set(c, i.to);
                self.end(c, said::ON, pc.wrapping_add(near as u64), 0);
            }
            What::JumpTo => {
                self.get(c, i.a);
                c.all(&[I::I64Const(near), I::I64Add, I::I64Const(-2), I::I64And, I::LocalSet(TO)]);
                c.add(I::I64Const(after));
                self.set(c, i.to);
                self.go(c, said::ON, 0);
            }
            _ => {}
        }
    }
}

impl Blocks for Writer {
    fn next(&self, block: usize) -> &[usize] {
        &self.blocks[block].next
    }

    fn is_table(&self, _: usize) -> bool {
        false
    }

    fn turn(&mut self, block: usize, code: &mut Code) {
        code.all(&[I::LocalGet(LEFT), I::I64Const(0), I::I64LeS]);
        code.open_if();
        self.end(code, said::END, self.blocks[block].start, 0);
        code.close();
    }

    fn block(&mut self, block: usize, code: &mut Code) {
        let b = &self.blocks[block];
        let count = b.steps.len();
        if count == 0 {
            return self.end(code, said::ON, b.start, 0);
        }
        code.all(&[I::LocalGet(LEFT), I::I64Const(count as i64), I::I64Sub, I::LocalSet(LEFT)]);
        b.steps.iter().enumerate().for_each(|(n, (pc, i))| self.step(code, *pc, i, count - n));
    }

    fn leave(&mut self, block: usize, code: &mut Code) {
        self.end(code, said::ON, self.blocks[block].start, 0);
    }
}

/// Which registers an instruction reads, and which it writes
fn uses(i: &Instruction) -> ([u8; 2], u8) {
    match i.what {
        What::Alu(_, true) | What::Word(_, true) | What::Atomic(..) => ([i.a, i.b], i.to),
        What::Alu(..) | What::Word(..) | What::Load(..) | What::JumpTo => ([i.a, 0], i.to),
        What::Store(_) | What::Branch(_) => ([i.a, i.b], 0),
        What::Upper | What::Here | What::Jump => ([0, 0], i.to),
        _ => ([0, 0], 0),
    }
}

/// Makes a module for the code at `start`. `units` is all of the memory.
pub fn part(units: &Units, start: u64) -> Option<Part> {
    let blocks = blocks(units, start);
    let (mut used, mut written) = (BTreeSet::new(), BTreeSet::new());
    for (_, i) in blocks.iter().flat_map(|b| &b.steps) {
        let (reads, writes) = uses(i);
        used.extend(reads);
        written.insert(writes);
    }
    used.extend(&written);
    used.remove(&0);
    written.remove(&0);
    // A part that can't do its first instruction is of no use.
    if way(start, &blocks[0].steps[0].1) == Way::Ends && !matches!(blocks[0].steps[0].1.what, What::Jump | What::JumpTo)
    {
        return None;
    }
    let mut locals = [None; 32];
    used.iter().enumerate().for_each(|(i, n)| locals[*n as usize] = Some(FIRST + i as u32));
    let numbers = FIRST + used.len() as u32;
    let mut w = Writer { blocks, locals, says: numbers };
    let mut c = Code::default();
    2u32.encode(&mut c.bytes);
    for (n, ty) in [(numbers, ValType::I64), (1u32, ValType::I32)] {
        n.encode(&mut c.bytes);
        ty.encode(&mut c.bytes);
    }
    let left = memory(offset_of!(Shared, left) as u64, 3);
    c.all(&[I::I32Const(0), I::I64Load(left), I::LocalTee(LEFT), I::LocalSet(BEGAN)]);
    for n in &used {
        c.all(&[I::I32Const(0), I::I64Load(memory(register(*n), 3))]);
        w.set(&mut c, *n);
    }
    c.open(Label::End(0));
    // A loop looks at this by itself.
    if !w.blocks.iter().any(|b| b.next.contains(&0)) {
        w.turn(0, &mut c);
    }
    let count = w.blocks.len();
    write(&mut w, count, &mut c);
    c.close();
    for n in &written {
        c.add(I::I32Const(0));
        w.get(&mut c, *n);
        c.add(I::I64Store(memory(register(*n), 3)));
    }
    c.all(&[I::I32Const(0), I::LocalGet(TO), I::I64Store(state!(pc))]);
    c.all(&[I::I32Const(0), I::LocalGet(LEFT), I::I64Store(left)]);
    c.all(&[I::I32Const(0), I::I32Const(0), I::I64Load(state!(done)), I::LocalGet(BEGAN), I::I64Add]);
    c.all(&[I::LocalGet(LEFT), I::I64Sub, I::I64Store(state!(done))]);
    // Whether there is a part for the new place
    c.all(&[I::LocalGet(w.says), I::I32Const(said::ON), I::I32Eq]);
    c.open_if();
    c.all(&[I::LocalGet(TO), I::I32WrapI64, I::I32Const(1), I::I32ShrU, I::I32Const(JUMP_ITEMS as i32 - 1), I::I32And]);
    c.all(&[I::I32Const(4), I::I32Shl, I::LocalTee(w.says), I::I64Load(memory(JUMPS as u64, 3))]);
    c.all(&[I::LocalGet(TO), I::I64Eq]);
    c.open_if();
    c.all(&[I::LocalGet(w.says), I::I32Load(memory(JUMPS as u64 + 8, 2))]);
    c.add(I::ReturnCallIndirect { type_index: KERNEL_TYPE, table_index: 0 });
    c.close();
    c.all(&[I::I32Const(said::ON), I::LocalSet(w.says)]);
    c.close();
    c.all(&[I::LocalGet(w.says), I::End]);

    let mut from: Vec<(u32, Vec<u16>)> = vec![];
    let all: BTreeSet<u32> = w
        .blocks
        .iter()
        .flat_map(|b| &b.steps)
        .flat_map(|(pc, i)| {
            let at = (pc.wrapping_sub(RAM) / 2) as u32;
            at..at + i.size as u32 / 2
        })
        .collect();
    for at in all {
        let unit = units.get(at)?;
        match from.last_mut() {
            Some((start, all)) if *start + all.len() as u32 == at => all.push(unit),
            _ => from.push((at, vec![unit])),
        }
    }
    Some(Part { wasm: module(&[], KERNEL_TYPE, &c.bytes), from })
}
