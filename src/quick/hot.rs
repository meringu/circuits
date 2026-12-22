//! Hot parts of programs, as WebAssembly modules for the engine of the host.
//!
//! A part starts at some place in the prepared code and has everything that can be reached from there without a call or a
//! return. The items of the stack are locals in it, and go to the memory of the computer only when it is left. It can be left
//! before any step, and then the state is what `steps.rs` would have, so that this can go on, or another part. Only after an
//! error of the program its stack is an old one, as nobody goes on with that.
//!
//! There are two forms. An `Entry` is started from here, at any place, and takes the items from memory. A `Function` starts
//! where a function of the program starts, and only other parts call it: it gets its parameters and gives its results as
//! WebAssembly has them. If it has to be left, all that called it are left too, and each writes its own items.

use super::flow::{Blocks, Code, Label, write};
use super::steps::{Step, has_one, shape, step_at};
use super::{INDIRECT, INDIRECT_ITEMS, RAM_AT, SLOTS, Shared};
use crate::machine::RAM;
use prepare::steps::{HEADER, RESULTS, cause, help, step};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::mem::offset_of;
use wasm_encoder::{
    CodeSection, Encode, EntityType, ExportKind, ExportSection, FunctionSection, ImportSection, Instruction as I,
    MemArg, MemArgTarget, MemoryType, Module, RefType, TableType, TypeSection, ValType,
};

/// What a part says when it ends
pub mod said {
    /// It did as many steps as it should.
    pub const END: i32 = 1;
    /// `enter` ends, and `why` has what it says.
    pub const LEAVE: i32 = 2;
    /// The state is somewhere else in the program, or for a part of the kernel, at some place where there can be another one.
    pub const ON: i32 = 3;
    /// The function in the slot `want` has no code yet.
    pub const MISSING: i32 = 4;
    /// The same, for an indirect call: `want` has the place and `shape` the rest of a `Target`.
    pub const MISSING_INDIRECT: i32 = 5;
    /// The next instruction of the kernel is nothing for a part.
    pub const STEP: i32 = 6;
}

/// More steps than that aren't put in one part.
const MOST_STEPS: usize = 6000;

/// A function that is called: its place, how many parameters and results it has, and where its link goes
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub at: u32,
    pub params: u32,
    pub results: u32,
    pub link: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Form {
    Function(Target),
    /// Its place, and how many items there are from the first local on
    Entry(u32, u32),
    /// A place in the kernel. `kernel.rs` makes these.
    Kernel(u64),
}

/// Reads the prepared code
pub struct Units<'a> {
    pub ram: &'a [u8],
    pub start: usize,
}

impl Units<'_> {
    pub fn get(&self, at: u32) -> Option<u16> {
        let at = self.start + at as usize * 2;
        Some(u16::from_le_bytes(self.ram.get(at..at + 2)?.try_into().ok()?))
    }

    fn four(&self, at: u32) -> Option<u64> {
        let at = self.start + at as usize * 2;
        Some(u64::from_le_bytes(self.ram.get(at..at + 8)?.try_into().ok()?))
    }

    /// How many results the function at a place has, if that is there. `prepare` says where.
    pub fn results(&self, at: u32) -> Option<u32> {
        let header = |unit: Option<u16>| unit.filter(|u| u & HEADER != 0).map(|u| (u & !HEADER) as u32);
        let first = self.four(at)?;
        if first as u32 == step::HOST as u32 | (help::PREPARE as u32) << 16 {
            return header(Some((first >> 32) as u16));
        }
        if let results @ Some(_) = at.checked_sub(1).and_then(|at| header(self.get(at))) {
            return results;
        }
        if first as u8 as u16 != step::FAR {
            return None;
        }
        header(self.get(at.wrapping_add((first >> 32) as u32).wrapping_sub(1)))
    }
}

#[derive(Clone, Copy)]
struct At {
    at: u32,
    first: u64,
    step: Step,
    /// How many items there are before it
    height: u32,
}

struct Block {
    steps: Vec<At>,
    next: Vec<usize>,
}

pub struct Part {
    pub wasm: Vec<u8>,
    /// The code that it was made from: places, and the units there
    pub from: Vec<(u32, Vec<u16>)>,
}

