//! Turns WebAssembly modules into the code that the processor in `hardware/riscv/program.muru` runs. `docs/design.md`
//! describes that code. A step of WebAssembly stays one step, except that blocks become places to go to.
//!
//! A function is only checked and prepared when it is called for the first time.

#![no_std]

extern crate alloc;

pub mod float;
mod function;
pub mod steps;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ops::Range;
use steps::{help, step};
use wasmparser::{
    ConstExpr, DataKind, ElementItems, ElementKind, ExternalKind, FuncValidatorAllocations, FunctionBody, Operator,
    Parser, Payload, TypeRef, ValType, ValidPayload, Validator, ValidatorResources, WasmFeatures,
};

/// The most items of the stack that a function can use, for its locals and values: the processor holds 1024.
const MOST: usize = 900;
/// The most values that the kernel can see of a call
const ARGUMENTS: usize = 16;
/// A page of WebAssembly memory
pub const PAGE: usize = 65536;

fn text(e: impl ToString) -> String {
    e.to_string()
}

struct Type {
    params: u16,
    results: u16,
    /// Equal types have the same number, which is never 0. The upper 4 bits are the number of results, or 15 for more.
    number: u16,
}

/// A function that the program imports
#[derive(Clone, Copy)]
pub struct Import {
    /// Which function of the kernel it is
    pub number: usize,
    pub params: usize,
    /// How many bits its result has: 0, 32 or 64
    result: u32,
}

impl Import {
    /// What to put on the stack for a result
    pub fn result(&self, value: u64) -> Option<u64> {
        match self.result {
            0 => None,
            32 => Some(value as u32 as u64),
            _ => Some(value),
        }
    }
}

struct Function {
    kind: usize,
    /// Its place in the module. An import has none.
    body: Range<usize>,
    /// Where the prepared code is
    at: Option<u32>,
    import: Option<Import>,
    /// How many locals it has, with its parameters: that is where the link goes.
    locals: usize,
}

pub struct Memory {
    /// In pages
    pub first: usize,
    pub most: Option<usize>,
}

struct Data {
    /// Nothing if the program asks for it
    at: Option<u64>,
    bytes: Range<usize>,
}

/// What preparing a function needs, kept for the next one
#[derive(Default)]
struct Room {
    checker: FuncValidatorAllocations,
    units: Vec<u16>,
}

pub struct Module {
    wasm: Vec<u8>,
    room: Room,
    resources: Option<ValidatorResources>,
    types: Vec<Type>,
    functions: Vec<Function>,
    code: Vec<u64>,
    /// How many units of the code are in use
    units: usize,
    /// What the globals are at the start. Each program needs its own copy.
    pub globals: Vec<u64>,
    /// What the processor needs to know about each function in it
    pub table: Vec<u64>,
    pub memory: Memory,
    data: Vec<Data>,
    exports: BTreeMap<String, u32>,
    /// A function to call before all others
    pub start: Option<u32>,
}

pub fn features() -> WasmFeatures {
    WasmFeatures::MVP
        | WasmFeatures::BULK_MEMORY
        | WasmFeatures::FUNCTION_REFERENCES
        | WasmFeatures::MULTI_VALUE
        | WasmFeatures::MUTABLE_GLOBAL
        | WasmFeatures::REFERENCE_TYPES
        | WasmFeatures::SATURATING_FLOAT_TO_INT
        | WasmFeatures::SIGN_EXTENSION
        | WasmFeatures::TAIL_CALL
}

