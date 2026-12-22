//! One function

use crate::steps::NO_IMPORT;
use crate::steps::{help, step};
use crate::{MOST, Module, features, stub, text};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use wasmparser::{
    BinaryReader, BlockType, FrameKind, FuncToValidate, FuncValidator, FunctionBody, Operator, OperatorsReader,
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

type Checker = FuncValidator<ValidatorResources>;

/// Where a branch goes: which of the open blocks, how many values it keeps, and where these go
struct Target {
    block: usize,
    keep: usize,
    to: usize,
    /// They are there already.
    stays: bool,
}

pub fn prepare(module: &Module, function: u32) -> Result<Vec<u16>, String> {
    match write(module, function, false)? {
        Some(units) => Ok(units),
        None => write(module, function, true)?.ok_or("a function is too large".into()),
    }
}

fn write(module: &Module, index: u32, long: bool) -> Result<Option<Vec<u16>>, String> {
    let f = &module.functions[index as usize];
    let check = FuncToValidate {
        resources: module.resources.clone().ok_or("it has no functions")?,
        index,
        ty: f.kind as u32,
        features: features(),
    };
    let mut check = check.into_validator(Default::default());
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
    let mut w = Writer {
        module,
        units: Vec::new(),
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
        let op = reader.read().map_err(text)?;
        w.step(&mut check, at, &op)?;
        if w.base + check.operand_stack_height() as usize > MOST {
            return Err("a function needs too much of the stack".into());
        }
    }
    let end = check.visitor(reader.original_position());
    reader.get_binary_reader().finish_expression(&end).map_err(text)?;
    if w.too_far {
        return Ok(None);
    }
    let body = core::mem::take(&mut w.units);
    for i in (0..f.locals).filter(|i| w.zero[*i]).collect::<Vec<_>>() {
        w.units.push(step::CONST_I32);
        w.numbered(step::SET, i as u32);
    }
    w.units.extend(body);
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

    fn step(&mut self, check: &mut Checker, at: u64, op: &Operator) -> Result<(), String> {
        let dead = check.get_control_frame(0).is_none_or(|f| f.unreachable);
        let height = check.operand_stack_height() as usize;
        check.op(at, op).map_err(text)?;
        match op {
            Operator::Block { .. } | Operator::Loop { .. } | Operator::If { .. } => {
                self.blocks.push(Block { start: None, holes: Vec::new(), other: None, set: self.order.len() });
            }
            Operator::End => return self.end(dead),
            Operator::Else => {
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
        match *op {
            Operator::Nop | Operator::Block { .. } => {}
            Operator::Loop { .. } => self.block().start = Some(self.units.len()),
            Operator::If { .. } => {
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
            Operator::Unreachable => self.units.push(0),
            Operator::Br { relative_depth } => {
                let t = self.target(check, relative_depth, height);
                if !self.near(step::BR, &t) {
                    self.far(&t)?;
                }
            }
            Operator::BrIf { relative_depth } => {
                let t = self.target(check, relative_depth, height - 1);
                if !self.near(step::BR_IF, &t) {
                    let over = self.skip(step::UNLESS);
                    self.far(&t)?;
                    self.fill(over);
                }
            }
            Operator::BrTable { ref targets } => {
                self.units.push(step::BR_TABLE);
                self.units.extend(halves(targets.len()));
                let all: Result<Vec<u32>, _> = targets.targets().collect();
                for depth in all.map_err(text)?.into_iter().chain([targets.default()]) {
                    let end = self.units.len() + 4;
                    let t = self.target(check, depth, height - 1);
                    self.far(&t)?;
                    self.units.resize(end, 0);
                }
            }
            Operator::Return => self.back()?,
            Operator::Call { function_index: f } => self.call(f)?,
            Operator::ReturnCall { function_index: f } => {
                let function = &self.module.functions[f as usize];
                if function.import != NO_IMPORT {
                    self.call(f)?;
                    return self.back();
                }
                let params = self.module.types[function.kind].params;
                self.units.extend([step::RETURN_CALL | params << 8, self.base as u16 - 1, function.locals as u16]);
                self.units.extend(halves(function.at.unwrap_or(stub(f))));
            }
            Operator::CallIndirect { type_index, .. } => self.call_indirect(type_index),
            // The stack grows with these: a function can't call itself like this without end.
            Operator::ReturnCallIndirect { type_index, .. } => {
                self.call_indirect(type_index);
                self.back()?;
            }
            Operator::LocalGet { local_index: l } => {
                self.zero[l as usize] |= !self.set[l as usize];
                self.numbered(step::GET, l);
            }
            Operator::LocalSet { local_index: l } => {
                self.has_value(l);
                self.numbered(step::SET, l);
            }
            Operator::LocalTee { local_index: l } => {
                self.has_value(l);
                self.numbered(step::TEE, l);
            }
            Operator::GlobalGet { global_index } => self.numbered(step::GLOBAL_GET, global_index),
            Operator::GlobalSet { global_index } => self.numbered(step::GLOBAL_SET, global_index),
            Operator::I32Const { value } => self.constant(value as u32),
            Operator::I64Const { value } => self.constant_64(value as u64),
            Operator::F32Const { value } => self.constant(value.bits()),
            Operator::F64Const { value } => self.constant_64(value.bits()),
            Operator::TypedSelect { .. } => self.units.push(step::SELECT),
            Operator::MemoryGrow { .. } => self.host(1, help::GROW),
            Operator::MemoryCopy { .. } => self.units.push(step::COPY),
            Operator::MemoryFill { .. } => self.units.push(step::FILL),
            Operator::MemoryInit { data_index, .. } => {
                self.constant(data_index);
                self.host(4, help::INIT);
            }
            Operator::DataDrop { data_index } => {
                self.constant(data_index);
                self.host(1, help::DROP);
            }
            _ => return self.plain(at as usize, height - check.operand_stack_height() as usize, op),
        }
        Ok(())
    }

    /// Steps whose first byte says everything, except for the offset of a load or store
    fn plain(&mut self, at: usize, less: usize, op: &Operator) -> Result<(), String> {
        let code = self.module.wasm[at] as u16;
        match code {
            0x1a | 0x1b | 0x3f => self.units.push(code),
            0x28..=0x3e => {
                let n = &self.module.wasm[at + 1..];
                let mut n = BinaryReader::new(n, 0);
                // The alignment, and then the offset
                n.read_var_u32().map_err(text)?;
                let offset = n.read_var_u32().map_err(text)?;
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
            // These change the type, but not the bits.
            0xad | 0xbc..=0xbf => {}
            0x45..=0x5a | 0x67..=0x8a | 0xa7 | 0xac | 0xc0..=0xc4 => self.units.push(code),
            // Floating-point numbers. Each step has one result.
            0x5b..=0x66 | 0x8b..=0xbb => self.host(less + 1, help::FLOAT | code),
            0xfc if self.module.wasm[at + 1] < 8 => {
                self.host(1, help::FLOAT | 0x100 | self.module.wasm[at + 1] as u16);
            }
            _ => return Err(format!("it uses {op:?}, which isn't supported")),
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
        if f.import != NO_IMPORT {
            self.host(params as usize, f.import);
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