/// What the code needs to know about each step: where it goes from there, and with how many items
fn ways(units: &Units, s: &At) -> Option<Vec<(u32, u32)>> {
    let (h, n, next) = (s.height, s.step.n, s.at + s.step.size);
    let far = |by: u32| s.at.wrapping_add(by);
    let short = |left: u32| {
        let height = s.first as u32 >> 8 & 255;
        (far((s.first >> 16) as i16 as u32), if height == 255 { left } else { height })
    };
    let one = |height: Option<u32>| Some(vec![(next, height?)]);
    Some(match s.step.op as u16 {
        step::GET | step::CONST_I32 | step::CONST_32 | step::CONST_I64 | step::CONST_64 | 0x3f | step::GLOBAL_GET => {
            return one(Some(h + 1));
        }
        step::SET | step::GLOBAL_SET | 0x1a => return one(h.checked_sub(1)),
        step::TEE | 0x28..=0x35 => return one(h.checked_sub(1).map(|_| h)),
        step::SELECT | 0x36..=0x3e => {
            return one(h.checked_sub(if s.step.op as u16 == step::SELECT { 3 } else { 2 }))
                .map(|w| if s.step.op as u16 == step::SELECT { vec![(w[0].0, w[0].1 + 1)] } else { w });
        }
        step::COPY | step::FILL => return one(h.checked_sub(3)),
        0x45..=0x5a | 0x67..=0x8a | 0xa7 | 0xac | 0xc0..=0xc4 => {
            return one(h.checked_sub(if has_one(s.step.op) { 1 } else { 2 }).map(|h| h + 1));
        }
        step::UNLESS => vec![(next, h.checked_sub(1)?), short(h - 1)],
        step::BR_IF => vec![short(h.checked_sub(1)?), (next, h - 1)],
        step::BR => vec![short(h)],
        step::FAR => vec![(far((s.first >> 32) as u32), (s.first >> 16) as u32 & 0xffff)]
            .into_iter()
            .map(|(to, base)| h.checked_sub(n).map(|_| (to, base + n)))
            .collect::<Option<_>>()?,
        step::BR_TABLE => {
            let most = (s.first >> 16) as u32;
            if most > 4000 {
                return None;
            }
            let h = h.checked_sub(1)?;
            (0..=most).map(|i| (s.at + 3 + i * 4, h)).collect()
        }
        step::CALL => {
            let results = units.results((s.first >> 32) as u32);
            return match results {
                Some(r) => one(h.checked_sub(n).map(|h| h + r)),
                None => Some(vec![]),
            };
        }
        step::CALL_INDIRECT => {
            let results = (s.first >> 16) as u32 >> RESULTS & 15;
            return if results == 15 { Some(vec![]) } else { one(h.checked_sub(n + 1).map(|h| h + results)) };
        }
        // `return`, `return_call`, calls of the kernel, and errors
        _ => vec![],
    })
}

/// Whether a step is always the last one of a block
fn ends(op: u8) -> bool {
    matches!(
        op as u16,
        step::UNLESS
            | step::BR_IF
            | step::BR
            | step::FAR
            | step::BR_TABLE
            | step::RETURN
            | step::RETURN_CALL
            | step::HOST
    )
}

/// The place of each block, and how many items there are at its start
type Places = Vec<(u32, u32)>;

/// Finds the blocks that can be reached. Nothing if the code makes no sense.
fn blocks(units: &Units, start: u32, height: u32) -> Option<(Vec<Block>, Places)> {
    let mut found: BTreeMap<u32, (At, Vec<(u32, u32)>)> = BTreeMap::new();
    let (mut heads, mut open) = (BTreeSet::from([start]), vec![(start, height)]);
    let mut heights = HashMap::from([(start, height)]);
    while let Some((at, height)) = open.pop() {
        if found.contains_key(&at) {
            continue;
        }
        if found.len() == MOST_STEPS {
            return None;
        }
        let first = units.four(at)?;
        let s = At { at, first, step: step_at(first), height };
        let to = ways(units, &s)?;
        for (place, h) in &to {
            if *heights.entry(*place).or_insert(*h) != *h || *h > 1000 {
                return None;
            }
            open.push((*place, *h));
            if ends(s.step.op) {
                heads.insert(*place);
            }
        }
        found.insert(at, (s, to));
    }
    let number: HashMap<u32, usize> = std::iter::once(start)
        .chain(heads.iter().copied().filter(|h| *h != start))
        .enumerate()
        .map(|(i, at)| (at, i))
        .collect();
    let mut all: Vec<(u32, usize)> = number.iter().map(|(at, i)| (*at, *i)).collect();
    all.sort_by_key(|a| a.1);
    let blocks = all.iter().map(|(at, _)| {
        let (mut at, mut steps) = (*at, vec![]);
        loop {
            let (s, to) = &found[&at];
            steps.push(*s);
            let last = to.len() != 1 || ends(s.step.op) || number.contains_key(&to[0].0);
            if last {
                return Block { steps, next: to.iter().map(|(to, _)| number[to]).collect() };
            }
            at = to[0].0;
        }
    });
    let blocks = blocks.collect();
    Some((blocks, all.iter().map(|(at, _)| (*at, heights[at])).collect()))
}

