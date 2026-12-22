//! A list as a WebAssembly module, whose instructions work on 4 pixels at once. It does the same as the circuit for all that a
//! list may do. What one group of 8 pixels leaves in registers for the next, and stores in the first part, may be different.

use super::compile::List;
use super::list::{self, REGISTERS, Unit};
use wasm_encoder::{
    BlockType, CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection, ImportSection,
    Instruction as I, MemArg, MemArgTarget, MemoryType, Module, TypeSection, ValType,
};

/// The parameters of a module: how far the address 0 of the job is from the start of its memory; the first
/// address that can be used and how many bytes can; where the values of the job are; the rectangle; and which of its lines to do
pub type Parameters = (i32, i32, i32, i32, i32, i32, i32, i32, i32);
const SHIFT: u32 = 0;
const LOW: u32 = 1;
const SPAN: u32 = 2;
const VALUES: u32 = 3;
const X: u32 = 4;
const Y: u32 = 5;
const WIDTH: u32 = 6;
const ROW: u32 = 7;
const END: u32 = 8;
// The other locals
const COLUMN: u32 = 9;
/// How many of the 8 pixels are in the rectangle
const LANES: u32 = 10;
const AT: u32 = 11;
const FIRST: u32 = 12;
const REGISTER: u32 = 14;

struct Writer {
    code: Function,
    /// Registers with the same number in all lanes
    same: [bool; REGISTERS],
    /// Whether this is the first part of the list
    once: bool,
}

const BYTES: MemArg = MemArg { offset: 0, align: 0, target: MemArgTarget::Memory(0), ordering: None };

impl Writer {
    fn add(&mut self, i: I) {
        self.code.instruction(&i);
    }

    fn all(&mut self, all: &[I]) {
        all.iter().for_each(|i| self.add(i.clone()));
    }

    fn half(r: u8, half: usize) -> u32 {
        REGISTER + r as u32 * 2 + half as u32
    }

    /// One lane of a register
    fn lane(&mut self, r: u8, lane: usize) {
        self.all(&[I::LocalGet(Self::half(r, lane / 4)), I::I32x4ExtractLane(lane as u8 % 4)]);
    }

    /// Whether the address in `AT` can be used
    fn fits(&mut self) {
        self.all(&[I::LocalGet(AT), I::LocalGet(LOW), I::I32Sub, I::LocalGet(SPAN), I::I32LtU]);
    }

    /// Puts the place of `AT` on the stack.
    fn place(&mut self) {
        self.all(&[I::LocalGet(AT), I::LocalGet(SHIFT), I::I32Add]);
    }

    /// Sets `AT` to the address in a lane.
    fn at(&mut self, u: Unit, lane: usize) {
        self.lane(u.a, lane);
        if u.op == list::LOAD && u.offset() > 0 {
            self.all(&[I::I32Const(u.offset() as i32), I::I32Add]);
        }
        self.all(&[I::I32Const(-4), I::I32And, I::LocalSet(AT)]);
    }

    /// Whether the 8 addresses are one after another, and all can be used. `AT` is the first of them.
    fn in_a_row(&mut self, u: Unit) {
        self.at(u, 0);
        for half in 0..2 {
            let next = [0, 4, 8, 12].map(|n| n + half as i32 * 16);
            let bytes = u128::from_le_bytes(std::array::from_fn(|i| next[i / 4].to_le_bytes()[i % 4]));
            self.all(&[
                I::LocalGet(Self::half(u.a, half)),
                I::LocalGet(Self::half(u.a, 0)),
                I::I32x4ExtractLane(0),
                I::I32x4Splat,
                I::V128Const(bytes as i128),
                I::I32x4Add,
                I::I32x4Eq,
                I::I32x4AllTrue,
            ]);
            if half == 1 {
                self.add(I::I32And);
            }
        }
        self.all(&[I::LocalGet(LANES), I::I32Const(8), I::I32Eq, I::I32And]);
        self.fits();
        self.add(I::I32And);
        self.all(&[I::LocalGet(AT), I::I32Const(28), I::I32Add, I::LocalSet(AT)]);
        self.fits();
        self.add(I::I32And);
        // Without going around the end of the numbers
        self.all(&[I::LocalGet(AT), I::I32Const(28), I::I32GeU, I::I32And]);
        self.all(&[I::LocalGet(AT), I::I32Const(28), I::I32Sub, I::LocalSet(AT)]);
    }

    /// Puts what a lane loads on the stack.
    fn load(&mut self, u: Unit, lane: usize) {
        self.at(u, lane);
        self.fits();
        if !self.once {
            self.all(&[I::LocalGet(LANES), I::I32Const(lane as i32), I::I32GtS, I::I32And]);
        }
        self.add(I::If(BlockType::Result(ValType::I32)));
        self.place();
        self.all(&[I::I32Load(BYTES), I::Else, I::I32Const(0), I::End]);
    }