impl Module {
    /// `number` gives the number of a function of the kernel from the names of a module and the function.
    pub fn new(wasm: Vec<u8>, number: &dyn Fn(&str, &str) -> Option<usize>) -> Result<Module, String> {
        let mut m = Module {
            wasm: Vec::new(),
            room: Room::default(),
            resources: None,
            types: Vec::new(),
            functions: Vec::new(),
            code: Vec::new(),
            units: 0,
            globals: Vec::new(),
            table: Vec::new(),
            memory: Memory { first: 0, most: Some(0) },
            data: Vec::new(),
            exports: BTreeMap::new(),
            start: None,
        };
        let mut validator = Validator::new_with_features(features());
        let mut known: Vec<(Vec<ValType>, Vec<ValType>)> = Vec::new();
        let mut elements: Vec<(u64, Vec<u32>)> = Vec::new();
        let mut next = 0;
        for payload in Parser::new(0).parse_all(&wasm) {
            let payload = payload.map_err(text)?;
            if let ValidPayload::Func(f, body) = validator.payload(&payload).map_err(text)? {
                m.resources.get_or_insert(f.resources);
                next = next.max(m.functions.iter().take_while(|f| f.import.is_some()).count());
                m.define(next, &body)?;
                next += 1;
                continue;
            }
            match payload {
                Payload::TypeSection(all) => {
                    for ty in all.into_iter_err_on_gc_types() {
                        let ty = ty.map_err(text)?;
                        let same = known.iter().position(|(p, r)| p == ty.params() && r == ty.results());
                        let number = same.unwrap_or_else(|| {
                            known.push((ty.params().to_vec(), ty.results().to_vec()));
                            known.len() - 1
                        });
                        let (params, results) = (ty.params().len() as u16, ty.results().len() as u16);
                        if number + 1 >= 1 << steps::RESULTS {
                            return Err("it has too many types".into());
                        }
                        let number = (number as u16 + 1) | (results.min(15) << steps::RESULTS);
                        m.types.push(Type { params, results, number });
                    }
                }
                Payload::ImportSection(all) => {
                    for i in all.into_imports() {
                        let i = i.map_err(text)?;
                        let TypeRef::Func(kind) = i.ty else {
                            return Err(format!("it imports `{}`, which isn't a function", i.name));
                        };
                        let (kind, missing) = (kind as usize, || format!("there is no `{}` in `{}`", i.name, i.module));
                        let number = number(i.module, i.name).ok_or_else(missing)?;
                        let (params, results) =
                            &known[(m.types[kind].number & ((1 << steps::RESULTS) - 1)) as usize - 1];
                        let result = match results[..] {
                            [] => 0,
                            [ValType::I64 | ValType::F64] => 64,
                            [_] => 32,
                            _ => return Err(format!("`{}` has more than one result", i.name)),
                        };
                        let params = params.len();
                        if params > ARGUMENTS || m.functions.len() >= steps::help::FLOAT as usize {
                            return Err(format!(
                                "`{}` has more than {ARGUMENTS} parameters, or is one too many",
                                i.name
                            ));
                        }
                        let (import, locals) = (Some(Import { number, params, result }), params);
                        m.functions.push(Function { kind, body: 0..0, at: None, import, locals });
                    }
                }
                Payload::FunctionSection(all) => {
                    for kind in all {
                        let kind = kind.map_err(text)? as usize;
                        m.functions.push(Function { kind, body: 0..0, at: None, import: None, locals: 0 });
                    }
                }
                Payload::TableSection(all) => {
                    if all.count() > 1 {
                        return Err("it has more than one table".into());
                    }
                    for t in all {
                        let first = usize::try_from(t.map_err(text)?.ty.initial).map_err(text)?;
                        if first > 1 << 20 {
                            return Err("its table is too large".into());
                        }
                        m.table = alloc::vec![0; first];
                    }
                }
                Payload::MemorySection(all) => {
                    for t in all {
                        let t = t.map_err(text)?;
                        m.memory = Memory { first: t.initial as usize, most: t.maximum.map(|n| n as usize) };
                    }
                }
                Payload::GlobalSection(all) => {
                    for g in all {
                        let value = m.value(&g.map_err(text)?.init_expr)?;
                        m.globals.push(value);
                    }
                }
                Payload::ExportSection(all) => {
                    for e in all {
                        let e = e.map_err(text)?;
                        if e.kind == ExternalKind::Func {
                            m.exports.insert(e.name.into(), e.index);
                        }
                    }
                }
                Payload::StartSection { func, .. } => m.start = Some(func),
                Payload::ElementSection(all) => {
                    for e in all {
                        let e = e.map_err(text)?;
                        // Only steps that aren't supported use the others.
                        let ElementKind::Active { offset_expr, .. } = e.kind else { continue };
                        let at = m.value(&offset_expr)?;
                        let mut items = Vec::new();
                        match e.items {
                            ElementItems::Functions(all) => {
                                for f in all {
                                    items.push(f.map_err(text)?);
                                }
                            }
                            ElementItems::Expressions(_, all) => {
                                for f in all {
                                    items.push(m.value(&f.map_err(text)?)? as u32);
                                }
                            }
                        }
                        elements.push((at, items));
                    }
                }
                Payload::DataSection(all) => {
                    for d in all {
                        let d = d.map_err(text)?;
                        let at = match d.kind {
                            DataKind::Passive => None,
                            DataKind::Active { offset_expr, .. } => Some(m.value(&offset_expr)?),
                        };
                        let end = d.range.end as usize;
                        m.data.push(Data { at, bytes: end - d.data.len()..end });
                    }
                }
                _ => {}
            }
        }
        // Most functions become a little larger.
        m.code.reserve(wasm.len() / 4);
        m.wasm = wasm;
        m.stubs();
        for (at, items) in elements {
            let places = usize::try_from(at).ok().and_then(|at| m.table.get_mut(at..at.checked_add(items.len())?));
            let places = places.ok_or("its table is too small for what goes there")?;
            for (place, f) in places.iter_mut().zip(items) {
                // No function
                let Some(function) = m.functions.get(f as usize) else { continue };
                let (kind, locals) = (m.types[function.kind].number as u64, function.locals as u64);
                *place = stub(f) as u64 | kind << 32 | locals << 48;
            }
        }
        Ok(m)
    }