// The locals that both forms have: the first local's place in the stack, and how much of the host's own stack is left
const FP: u32 = 0;
const ROOM: u32 = 1;
/// The link, which only a `Function` gets like this
const LINK: u32 = 2;

struct Writer<'a> {
    units: &'a Units<'a>,
    form: Form,
    blocks: Vec<Block>,
    places: Places,
    /// How many of the items are parameters, and the first local for the others
    params: u32,
    others: u32,
    /// Locals: two numbers of 64 bits, and of 32 bits what it says, where the items go, the memory, the globals and the
    /// length of the stack, and with 64 bits the size of the memory
    temporary: [u32; 2],
    says: u32,
    items: u32,
    memory: u32,
    globals: u32,
    most: u32,
    size: u32,
    /// How much of the host's stack this one may need
    cost: i32,
    /// How many steps are in the loop that starts with a block
    turns: HashMap<usize, i64>,
    types: Vec<(u32, u32)>,
    /// The number of the slot for each function that is called
    slots: &'a mut dyn FnMut(Target) -> u32,
}

pub fn memory(offset: u64, align: u32) -> MemArg {
    MemArg { offset, align, target: MemArgTarget::Memory(0), ordering: None }
}

/// A number in what is shared with the code, of which some instructions read only the lower half
macro_rules! shared {
    ($field:ident) => {
        memory(offset_of!(Shared, $field) as u64, 2)
    };
    (state $field:ident) => {
        memory((offset_of!(Shared, state) + offset_of!(super::State, $field)) as u64, 2)
    };
}

/// What has to be added to an address of the computer to get the one in the module's memory
const MOVE: i32 = (RAM_AT as i64 - RAM as i64) as i32;

