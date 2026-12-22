//! One function

use crate::steps::{help, step};
use crate::{MOST, Module, Room, features, stub, text};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::take;
use wasmparser::{
    BinaryReader, BlockType, FrameKind, FuncToValidate, FuncValidator, FunctionBody, OperatorsReader,
    ValidatorResources,
};

/// A short branch with this instead of the size of the stack leaves it as it is.
const AS_IT_IS: usize = 255;

/// A place in the code that isn't known yet: the unit that goes there, and where the step starts that it is counted from
enum Hole {
    Near(usize),
    Far(usize),
}

/// A block that is open
struct Block {
    /// Where a loop starts
    start: Option<usize>,
    /// What goes to its end
    holes: Vec<Hole>,
    /// The `if` that goes to the `else`
    other: Option<Hole>,
    /// How many locals had a value at its start
    set: usize,
}

struct Writer<'a> {
    module: &'a Module,
    units: Vec<u16>,
    blocks: Vec<Block>,
    /// Where the values of the function start: after the locals and the link
    base: usize,
    results: usize,
    /// Branches forward use the long form, as the function is too large for the short one.
    long: bool,
    too_far: bool,
    /// Which locals have a value for certain, and in which order they got it
    set: Vec<bool>,
    order: Vec<usize>,
    /// Which locals have to start as 0
    zero: Vec<bool>,
}

/// The bytes of a step, which were checked
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn byte(&mut self) -> u8 {
        let byte = self.0[0];
        self.0 = &self.0[1..];
        byte
    }

    fn number(&mut self) -> u32 {
        let (mut n, mut by) = (0, 0);
        loop {
            let byte = self.byte();
            n |= (byte as u32 & 0x7f) << by;
            if byte < 0x80 {
                return n;
            }
            by += 7;
        }
    }

    fn signed(&mut self) -> i64 {
        let (mut n, mut by) = (0, 0);
        loop {
            let byte = self.byte();
            n |= (byte as i64 & 0x7f) << by;
            by += 7;
            if byte < 0x80 {
                return if byte & 0x40 != 0 && by < 64 { n | -1 << by } else { n };
            }
        }
    }

    fn fixed(&mut self, size: usize) -> u64 {
        (0..size).fold(0, |n, i| n | (self.byte() as u64) << (8 * i))
    }
}

type Checker = FuncValidator<ValidatorResources>;

/// Where a branch goes: which of the open blocks, how many values it keeps, and where these go
struct Target {
    block: usize,
    keep: usize,
    to: usize,
    /// They are there already.
    stays: bool,
}

pub fn prepare(module: &Module, function: u32, room: &mut Room) -> Result<Vec<u16>, String> {
    match write(module, function, false, room)? {
        Some(units) => Ok(units),
        None => write(module, function, true, room)?.ok_or("a function is too large".into()),
    }
}

fn write(module: &Module, index: u32, long: bool, room: &mut Room) -> Result<Option<Vec<u16>>, String> {
    let f = &module.functions[index as usize];
    let check = FuncToValidate {
        resources: module.resources.clone().ok_or("it has no functions")?,
        index,
        ty: f.kind as u32,
        features: features(),
    };
    let mut check = check.into_validator(take(&mut room.checker));
    let body = FunctionBody::new(BinaryReader::new(&module.wasm[f.body.clone()], f.body.start as u64));
    let mut reader = body.get_binary_reader();
    check.read_locals(&mut reader).map_err(text)?;
    reader.set_features(features());
    let mut reader = OperatorsReader::new(reader);
    let t = &module.types[f.kind];
    if f.locals >= MOST {
        return Err("a function has too many locals".into());
    }
    let mut set = alloc::vec![false; f.locals];
    set[..t.params as usize].fill(true);
    room.units.clear();
    let mut w = Writer {
        module,
        units: take(&mut room.units),
        blocks: alloc::vec![Block { start: None, holes: Vec::new(), other: None, set: 0 }],
        base: f.locals + 1,
        results: t.results as usize,
        long,
        too_far: false,
        set,
        order: Vec::new(),
        zero: alloc::vec![false; f.locals],
    };
    while !reader.eof() {
        let at = reader.original_position();
        let height = check.operand_stack_height() as usize;
        let dead = check.get_control_frame(0).is_none_or(|f| f.unreachable);
        reader.visit_operator(&mut check.visitor(at)).map_err(text)?.map_err(text)?;
        let mut bytes = Bytes(&module.wasm[at as usize..]);
        w.step(&check, height, dead, &mut bytes)?;
        if w.base + check.operand_stack_height() as usize > MOST {
            return Err("a function needs too much of the stack".into());
        }
    }
    reader.get_binary_reader().finish_expression(&check.visitor(reader.original_position())).map_err(text)?;
    room.checker = check.into_allocations();
    if w.too_far {
        return Ok(None);
    }
    if w.zero.contains(&true) {
        let body = take(&mut w.units);
        for i in 0..f.locals {
            if w.zero[i] {
                w.units.push(step::CONST_I32);
                w.numbered(step::SET, i as u32);
            }
        }
        w.units.extend(body);
    }
    Ok(Some(w.units))
}