    /// An `i32` or a number of another type, or the number of a function
    fn value(&self, e: &ConstExpr) -> Result<u64, String> {
        let mut stack = Vec::new();
        for op in e.get_operators_reader() {
            let value = match op.map_err(text)? {
                Operator::I32Const { value } => value as u32 as u64,
                Operator::I64Const { value } => value as u64,
                Operator::F32Const { value } => value.bits() as u64,
                Operator::F64Const { value } => value.bits(),
                Operator::GlobalGet { global_index } => self.globals[global_index as usize],
                Operator::RefFunc { function_index } => function_index as u64,
                Operator::RefNull { .. } => u32::MAX as u64,
                Operator::End => continue,
                other => return Err(format!("it uses {other:?} for a constant, which isn't supported")),
            };
            stack.push(value);
        }
        stack.pop().ok_or("a constant has no value".into())
    }

    fn define(&mut self, index: usize, body: &FunctionBody) -> Result<(), String> {
        let f = &mut self.functions[index];
        let range = body.range();
        f.body = range.start as usize..range.end as usize;
        f.locals = self.types[f.kind].params as usize;
        for group in body.get_locals_reader().map_err(text)? {
            f.locals = f.locals.saturating_add(group.map_err(text)?.0 as usize);
        }
        // Then it can't be prepared, so nobody gets to use this number.
        f.locals = f.locals.min(u16::MAX as usize);
        Ok(())
    }

    /// The code starts with four units for each function, which go to the function once it is prepared.
    fn stubs(&mut self) {
        let lazy = |f: &Function| [step::HOST, help::PREPARE, self.header(f), 0];
        let all: Vec<u16> = self.functions.iter().flat_map(lazy).collect();
        self.add(&all);
    }

    /// What says how many results a function has: before its code, and in the third unit while it isn't prepared. The
    /// processor doesn't need it, but a faster version of it does.
    fn header(&self, f: &Function) -> u16 {
        steps::HEADER | self.types[f.kind].results
    }

    /// Adds to the code, and says where.
    fn add(&mut self, units: &[u16]) -> u32 {
        let at = self.units;
        self.units += units.len();
        // The processor reads one word more than it needs.
        self.code.resize(self.units / 4 + 2, 0);
        units.iter().enumerate().for_each(|(i, u)| self.put(at + i, *u));
        at as u32
    }