impl Writer<'_> {
    fn item(&self, i: u32) -> u32 {
        if i < self.params { LINK + 1 + i } else { self.others + i - self.params }
    }

    fn get(&self, c: &mut Code, i: u32) {
        c.add(I::LocalGet(self.item(i)));
    }

    fn set(&self, c: &mut Code, i: u32) {
        c.add(I::LocalSet(self.item(i)));
    }

    /// An item as a number of 32 bits
    fn get_32(&self, c: &mut Code, i: u32) {
        self.get(c, i);
        c.add(I::I32WrapI64);
    }

    fn set_32(&self, c: &mut Code, i: u32) {
        c.add(I::I64ExtendI32U);
        self.set(c, i);
    }

    /// Leaves the code with `items` items, before the step at a place, or after it with fewer items.
    fn exit(&self, c: &mut Code, says: i32, at: u32, items: u32, sp: u32) {
        c.all(&[I::I32Const(0), I::I64Const(at as i64), I::I64Store(shared!(state at))]);
        c.all(&[I::I32Const(0), I::LocalGet(FP), I::I64ExtendI32U, I::I64Store(shared!(state fp))]);
        c.all(&[I::I32Const(0), I::LocalGet(FP), I::I32Const(sp as i32), I::I32Add]);
        c.all(&[I::I64ExtendI32U, I::I64Store(shared!(state sp))]);
        c.all(&[I::I32Const(says), I::LocalSet(self.says)]);
        c.go(Label::End(items as usize));
    }

    fn find_items(&self, c: &mut Code) {
        c.all(&[I::I32Const(0), I::I32Load(shared!(state stack)), I::I32Const(MOVE), I::I32Add]);
        c.all(&[I::LocalGet(FP), I::I32Const(3), I::I32Shl, I::I32Add, I::LocalSet(self.items)]);
    }

    /// Ends with an error of the program. It can't go on, so its stack isn't written.
    fn fail(&self, c: &mut Code, why: u64, s: &At) {
        c.all(&[I::I32Const(0), I::I64Const(why as i64), I::I64Store(shared!(why))]);
        c.all(&[I::I32Const(0), I::I64Const(s.at as i64), I::I64Store(shared!(state at))]);
        c.all(&[I::I32Const(said::LEAVE), I::LocalSet(self.says)]);
        c.go(Label::End(0));
    }

    /// Ends with an error if the number on the stack isn't 0.
    fn fails_if(&self, c: &mut Code, why: u64, s: &At) {
        c.open_if();
        self.fail(c, why, s);
        c.close();
    }

    /// Ends if all steps are used up, and takes some away otherwise. So it always gets a little further.
    fn count(&self, c: &mut Code, at: u32, height: u32, steps: i64) {
        c.all(&[I::I32Const(0), I::I64Load(shared!(left)), I::LocalTee(self.temporary[0])]);
        c.all(&[I::I64Const(0), I::I64LeS]);
        c.open_if();
        self.exit(c, said::END, at, height, height);
        c.close();
        c.all(&[I::I32Const(0), I::LocalGet(self.temporary[0]), I::I64Const(steps), I::I64Sub]);
        c.add(I::I64Store(shared!(left)));
    }

    /// Leaves the address in the module's memory for a load or store on the stack, after a look at the size.
    fn address(&self, c: &mut Code, s: &At, item: u32, size: u8) {
        let at = self.temporary[0];
        self.get(c, item);
        if s.step.n != 0 {
            c.all(&[I::I64Const(s.step.n as i64), I::I64Add]);
        }
        c.all(&[I::LocalTee(at), I::I64Const(size as i64), I::I64Add, I::LocalGet(self.size), I::I64GtU]);
        self.fails_if(c, cause::MEMORY, s);
        c.all(&[I::LocalGet(at), I::I32WrapI64, I::LocalGet(self.memory), I::I32Add]);
    }

    fn number(&mut self, c: &mut Code, s: &At) {
        let (op, h) = (s.step.op, s.height);
        // Which sizes its values and its result have
        let (narrow, narrow_result) = match op {
            0x45..=0x4f | 0x67..=0x78 | 0xc0 | 0xc1 => (true, true),
            0x50..=0x5a | 0xa7 => (false, true),
            0xac => (true, false),
            _ => (false, false),
        };
        let one = has_one(op);
        let get = |c: &mut Code, i: u32| if narrow { self.get_32(c, i) } else { self.get(c, i) };
        if let 0x6d..=0x70 | 0x7f..=0x82 = op {
            get(c, h - 1);
            c.add(if narrow { I::I32Eqz } else { I::I64Eqz });
            self.fails_if(c, cause::DIVIDE, s);
        }
        if let 0x6d | 0x7f = op {
            get(c, h - 1);
            c.all(&if narrow { [I::I32Const(-1), I::I32Eq] } else { [I::I64Const(-1), I::I64Eq] });
            get(c, h - 2);
            c.all(&if narrow { [I::I32Const(i32::MIN), I::I32Eq] } else { [I::I64Const(i64::MIN), I::I64Eq] });
            c.add(I::I32And);
            self.fails_if(c, cause::OVERFLOW, s);
        }
        if !one {
            get(c, h - 2);
        }
        get(c, h - 1);
        // These steps have the same numbers as in WebAssembly.
        c.plain(op);
        let to = if one { h - 1 } else { h - 2 };
        if narrow_result { self.set_32(c, to) } else { self.set(c, to) }
    }

    fn type_of(&mut self, params: u32, results: u32) -> u32 {
        let known = self.types.iter().position(|t| *t == (params, results));
        known.unwrap_or_else(|| {
            self.types.push((params, results));
            self.types.len() - 1
        }) as u32
            + FIRST_TYPE
    }

    /// Whether a call from here has no room in the stack of the program or that of the host. `link` is on the stack, counted
    /// from the first local.
    fn lacks_room(&self, c: &mut Code) {
        c.all(&[I::LocalGet(FP), I::I32Add, I::LocalGet(self.most), I::I32GeS]);
        c.all(&[I::LocalGet(ROOM), I::I32Const(self.cost), I::I32LtS, I::I32Or]);
    }

    /// Calls the function whose number in the table is in `says`. `h` is where its parameters end.
    fn call(&mut self, c: &mut Code, s: &At, h: u32, params: u32, results: u32) {
        let base = h - params;
        c.all(&[I::LocalGet(FP), I::I32Const(base as i32), I::I32Add]);
        c.all(&[I::LocalGet(ROOM), I::I32Const(self.cost), I::I32Sub]);
        c.all(&[I::LocalGet(FP), I::I64ExtendI32U, I::I64Const(32), I::I64Shl]);
        c.all(&[I::I64Const((s.at + s.step.size) as i64), I::I64Or]);
        (base..h).for_each(|i| self.get(c, i));
        let ty = self.type_of(params, results);
        c.all(&[I::LocalGet(self.says), I::CallIndirect { type_index: ty, table_index: 0 }]);
        (base..base + results).rev().for_each(|i| self.set(c, i));
        c.add(I::LocalTee(self.says));
        c.open_if();
        c.go(Label::End(base as usize));
        c.close();
    }

    /// Puts the number of the function for a slot into `says`. Ends if there is none, or no room for a call. Then the call is
    /// done as a single step, which finds out what is wrong.
    fn find(&mut self, c: &mut Code, s: &At, target: Target) {
        let slot = (self.slots)(target);
        c.add(I::I32Const((target.link + if s.step.op as u16 == step::CALL { s.height - s.step.n } else { 0 }) as i32));
        self.lacks_room(c);
        c.all(&[
            I::I32Const(0),
            I::I32Load(memory(SLOTS as u64 + slot as u64 * 4, 2)),
            I::LocalTee(self.says),
            I::I32Eqz,
        ]);
        c.add(I::I32Or);
        c.open_if();
        c.all(&[I::I32Const(0), I::I64Const(slot as i64), I::I64Store(shared!(want))]);
        self.exit(c, said::MISSING, s.at, s.height, s.height);
        c.close();
    }

    fn indirect(&mut self, c: &mut Code, s: &At) {
        let (h, params, kind) = (s.height, s.step.n, (s.first >> 16) as u32 & 0xffff);
        let results = kind >> RESULTS;
        let [item, _] = self.temporary;
        self.get(c, h - 1);
        c.all(&[I::I32Const(0), I::I64Load(shared!(state entries)), I::I64GeU]);
        self.fails_if(c, cause::TABLE, s);
        self.get_32(c, h - 1);
        c.all(&[I::I32Const(3), I::I32Shl, I::I32Const(0), I::I32Load(shared!(state table)), I::I32Add]);
        c.all(&[I::I32Const(MOVE), I::I32Add, I::I64Load(memory(0, 3)), I::LocalTee(item)]);
        let kind_of = [I::I64Const(32), I::I64ShrU, I::I32WrapI64, I::I32Const(0xffff), I::I32And];
        c.all(&kind_of).all(&[I::I32Const(kind as i32), I::I32Ne]);
        c.open_if();
        c.add(I::LocalGet(item)).all(&kind_of).add(I::I32Eqz);
        c.open_if();
        c.add(I::I32Const(0));
        self.get(c, h - 1);
        c.all(&[I::I64Const(8), I::I64Shl, I::I64Const(cause::EMPTY as i64), I::I64Or, I::I64Store(shared!(why))]);
        c.all(&[I::I32Const(said::LEAVE), I::LocalSet(self.says)]);
        c.go(Label::End(0));
        c.close();
        self.fail(c, cause::TYPE, s);
        c.close();
        // The functions that were called like this, each in one place that depends on its own
        let found = self.temporary[1];
        c.all(&[I::LocalGet(item), I::I32WrapI64, I::I32Const(INDIRECT_ITEMS as i32 - 1), I::I32And]);
        c.all(&[I::I32Const(3), I::I32Shl, I::I64Load(memory(INDIRECT as u64, 3)), I::LocalTee(found)]);
        c.all(&[I::I64Const(32), I::I64ShrU, I::I32WrapI64, I::LocalTee(self.says), I::I32Eqz]);
        c.all(&[I::LocalGet(found), I::I32WrapI64, I::LocalGet(item), I::I32WrapI64, I::I32Ne, I::I32Or]);
        c.all(&[I::LocalGet(item), I::I64Const(48), I::I64ShrU, I::I32WrapI64]);
        c.all(&[I::I32Const((h - 1 - params) as i32), I::I32Add]);
        self.lacks_room(c);
        c.add(I::I32Or);
        c.open_if();
        c.all(&[I::I32Const(0), I::LocalGet(item), I::I64Store(shared!(want))]);
        c.all(&[I::I32Const(0), I::I64Const((params | results << 16) as i64), I::I64Store(shared!(shape))]);
        self.exit(c, said::MISSING_INDIRECT, s.at, h, h);
        c.close();
        self.call(c, s, h - 1, params, results);
    }

    fn step(&mut self, c: &mut Code, s: &At) {
        let (h, n, op) = (s.height, s.step.n, s.step.op);
        match op as u16 {
            step::GET => {
                self.get(c, n);
                self.set(c, h);
            }
            step::SET | step::TEE => {
                self.get(c, h - 1);
                self.set(c, n);
            }
            step::CONST_I32 | step::CONST_32 => {
                c.add(I::I64Const(n as i64));
                self.set(c, h);
            }
            step::CONST_I64 => {
                c.add(I::I64Const(n as i32 as i64));
                self.set(c, h);
            }
            step::CONST_64 => {
                let last = self.units.get(s.at + 4).expect("it was read") as u64;
                c.add(I::I64Const((s.first >> 16 | last << 48) as i64));
                self.set(c, h);
            }
            0x1a => {}
            step::SELECT => {
                self.get(c, h - 3);
                self.get(c, h - 2);
                self.get_32(c, h - 1);
                c.add(I::Select);
                self.set(c, h - 3);
            }
            0x3f => {
                c.all(&[I::LocalGet(self.size), I::I64Const(16), I::I64ShrU]);
                self.set(c, h);
            }
            step::GLOBAL_GET => {
                c.all(&[I::LocalGet(self.globals), I::I64Load(memory(n as u64 * 8, 3))]);
                self.set(c, h);
            }
            step::GLOBAL_SET => {
                c.add(I::LocalGet(self.globals));
                self.get(c, h - 1);
                c.add(I::I64Store(memory(n as u64 * 8, 3)));
            }
            0x28..=0x35 => {
                let (size, _, short) = shape(op);
                self.address(c, s, h - 1, size);
                c.plain(op);
                memory(0, 0).encode(&mut c.bytes);
                if op == 0x28 || short || matches!(op, 0x2d | 0x2f) {
                    self.set_32(c, h - 1)
                } else {
                    self.set(c, h - 1)
                }
            }
            0x36..=0x3e => {
                let size = shape(op).0;
                self.address(c, s, h - 2, size);
                if matches!(op, 0x36 | 0x3a | 0x3b) {
                    self.get_32(c, h - 1)
                } else {
                    self.get(c, h - 1)
                }
                c.plain(op);
                memory(0, 0).encode(&mut c.bytes);
            }
            step::COPY | step::FILL => {
                let copies = op as u16 == step::COPY;
                for from in if copies { vec![h - 3, h - 2] } else { vec![h - 3] } {
                    self.get(c, from);
                    self.get(c, h - 1);
                    c.all(&[I::I64Add, I::LocalGet(self.size), I::I64GtU]);
                    self.fails_if(c, cause::MEMORY, s);
                }
                let address = |c: &mut Code, i: u32| {
                    self.get_32(c, i);
                    c.all(&[I::LocalGet(self.memory), I::I32Add]);
                };
                address(c, h - 3);
                if copies {
                    address(c, h - 2)
                } else {
                    self.get_32(c, h - 2)
                }
                self.get_32(c, h - 1);
                c.add(if copies { I::MemoryCopy { src_mem: 0, dst_mem: 0 } } else { I::MemoryFill(0) });
            }
            0x45..=0x5a | 0x67..=0x8a | 0xa7 | 0xac | 0xc0..=0xc4 => self.number(c, s),
            // The condition or the number stays for what comes next.
            step::UNLESS | step::BR_IF => self.get_32(c, h - 1),
            step::BR_TABLE if (s.first >> 16) as u32 != 0 => self.get_32(c, h - 1),
            step::BR | step::BR_TABLE => {}
            step::FAR => {
                let base = (s.first >> 16) as u32 & 0xffff;
                for i in 0..n {
                    self.get(c, h - n + i);
                    self.set(c, base + i);
                }
            }
            step::CALL => {
                let (at, link) = ((s.first >> 32) as u32, (s.first >> 16) as u32 & 0xffff);
                let Some(results) = self.units.results(at) else {
                    return self.exit(c, said::ON, s.at, h, h);
                };
                self.find(c, s, Target { at, params: n, results, link });
                self.call(c, s, h, n, results);
            }
            step::CALL_INDIRECT if (s.first >> 16) as u32 >> RESULTS & 15 == 15 => self.exit(c, said::ON, s.at, h, h),
            step::CALL_INDIRECT => self.indirect(c, s),
            step::RETURN => self.back(c, s),
            step::RETURN_CALL => self.replace(c, s),
            step::HOST => {
                let why = cause::HOST | (s.first >> 16 & 0xffff) << 8;
                c.all(&[I::I32Const(0), I::I64Const(why as i64), I::I64Store(shared!(why))]);
                self.exit(c, said::LEAVE, s.at + 2, h, h - n);
            }
            _ => self.fail(c, cause::UNREACHABLE, s),
        }
    }

    fn back(&mut self, c: &mut Code, s: &At) {
        let (h, n) = (s.height, s.step.n);
        if let Form::Function(t) = self.form {
            assert_eq!(t.results, n, "a function has the results that its header says");
            c.add(I::I32Const(0));
            (h - n..h).for_each(|i| self.get(c, i));
            c.add(I::Return);
            return;
        }
        for i in 0..n {
            c.add(I::LocalGet(self.items));
            self.get(c, h - n + i);
            c.add(I::I64Store(memory(i as u64 * 8, 3)));
        }
        let link = (s.first >> 16) as u32 & 0xffff;
        c.add(I::I32Const(0));
        self.get(c, link);
        c.all(&[I::I64Const(0xffff_ffff), I::I64And, I::I64Store(shared!(state at)), I::I32Const(0)]);
        self.get(c, link);
        c.all(&[I::I64Const(32), I::I64ShrU, I::I64Store(shared!(state fp))]);
        c.all(&[I::I32Const(0), I::LocalGet(FP), I::I32Const(n as i32), I::I32Add]);
        c.all(&[I::I64ExtendI32U, I::I64Store(shared!(state sp)), I::I32Const(said::ON), I::Return]);
    }

    /// A call in place of this function
    fn replace(&mut self, c: &mut Code, s: &At) {
        let (h, params, link) = (s.height, s.step.n, (s.first >> 32) as u32 & 0xffff);
        let at = (s.first >> 48) as u32 | (self.units.get(s.at + 4).expect("it was read") as u32) << 16;
        let results = self.units.results(at);
        let Form::Function(t) = self.form else { return self.exit(c, said::ON, s.at, h, h) };
        if results != Some(t.results) {
            return self.exit(c, said::ON, s.at, h, h);
        }
        self.find(c, s, Target { at, params, results: t.results, link });
        c.all(&[I::LocalGet(FP), I::LocalGet(ROOM), I::LocalGet(LINK)]);
        (h - params..h).for_each(|i| self.get(c, i));
        let ty = self.type_of(params, t.results);
        c.all(&[I::LocalGet(self.says), I::ReturnCallIndirect { type_index: ty, table_index: 0 }]);
    }
}

