//! A circuit as one flat list of operations. An operation uses only those before it, so running the list once is one
//! tick. What is stored between ticks is in `state` and `memories`.

use crate::value::{self, bits, mask};
use murulang::wasm::{ValTy, op};
use std::collections::HashMap;

pub type Id = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Op {
    Const(u64),
    Input(u32),
    /// What a register holds.
    State(u32),
    /// What a memory holds at an address, before this tick's write.
    Read(u32, Id),
    One(u16, Id),
    Two(u16, Id, Id),
    /// The second if the first isn't 0, otherwise the third.
    Choose(Id, Id, Id),
}

#[derive(Debug, Clone)]
pub struct Input {
    pub name: String,
    /// Its bits.
    pub width: u32,
}

#[derive(Debug, Clone)]
pub struct Register {
    pub name: String,
    pub start: u64,
    pub next: Id,
}

#[derive(Debug, Clone)]
pub struct Memory {
    pub name: String,
    pub item: ValTy,
    pub write: Option<Write>,
}

#[derive(Debug, Clone, Copy)]
pub struct Write {
    pub on: Id,
    pub to: Id,
    pub value: Id,
    /// A bit for each of the 8 bytes that change, or all of them
    pub mask: Option<Id>,
}

impl Write {
    pub fn uses(self) -> impl Iterator<Item = Id> {
        [self.on, self.to, self.value].into_iter().chain(self.mask)
    }
}

#[derive(Debug, Clone)]
pub struct Output {
    pub name: String,
    /// Its bits.
    pub width: u32,
    pub from: Id,
}

#[derive(Debug, Clone, Default)]
pub struct Net {
    pub name: String,
    pub ops: Vec<Op>,
    pub types: Vec<ValTy>,
    pub inputs: Vec<Input>,
    pub state: Vec<Register>,
    pub memories: Vec<Memory>,
    pub outputs: Vec<Output>,
    pub(crate) seen: HashMap<Op, Id>,
}

pub fn uses(op: Op) -> impl Iterator<Item = Id> {
    let all = match op {
        Op::Const(_) | Op::Input(_) | Op::State(_) => [None; 3],
        Op::Read(_, a) | Op::One(_, a) => [Some(a), None, None],
        Op::Two(_, a, b) => [Some(a), Some(b), None],
        Op::Choose(a, b, c) => [Some(a), Some(b), Some(c)],
    };
    all.into_iter().flatten()
}

/// The same operation with other numbers for those that it uses
fn moved(op: Op, new: &dyn Fn(Id) -> Id) -> Op {
    match op {
        Op::Read(m, a) => Op::Read(m, new(a)),
        Op::One(c, a) => Op::One(c, new(a)),
        Op::Two(c, a, b) => Op::Two(c, new(a), new(b)),
        Op::Choose(a, b, c) => Op::Choose(new(a), new(b), new(c)),
        op => op,
    }
}

impl Net {
    pub fn constant(&self, id: Id) -> Option<u64> {
        match self.ops[id as usize] {
            Op::Const(v) => Some(v),
            _ => None,
        }
    }

    pub fn push(&mut self, op: Op, ty: ValTy) -> Id {
        // The same bits can be an `i32` and an `i64`; nothing depends on which one it is but the width.
        if let Some(id) = self.seen.get(&op).filter(|id| self.types[**id as usize] == ty) {
            return *id;
        }
        self.ops.push(op);
        self.types.push(ty);
        let id = self.ops.len() as Id - 1;
        self.seen.insert(op, id);
        id
    }

    pub fn fixed(&mut self, value: u64, ty: ValTy) -> Id {
        self.push(Op::Const(value & mask(bits(ty))), ty)
    }

    /// An operation, or something simpler with the same result.
    pub fn work(&mut self, code: u16, a: Id, b: Option<Id>) -> Id {
        let info = op::info(code);
        let (ka, kb) = (self.constant(a), b.map(|b| self.constant(b)));
        if let (Some(x), None | Some(Some(_))) = (ka, kb) {
            return self.fixed(value::work(code, x, kb.flatten().unwrap_or(0)), info.result);
        }
        let Some(b) = b else { return self.push(Op::One(code, a), info.result) };
        if info.operand == ValTy::F32 {
            // `x + 0` isn't always `x`.
            return self.push(Op::Two(code, a, b), info.result);
        }
        let all = mask(bits(info.operand));
        match (value::name(code), ka, kb.flatten()) {
            ("add" | "or" | "xor", Some(0), _) => return b,
            ("add" | "sub" | "or" | "xor" | "shl" | "shr_s" | "shr_u" | "rotl" | "rotr", _, Some(0)) => return a,
            ("and", Some(0), _) | ("and", _, Some(0)) => return self.fixed(0, info.result),
            ("and", Some(x), _) if x == all => return b,
            ("and", _, Some(y)) if y == all => return a,
            ("and" | "or", ..) if a == b => return a,
            _ => {}
        }
        self.push(Op::Two(code, a, b), info.result)
    }

    pub fn choose(&mut self, test: Id, a: Id, b: Id) -> Id {
        if a == b {
            return a;
        }
        match self.ops[test as usize] {
            Op::Const(0) => b,
            Op::Const(_) => a,
            Op::One(op::I32_EQZ, x) => self.choose(x, b, a),
            _ => self.push(Op::Choose(test, a, b), self.types[a as usize]),
        }
    }

    /// Everything that a later tick or the outside can see.
    pub fn ends(&self) -> Vec<Id> {
        let writes = self.memories.iter().filter_map(|m| m.write).flat_map(Write::uses);
        self.state.iter().map(|r| r.next).chain(self.outputs.iter().map(|o| o.from)).chain(writes).collect()
    }

    fn renumber(&mut self, f: &dyn Fn(Id) -> Id) {
        self.state.iter_mut().for_each(|r| r.next = f(r.next));
        self.outputs.iter_mut().for_each(|o| o.from = f(o.from));
        for w in self.memories.iter_mut().filter_map(|m| m.write.as_mut()) {
            *w = Write { on: f(w.on), to: f(w.to), value: f(w.value), mask: w.mask.map(f) };
        }
    }

    /// The same with two more operations at the start, which are the constants 0 and 1
    pub fn with_bits(&self) -> Net {
        let mut net = self.clone();
        let new = |id: Id| id + 2;
        net.ops = [Op::Const(0), Op::Const(1)].into_iter().chain(self.ops.iter().map(|op| moved(*op, &new))).collect();
        net.types = [ValTy::I32; 2].into_iter().chain(self.types.iter().copied()).collect();
        net.renumber(&new);
        net.seen.clear();
        net
    }

    /// Leaves out the operations that nothing uses.
    pub fn sweep(&mut self) {
        let mut used = vec![false; self.ops.len()];
        self.ends().into_iter().for_each(|id| used[id as usize] = true);
        for i in (0..self.ops.len()).rev().collect::<Vec<_>>() {
            if used[i] {
                uses(self.ops[i]).for_each(|u| used[u as usize] = true);
            }
        }
        let mut new = vec![0; self.ops.len()];
        let (ops, types) = (std::mem::take(&mut self.ops), std::mem::take(&mut self.types));
        self.seen.clear();
        for (i, (op, ty)) in ops.into_iter().zip(types).enumerate().filter(|(i, _)| used[*i]) {
            let n = |id: Id| new[id as usize];
            new[i] = self.push(moved(op, &n), ty);
        }
        self.renumber(&|id| new[id as usize]);
    }
}