    fn loads(&mut self, u: Unit) {
        if self.once {
            self.load(u, 0);
            self.all(&[I::I32x4Splat, I::LocalTee(Self::half(u.to, 0)), I::LocalSet(Self::half(u.to, 1))]);
            return;
        }
        self.in_a_row(u);
        self.add(I::If(BlockType::Empty));
        self.place();
        self.add(I::V128Load(BYTES));
        self.place();
        self.all(&[I::V128Load(MemArg { offset: 16, ..BYTES }), I::LocalSet(Self::half(u.to, 1))]);
        self.all(&[I::LocalSet(Self::half(u.to, 0)), I::Else]);
        // The new values come together outside of the register, which can have the addresses.
        for half in 0..2 {
            self.all(&[I::V128Const(0), I::LocalSet(FIRST + half)]);
            for lane in 0..4 {
                self.add(I::LocalGet(FIRST + half));
                self.load(u, half as usize * 4 + lane);
                self.all(&[I::I32x4ReplaceLane(lane as u8), I::LocalSet(FIRST + half)]);
            }
        }
        for half in 0..2 {
            self.all(&[I::LocalGet(FIRST + half), I::LocalSet(Self::half(u.to, half as usize))]);
        }
        self.add(I::End);
    }

    fn stores(&mut self, u: Unit) {
        let always = u.op == list::STORE;
        if always {
            self.in_a_row(u);
            self.add(I::If(BlockType::Empty));
            for half in 0..2 {
                self.place();
                self.add(I::LocalGet(Self::half(u.b, half)));
                self.add(I::V128Store(MemArg { offset: half as u64 * 16, ..BYTES }));
            }
            self.add(I::Else);
        }
        for lane in 0..8 {
            self.at(u, lane);
            self.fits();
            self.all(&[I::LocalGet(LANES), I::I32Const(lane as i32), I::I32GtS, I::I32And]);
            if !always {
                self.lane(u.c, lane);
                self.all(&[I::I32Const(0), I::I32Ne, I::I32And]);
            }
            self.add(I::If(BlockType::Empty));
            self.place();
            self.lane(u.b, lane);
            self.all(&[I::I32Store(BYTES), I::End]);
        }
        if always {
            self.add(I::End);
        }
    }

    /// An operation that a processor doesn't have for several numbers at once
    fn one_by_one(&mut self, u: Unit, two: bool, i: I) {
        for half in 0..2 {
            self.add(I::V128Const(0));
            for lane in 0..4 {
                self.lane(u.a, half * 4 + lane);
                if two {
                    self.lane(u.b, half * 4 + lane);
                }
                self.all(&[i.clone(), I::I32x4ReplaceLane(lane as u8)]);
            }
        }
        self.all(&[I::LocalSet(Self::half(u.to, 1)), I::LocalSet(Self::half(u.to, 0))]);
    }

    fn unit(&mut self, u: Unit, next: u32) {
        let shift = match u.op {
            list::SHL => Some((I::I32x4Shl, I::I32Shl)),
            list::SHR_S => Some((I::I32x4ShrS, I::I32ShrS)),
            list::SHR_U => Some((I::I32x4ShrU, I::I32ShrU)),
            _ => None,
        };
        let same = self.once || u.op == list::CONST;
        if let Some((_, one)) = shift.clone().filter(|_| !self.same[u.b as usize]) {
            self.one_by_one(u, true, one);
        } else if let Some(i) = match u.op {
            list::CLZ => Some(I::I32Clz),
            list::CTZ => Some(I::I32Ctz),
            list::POPCNT => Some(I::I32Popcnt),
            _ => None,
        } {
            self.one_by_one(u, false, i);
        } else {
            match u.op {
                list::LOAD => self.loads(u),
                list::STORE | list::STORE_IF => return self.stores(u),
                _ => {
                    for half in 0..2 {
                        self.whole(u, next, half, shift.clone().map(|s| s.0));
                    }
                    self.all(&[I::LocalSet(Self::half(u.to, 1)), I::LocalSet(Self::half(u.to, 0))]);
                }
            }
        }
        self.same[u.to as usize] = same;
    }