fn halves(n: u32) -> [u16; 2] {
    [n as u16, (n >> 16) as u16]
}

impl Writer<'_> {
    /// A step with a number
    fn numbered(&mut self, step: u16, n: u32) {
        match u8::try_from(n) {
            Ok(n) => self.units.push(step | (n as u16) << 8),
            Err(_) => {
                self.units.push(step::WIDE | step << 8);
                self.units.extend(halves(n));
            }
        }
    }

    fn host(&mut self, params: usize, number: u16) {
        self.units.extend([step::HOST | (params as u16) << 8, number]);
    }

    fn constant(&mut self, n: u32) {
        match i8::try_from(n as i32) {
            Ok(n) => self.units.push(step::CONST_I32 | (n as u8 as u16) << 8),
            Err(_) => {
                self.units.push(step::CONST_32);
                self.units.extend(halves(n));
            }
        }
    }

    fn constant_64(&mut self, n: u64) {
        if let Ok(n) = i8::try_from(n as i64) {
            self.units.push(step::CONST_I64 | (n as u8 as u16) << 8);
        } else if n >> 32 == 0 {
            self.units.push(step::CONST_32);
            self.units.extend(halves(n as u32));
        } else {
            self.units.push(step::CONST_64);
            self.units.extend(halves(n as u32));
            self.units.extend(halves((n >> 32) as u32));
        }
    }

    fn fill(&mut self, hole: Hole) {
        let to = self.units.len();
        match hole {
            Hole::Near(at) => match i16::try_from(to - at) {
                Ok(far) => self.units[at + 1] = far as u16,
                Err(_) => self.too_far = true,
            },
            Hole::Far(at) => self.units[at + 2..at + 4].copy_from_slice(&halves((to - at) as u32)),
        }
    }

    /// Where a branch goes, if so many values are on the stack
    fn target(&self, check: &Checker, depth: u32, height: usize) -> Target {
        let frame = check.get_control_frame(depth as usize).expect("it was checked");
        let (params, results) = self.shape(frame.block_type);
        let block = self.blocks.len() - 1 - depth as usize;
        let keep = match frame.kind {
            FrameKind::Loop => params,
            _ if block == 0 => self.results,
            _ => results,
        };
        Target { block, keep, to: self.base + frame.height, stays: height == frame.height + keep }
    }

    fn shape(&self, t: BlockType) -> (usize, usize) {
        match t {
            BlockType::Empty => (0, 0),
            BlockType::Type(_) => (0, 1),
            BlockType::FuncType(i) => {
                let t = &self.module.types[i as usize];
                (t.params as usize, t.results as usize)
            }
        }
    }

    /// A branch in the short form, if it can have that one
    fn near(&mut self, step: u16, t: &Target) -> bool {
        let at = self.units.len();
        let height = if t.stays { AS_IT_IS } else { t.to };
        if t.block == 0 || !(t.stays || t.keep == 0 && t.to < AS_IT_IS) {
            return false;
        }
        let far = match self.blocks[t.block].start {
            Some(start) => match i16::try_from(start as isize - at as isize) {
                Ok(far) => far as u16,
                Err(_) => return false,
            },
            None if self.long => return false,
            None => {
                self.blocks[t.block].holes.push(Hole::Near(at));
                0
            }
        };
        self.units.extend([step | (height as u16) << 8, far]);
        true
    }

    /// Always four units, unless it is the end of the function
    fn far(&mut self, t: &Target) -> Result<(), String> {
        if t.block == 0 {
            return self.back();
        }
        let at = self.units.len();
        let (keep, to) = if t.stays { (0, t.to + t.keep) } else { (t.keep, t.to) };
        let keep = u8::try_from(keep).map_err(|_| "a branch keeps too many values")?;
        self.units.extend([step::FAR | (keep as u16) << 8, to as u16, 0, 0]);
        match self.blocks[t.block].start {
            Some(start) => {
                let far = halves((start as isize - at as isize) as i32 as u32);
                self.units[at + 2..].copy_from_slice(&far);
            }
            None => self.blocks[t.block].holes.push(Hole::Far(at)),
        }
        Ok(())
    }

    fn back(&mut self) -> Result<(), String> {
        let keep = u8::try_from(self.results).map_err(|_| "a function has too many results")?;
        self.units.extend([step::RETURN | (keep as u16) << 8, self.base as u16 - 1]);
        Ok(())
    }

    /// A branch that isn't filled yet, and leaves the other values where they are
    fn skip(&mut self, step: u16) -> Hole {
        self.units.extend([step | (AS_IT_IS as u16) << 8, 0]);
        Hole::Near(self.units.len() - 2)
    }

    /// `height` and `dead` are from before the step: how many values there were, and whether nothing gets there.
    fn step(&mut self, check: &Checker, height: usize, dead: bool, from: &mut Bytes) -> Result<(), String> {
        let code = from.byte() as u16;
        match code {
            0x02..=0x04 => {
                let set = self.order.len();
                self.blocks.push(Block { start: None, holes: Vec::new(), other: None, set });
            }
            0x0b => return self.end(dead),
            0x05 => {
                self.forget();
                if !dead {
                    let hole = if self.long { self.far_hole(self.base + height) } else { self.skip(step::BR) };
                    self.block().holes.push(hole);
                }
                if let Some(hole) = self.block().other.take() {
                    self.fill(hole);
                }
                return Ok(());
            }
            _ => {}
        }
        if dead {
            return Ok(());
        }
        match code {
            // `local.get`, `local.set` and `local.tee`
            0x20 => {
                let l = from.number();
                self.zero[l as usize] |= !self.set[l as usize];
                self.numbered(step::GET, l);
            }
            0x21 | 0x22 => {
                let l = from.number();
                self.has_value(l);
                self.numbered(code, l);
            }
            0x41 => self.constant(from.signed() as u32),
            0x42 => self.constant_64(from.signed() as u64),
            // Loads and stores: the alignment, and then the offset
            0x28..=0x3e => {
                from.number();
                let offset = from.number();
                // Numbers with a fraction are loaded and stored like the others.
                let step = match code {
                    0x2a => 0x28,
                    0x2b => 0x29,
                    0x38 => 0x36,
                    0x39 => 0x37,
                    _ => code,
                };
                self.numbered(step, offset);
            }
            // `reinterpret` and an `i32` as an `i64` without a sign change the type, but not the bits.
            0xad | 0xbc..=0xbf => {}
            0x45..=0x5a | 0x67..=0x8a | 0xa7 | 0xac | 0xc0..=0xc4 => self.units.push(code),
            // `unreachable`, `drop`, `select` and `memory.size`
            0x00 | 0x1a | 0x1b | 0x3f => self.units.push(code),
            0x1c => self.units.push(step::SELECT),
            // `nop` and `block`
            0x01 | 0x02 => {}
            // `loop`
            0x03 => self.block().start = Some(self.units.len()),
            // `if`
            0x04 => {
                let hole = if self.long {
                    let over = self.skip(step::BR_IF);
                    let hole = self.far_hole(self.base + height - 1);
                    self.fill(over);
                    hole
                } else {
                    self.skip(step::UNLESS)
                };
                self.block().other = Some(hole);
            }
            0x0c => {
                let t = self.target(check, from.number(), height);
                if !self.near(step::BR, &t) {
                    self.far(&t)?;
                }
            }
            0x0d => {
                let t = self.target(check, from.number(), height - 1);
                if !self.near(step::BR_IF, &t) {
                    let over = self.skip(step::UNLESS);
                    self.far(&t)?;
                    self.fill(over);
                }
            }
            0x0e => {
                let count = from.number();
                self.units.push(step::BR_TABLE);
                self.units.extend(halves(count));
                for _ in 0..=count {
                    let end = self.units.len() + 4;
                    let t = self.target(check, from.number(), height - 1);
                    self.far(&t)?;
                    self.units.resize(end, 0);
                }
            }
            0x0f => self.back()?,
            0x10 => self.call(from.number())?,
            0x11 => self.call_indirect(from.number()),
            // `return_call`
            0x12 => {
                let f = from.number();
                let function = &self.module.functions[f as usize];
                if function.import.is_some() {
                    self.call(f)?;
                    return self.back();
                }
                let params = self.module.types[function.kind].params;
                self.units.extend([step::RETURN_CALL | params << 8, self.base as u16 - 1, function.locals as u16]);
                self.units.extend(halves(function.at.unwrap_or(stub(f))));
            }
            // `return_call_indirect`. The stack grows with these: a function can't call itself like this without end.
            0x13 => {
                self.call_indirect(from.number());
                self.back()?;
            }
            0x23 | 0x24 => self.numbered(code, from.number()),
            0x40 => self.host(1, help::GROW),
            0x43 => self.constant(from.fixed(4) as u32),
            0x44 => self.constant_64(from.fixed(8)),
            // Floating-point numbers. Each step has one result.
            0x5b..=0x66 | 0x8b..=0xbb => {
                self.host(height + 1 - check.operand_stack_height() as usize, help::FLOAT | code);
            }
            0xfc => match from.number() as u16 {
                n @ 0..8 => self.host(1, help::FLOAT | 0x100 | n),
                8 => {
                    self.constant(from.number());
                    self.host(4, help::INIT);
                }
                9 => {
                    self.constant(from.number());
                    self.host(1, help::DROP);
                }
                10 => self.units.push(step::COPY),
                11 => self.units.push(step::FILL),
                n => return Err(format!("it uses the step 0xfc {n}, which isn't supported")),
            },
            _ => return Err(format!("it uses the step {code:#x}, which isn't supported")),
        }
        Ok(())
    }

    fn block(&mut self) -> &mut Block {
        self.blocks.last_mut().expect("it was checked")
    }

    fn end(&mut self, dead: bool) -> Result<(), String> {
        self.forget();
        let block = self.blocks.pop().expect("it was checked");
        block.holes.into_iter().chain(block.other).for_each(|h| self.fill(h));
        if self.blocks.is_empty() && !dead {
            self.back()?;
        }
        Ok(())
    }

    /// What got a value inside a block may not have one after it.
    fn forget(&mut self) {
        let from = self.block().set;
        for l in self.order.drain(from..) {
            self.set[l] = false;
        }
    }

    fn has_value(&mut self, local: u32) {
        let local = local as usize;
        if !self.set[local] {
            self.set[local] = true;
            self.order.push(local);
        }
    }

    fn far_hole(&mut self, height: usize) -> Hole {
        self.units.extend([step::FAR, height as u16, 0, 0]);
        Hole::Far(self.units.len() - 4)
    }

    fn call(&mut self, index: u32) -> Result<(), String> {
        let f = &self.module.functions[index as usize];
        let params = self.module.types[f.kind].params;
        if params > 255 {
            return Err("a function has too many parameters".into());
        }
        if f.import.is_some() {
            self.host(params as usize, index as u16);
        } else {
            self.units.extend([step::CALL | params << 8, f.locals as u16]);
            self.units.extend(halves(f.at.unwrap_or(stub(index))));
        }
        Ok(())
    }

    fn call_indirect(&mut self, kind: u32) {
        let t = &self.module.types[kind as usize];
        self.units.extend([step::CALL_INDIRECT | t.params << 8, t.number]);
    }
}