impl Blocks for Writer<'_> {
    fn next(&self, block: usize) -> &[usize] {
        &self.blocks[block].next
    }

    fn is_table(&self, block: usize) -> bool {
        let b = &self.blocks[block];
        b.next.len() > 1 && b.steps.last().is_some_and(|s| s.step.op as u16 == step::BR_TABLE)
    }

    fn turn(&mut self, block: usize, code: &mut Code) {
        let (at, height) = self.places[block];
        let steps = self.turns.get(&block).copied().unwrap_or(1);
        self.count(code, at, height, steps);
    }

    fn block(&mut self, block: usize, code: &mut Code) {
        for s in self.blocks[block].steps.clone() {
            self.step(code, &s);
        }
    }

    fn leave(&mut self, block: usize, code: &mut Code) {
        let (at, height) = self.places[block];
        self.exit(code, said::ON, at, height, height);
    }
}

/// The type of an `Entry`
const ENTRY_TYPE: u32 = 0;
/// The type of a part of the kernel
pub const KERNEL_TYPE: u32 = 1;
const FIRST_TYPE: u32 = 2;

/// Makes a module with the function `part`, or nothing if the code there makes no sense. `slots` gives the number of the
/// slot for a function that it calls.
pub fn part(units: &Units, form: Form, slots: &mut dyn FnMut(Target) -> u32) -> Option<Part> {
    let (start, height, params) = match form {
        Form::Function(t) => (t.at, t.link + 1, t.params),
        Form::Entry(at, height) => (at, height, 0),
        Form::Kernel(pc) => return super::kernel::part(units, pc),
    };
    if height > 1000 || params > height {
        return None;
    }
    let (blocks, places) = blocks(units, start, height)?;
    let steps: usize = blocks.iter().map(|b| b.steps.len()).sum();
    let all = || blocks.iter().flat_map(|b| &b.steps);
    // A `call` leaves its results, of which there can be more than it takes.
    let most_items = all().map(|s| s.height + 1).chain(places.iter().map(|p| p.1)).max().unwrap_or(0).max(height);
    if all().any(|s| {
        let local = matches!(s.step.op as u16, step::GET | step::SET | step::TEE);
        let returns = s.step.op as u16 == step::RETURN;
        let results = matches!(form, Form::Function(t) if t.results != s.step.n);
        local && s.step.n >= s.height
            || returns && (results || s.height < s.step.n || (s.first >> 16) as u32 & 0xffff >= s.height)
            || matches!(s.step.op as u16, step::HOST | step::RETURN_CALL) && s.height < s.step.n
    }) {
        return None;
    }
    // The numbers of items with which it can be left: before calls and at the start of blocks, and below the parameters of a call
    let mut heights: BTreeSet<u32> = places.iter().map(|p| p.1).chain([0]).collect();
    for s in all() {
        match s.step.op as u16 {
            step::CALL => heights.extend([s.height, s.height.saturating_sub(s.step.n)]),
            step::CALL_INDIRECT => heights.extend([s.height, s.height.saturating_sub(s.step.n + 1)]),
            step::HOST | step::RETURN_CALL => heights.extend([s.height]),
            _ => {}
        }
    }
    let fixed = if let Form::Function(_) = form { LINK + 1 + params } else { ROOM + 1 };
    let many = most_items - params;
    let after = fixed + many;
    let mut w = Writer {
        units,
        form,
        params,
        others: fixed,
        temporary: [after, after + 1],
        size: after + 2,
        says: after + 3,
        items: after + 4,
        memory: after + 5,
        globals: after + 6,
        most: after + 7,
        cost: 256 + 16 * most_items as i32 + 4 * steps as i32,
        turns: HashMap::new(),
        blocks,
        places,
        types: vec![],
        slots,
    };
    w.turns = turns(&w.blocks);
    let mut c = Code::default();
    2u32.encode(&mut c.bytes);
    for (n, ty) in [(many + 3, ValType::I64), (5, ValType::I32)] {
        n.encode(&mut c.bytes);
        ty.encode(&mut c.bytes);
    }
    let zero = I::I32Const(0);
    c.all(&[zero.clone(), I::I64Load(shared!(state size)), I::LocalSet(w.size)]);
    for (local, at) in [(w.memory, shared!(state memory)), (w.globals, shared!(state globals))] {
        c.all(&[zero.clone(), I::I32Load(at), I::I32Const(MOVE), I::I32Add, I::LocalSet(local)]);
    }
    c.all(&[zero.clone(), I::I32Load(shared!(state most)), I::LocalSet(w.most)]);
    w.find_items(&mut c);
    if let Form::Function(t) = form {
        c.add(I::LocalGet(LINK));
        w.set(&mut c, t.link);
    } else {
        for i in 0..height {
            c.all(&[I::LocalGet(w.items), I::I64Load(memory(i as u64 * 8, 3))]);
            w.set(&mut c, i);
        }
    }
    heights.iter().for_each(|h| c.open(Label::End(*h as usize)));
    // A loop counts by itself.
    if !w.blocks.iter().any(|b| b.next.contains(&0)) {
        w.count(&mut c, start, height, steps as i64);
    }
    let count = w.blocks.len();
    write(&mut w, count, &mut c);
    let heights: Vec<u32> = heights.into_iter().collect();
    for pair in heights.windows(2).rev() {
        c.close();
        for i in pair[0]..pair[1] {
            c.add(I::LocalGet(w.items));
            w.get(&mut c, i);
            c.add(I::I64Store(memory(i as u64 * 8, 3)));
        }
    }
    // The one for 0
    c.close();
    c.add(I::LocalGet(w.says));
    if let Form::Function(t) = form {
        (0..t.results).for_each(|_| {
            c.add(I::I64Const(0));
        });
    }
    c.add(I::End);

    let used: BTreeSet<u32> =
        w.blocks.iter().flat_map(|b| &b.steps).flat_map(|s| s.at..s.at + s.step.size.max(4)).collect();
    let mut from: Vec<(u32, Vec<u16>)> = vec![];
    for at in used {
        let unit = units.get(at)?;
        match from.last_mut() {
            Some((start, all)) if *start + all.len() as u32 == at => all.push(unit),
            _ => from.push((at, vec![unit])),
        }
    }
    let own = match form {
        Form::Function(t) => w.type_of(t.params, t.results),
        _ => ENTRY_TYPE,
    };
    Some(Part { wasm: module(&w.types, own, &c.bytes), from })
}