    /// Puts the result for 4 lanes on the stack.
    fn whole(&mut self, u: Unit, next: u32, half: usize, shift: Option<I>) {
        let (a, b) = (I::LocalGet(Self::half(u.a, half)), I::LocalGet(Self::half(u.b, half)));
        let bit = |i| vec![a.clone(), b.clone(), i, I::I32Const(31), I::I32x4ShrU];
        let two = |i| vec![a.clone(), b.clone(), i];
        let one = |i| vec![a.clone(), i];
        if let Some(i) = shift {
            self.add(a);
            self.lane(u.b, 0);
            return self.add(i);
        }
        let all = match u.op {
            list::CONST => vec![I::I32Const(next as i32), I::I32x4Splat],
            list::CHOOSE => vec![
                b.clone(),
                a.clone(),
                I::LocalGet(Self::half(u.c, half)),
                I::V128Const(0),
                I::I32x4Eq,
                I::V128Bitselect,
            ],
            list::ADD => two(I::I32x4Add),
            list::SUB => two(I::I32x4Sub),
            list::MUL => two(I::I32x4Mul),
            list::AND => two(I::V128And),
            list::OR => two(I::V128Or),
            list::XOR => two(I::V128Xor),
            list::EQ => bit(I::I32x4Eq),
            list::NE => bit(I::I32x4Ne),
            list::LT_S => bit(I::I32x4LtS),
            list::LT_U => bit(I::I32x4LtU),
            list::LE_S => bit(I::I32x4LeS),
            list::LE_U => bit(I::I32x4LeU),
            list::EQZ => vec![a.clone(), I::V128Const(0), I::I32x4Eq, I::I32Const(31), I::I32x4ShrU],
            list::F_ADD => two(I::F32x4Add),
            list::F_SUB => two(I::F32x4Sub),
            list::F_MUL => two(I::F32x4Mul),
            list::F_DIV => two(I::F32x4Div),
            list::F_MIN => two(I::F32x4Min),
            list::F_MAX => two(I::F32x4Max),
            list::F_EQ => bit(I::F32x4Eq),
            list::F_NE => bit(I::F32x4Ne),
            list::F_LT => bit(I::F32x4Lt),
            list::F_LE => bit(I::F32x4Le),
            list::FLOOR => one(I::F32x4Floor),
            list::CEIL => one(I::F32x4Ceil),
            list::TRUNC => one(I::F32x4Trunc),
            list::NEAREST => one(I::F32x4Nearest),
            list::SQRT => one(I::F32x4Sqrt),
            list::TO_INT => one(I::I32x4TruncSatF32x4S),
            list::FROM_INT => one(I::F32x4ConvertI32x4S),
            _ => vec![I::V128Const(0)],
        };
        self.all(&all);
    }

    fn part(&mut self, units: &[u32]) {
        let mut at = 0;
        while let Some(code) = units.get(at) {
            let u = Unit::from(*code);
            // The unit after the end is 0 only in a list that ends with half of an operation.
            self.unit(u, units.get(at + 1).copied().unwrap_or(0));
            at += if u.op == list::CONST { 2 } else { 1 };
        }
    }
}

/// Exports `draw`, which does the lines of the rectangle from `ROW` up to `END`.
pub fn wasm(list: &List) -> Vec<u8> {
    let locals = [(3, ValType::I32), (2, ValType::V128), (REGISTERS as u32 * 2, ValType::V128)];
    let mut w = Writer { code: Function::new(locals), same: [true; REGISTERS], once: true };
    w.all(&[I::LocalGet(VALUES), I::I32x4Splat]);
    w.all(&[I::LocalTee(Writer::half(2, 0)), I::LocalSet(Writer::half(2, 1))]);
    w.part(&list.units[..list.once]);
    w.once = false;
    w.same[..2].fill(false);

    w.all(&[I::Block(BlockType::Empty), I::Loop(BlockType::Empty)]);
    w.all(&[I::LocalGet(ROW), I::LocalGet(END), I::I32GeS, I::BrIf(1)]);
    w.all(&[I::I32Const(0), I::LocalSet(COLUMN), I::Loop(BlockType::Empty)]);
    // Registers 0 and 1
    for half in 0..2 {
        let next = [0, 1, 2, 3].map(|n| n + half as i32 * 4);
        let bytes = u128::from_le_bytes(std::array::from_fn(|i| next[i / 4].to_le_bytes()[i % 4]));
        w.all(&[I::LocalGet(X), I::LocalGet(COLUMN), I::I32Add, I::I32x4Splat, I::V128Const(bytes as i128)]);
        w.all(&[I::I32x4Add, I::LocalSet(Writer::half(0, half))]);
        w.all(&[I::LocalGet(Y), I::LocalGet(ROW), I::I32Add, I::I32x4Splat, I::LocalSet(Writer::half(1, half))]);
    }
    w.all(&[I::LocalGet(WIDTH), I::LocalGet(COLUMN), I::I32Sub, I::LocalTee(LANES), I::I32Const(8)]);
    w.all(&[I::LocalGet(LANES), I::I32Const(8), I::I32LtS, I::Select, I::LocalSet(LANES)]);
    w.part(&list.units[list.once..]);
    w.all(&[I::LocalGet(COLUMN), I::I32Const(8), I::I32Add, I::LocalTee(COLUMN)]);
    w.all(&[I::LocalGet(WIDTH), I::I32LtS, I::BrIf(0), I::End]);
    w.all(&[I::LocalGet(ROW), I::I32Const(1), I::I32Add, I::LocalSet(ROW), I::Br(0), I::End, I::End, I::End]);

    let mut module = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([ValType::I32; 9], []);
    module.section(&types);
    let memory = MemoryType { minimum: 0, maximum: None, memory64: false, shared: false, page_size_log2: None };
    module.section(ImportSection::new().import("", "memory", EntityType::Memory(memory)));
    module.section(FunctionSection::new().function(0));
    module.section(ExportSection::new().export("draw", ExportKind::Func, 0));
    module.section(CodeSection::new().function(&w.code));
    module.finish()
}