    fn put(&mut self, at: usize, unit: u16) {
        let by = at % 4 * 16;
        let word = &mut self.code[at / 4];
        *word = *word & !(0xffff << by) | (unit as u64) << by;
    }

    /// The code so far. It changes with `prepare` and `entry`, and can be in another place
    /// then, which the processor has to know.
    pub fn code(&self) -> &[u64] {
        &self.code
    }

    /// How many units of code there are, which is more whenever some of it is different
    pub fn size(&self) -> usize {
        self.units
    }

    /// The function that an unprepared one is about, from the place after the step that asks for it
    pub fn asked(&self, pc: u32) -> u32 {
        (pc - 2) / 4
    }

    /// The import that a call of the kernel is about, by the number in the cause
    pub fn import(&self, number: u16) -> Option<Import> {
        self.functions.get(number as usize)?.import
    }

    pub fn export(&self, name: &str) -> Option<u32> {
        self.exports.get(name).copied()
    }

    /// The number of parameters and results
    pub fn shape(&self, function: u32) -> (usize, usize) {
        let t = &self.types[self.functions[function as usize].kind];
        (t.params as usize, t.results as usize)
    }

    /// Code that calls a function with the values on the stack, and then the kernel with `help::END`
    pub fn entry(&mut self, function: u32) -> u32 {
        let (params, results) = self.shape(function);
        let to = stub(function);
        let place = self.functions[function as usize].locals as u16;
        let call = step::CALL | (params as u16) << 8;
        self.add(&[call, place, to as u16, (to >> 16) as u16, step::HOST | (results as u16) << 8, help::END])
    }

    /// Prepares a function, if it isn't yet, so that calls of it work.
    pub fn prepare(&mut self, function: u32) -> Result<(), String> {
        let f = &self.functions[function as usize];
        if f.at.is_some() {
            return Ok(());
        }
        let units = if f.import.is_none() {
            let mut room = core::mem::take(&mut self.room);
            let units = function::prepare(self, function, &mut room);
            self.room = room;
            units?
        } else {
            let t = &self.types[f.kind];
            let mut units: Vec<u16> = (0..t.params).map(|i| step::GET | i << 8).collect();
            units.extend([step::HOST | t.params << 8, function as u16, step::RETURN | t.results << 8, t.params]);
            units
        };
        let place = self.functions[function as usize].locals as u16 + 1;
        self.add(&[self.header(&self.functions[function as usize])]);
        let at = self.add(&units);
        self.room.units = units;
        let from = stub(function);
        let far = at - from;
        for (i, unit) in [step::FAR, place, far as u16, (far >> 16) as u16].into_iter().enumerate() {
            self.put(from as usize + i, unit);
        }
        self.functions[function as usize].at = Some(at);
        Ok(())
    }

    /// Puts the first contents of the memory in place.
    pub fn fill(&self, memory: &mut [u8]) -> Result<(), String> {
        for d in &self.data {
            let Some(at) = d.at else { continue };
            let from = &self.wasm[d.bytes.clone()];
            let to = usize::try_from(at).ok().and_then(|at| memory.get_mut(at..at.checked_add(from.len())?));
            to.ok_or("its memory is too small for what goes there")?.copy_from_slice(from);
        }
        Ok(())
    }

    /// What `memory.init` does with the arguments of `help::INIT`. False if some of it is outside. After `data.drop`, which
    /// each program has to remember itself, `dropped` is true and nothing is left.
    pub fn init(&self, [to, from, size, part]: [u64; 4], dropped: bool, memory: &mut [u8]) -> bool {
        let left = self.data.get(part as usize).filter(|d| d.at.is_none() && !dropped);
        let bytes = left.map_or(0..0, |d| d.bytes.clone());
        let (to, from, size) = (to as usize, from as usize, size as usize);
        match (memory.get_mut(to..to + size), self.wasm[bytes].get(from..from + size)) {
            (Some(to), Some(from)) => {
                to.copy_from_slice(from);
                true
            }
            _ => false,
        }
    }

    pub fn wasm(&self) -> &[u8] {
        &self.wasm
    }
}

fn stub(function: u32) -> u32 {
    function * 4
}