/// About how many steps a turn of each loop has: those between its start and the last block that goes back to it, as they
/// are in the code.
fn turns(blocks: &[Block]) -> HashMap<usize, i64> {
    let mut turns = HashMap::new();
    for b in blocks {
        let end = b.steps.last().map_or(0, |s| s.at);
        for &n in &b.next {
            let start = blocks[n].steps[0].at;
            if start <= end {
                let inside = blocks.iter().filter(|b| (start..=end).contains(&b.steps[0].at));
                turns.insert(n, inside.map(|b| b.steps.len() as i64).sum::<i64>().max(1));
            }
        }
    }
    turns
}

pub fn module(types: &[(u32, u32)], own: u32, body: &[u8]) -> Vec<u8> {
    let mut all = TypeSection::new();
    all.ty().function([ValType::I32; 2], [ValType::I32]);
    all.ty().function([], [ValType::I32]);
    for (params, results) in types {
        let mut from = vec![ValType::I32, ValType::I32, ValType::I64];
        let mut to = vec![ValType::I32];
        from.resize(from.len() + *params as usize, ValType::I64);
        to.resize(to.len() + *results as usize, ValType::I64);
        all.ty().function(from, to);
    }
    let mut imports = ImportSection::new();
    let memory = MemoryType { minimum: 0, maximum: None, memory64: false, shared: false, page_size_log2: None };
    imports.import("", "memory", EntityType::Memory(memory));
    let table = TableType { element_type: RefType::FUNCREF, table64: false, minimum: 0, maximum: None, shared: false };
    imports.import("", "table", EntityType::Table(table));
    let mut functions = FunctionSection::new();
    functions.function(own);
    let mut exports = ExportSection::new();
    exports.export("part", ExportKind::Func, 0);
    let mut code = CodeSection::new();
    code.raw(body);
    let mut m = Module::new();
    m.section(&all).section(&imports).section(&functions).section(&exports).section(&code);
    m.finish()
}
