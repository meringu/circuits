//! A circuit as a WebAssembly module, to simulate it fast. Its memory holds the inputs, the outputs, the registers and
//! then the memories of the circuit, with 8 bytes for each value, of which an `i32` uses the first 4. `run(ticks)` does that many ticks with the same
//! inputs, and gives how many it did: it stops early after a tick in which the output `pause` isn't 0.

use crate::net::{Id, Net, Op, uses};
use crate::widths::widths;
use murulang::wasm::ValTy;
use wasm_encoder::{
    BlockType, CodeSection, ExportKind, ExportSection, Function, FunctionSection, Instruction as I, MemArg,
    MemArgTarget, MemorySection, MemoryType, Module, TypeSection, ValType,
};

/// Where things are in the module's memory, in bytes.
#[derive(Debug, Clone)]
pub struct Places {
    pub outputs: usize,
    pub state: usize,
    /// Each memory of the circuit, and how many bits its addresses have
    pub memories: Vec<(usize, u32)>,
    pub end: usize,
}

fn places(net: &Net) -> Places {
    let outputs = net.inputs.len() * 8;
    let state = outputs + net.outputs.len() * 8;
    let mut end = (state + net.state.len() * 8).next_multiple_of(4096);
    let address = widths(net).address;
    let place = |bits: &u32| {
        end += 8 << bits;
        (end - (8 << bits), *bits)
    };
    let memories = address.iter().map(place).collect();
    Places { outputs, state, memories, end }
}

/// A part of the code that runs only if a choice goes one way. The first is the whole tick.
struct Scope {
    parent: usize,
    depth: usize,
    ops: Vec<Id>,
}

/// The place where each operation is done: the innermost part of the code that has all its uses.
struct Plan {
    scopes: Vec<Scope>,
    /// The two sides of each `Choose`
    sides: Vec<Option<(usize, usize)>>,
}

fn plan(net: &Net) -> Plan {
    let mut scopes = vec![Scope { parent: 0, depth: 0, ops: vec![] }];
    let mut home: Vec<Option<usize>> = vec![None; net.ops.len()];
    let mut sides = vec![None; net.ops.len()];
    let common = |scopes: &[Scope], mut a: usize, mut b: usize| {
        while a != b {
            if scopes[a].depth >= scopes[b].depth { a = scopes[a].parent } else { b = scopes[b].parent }
        }
        a
    };
    let used = |scopes: &[Scope], home: &mut Vec<Option<usize>>, id: Id, at: usize| {
        let h = &mut home[id as usize];
        *h = Some(h.map_or(at, |h| common(scopes, h, at)));
    };
    net.ends().into_iter().for_each(|id| used(&scopes, &mut home, id, 0));
    // Backwards, so that all uses of an operation are placed before it.
    for id in (0..net.ops.len()).rev() {
        let Some(at) = home[id] else { continue };
        scopes[at].ops.push(id as Id);
        if let Op::Choose(c, a, b) = net.ops[id] {
            used(&scopes, &mut home, c, at);
            let depth = scopes[at].depth + 1;
            let new = scopes.len();
            for (side, value) in [a, b].into_iter().enumerate() {
                scopes.push(Scope { parent: at, depth, ops: vec![] });
                used(&scopes, &mut home, value, new + side);
            }
            sides[id] = Some((new, new + 1));
        } else {
            uses(net.ops[id]).for_each(|u| used(&scopes, &mut home, u, at));
        }
    }
    scopes.iter_mut().for_each(|s| s.ops.reverse());
    Plan { scopes, sides }
}

fn val(ty: ValTy) -> ValType {
    if ty == ValTy::I32 { ValType::I32 } else { ValType::I64 }
}

struct Writer<'a> {
    net: &'a Net,
    plan: Plan,
    places: &'a Places,
    /// The local of each operation; constants have none.
    locals: Vec<u32>,
    code: Function,
}

const AT: MemArg = MemArg { offset: 0, align: 3, target: MemArgTarget::Memory(0), ordering: None };

impl Writer<'_> {
    fn arg(at: usize) -> MemArg {
        MemArg { offset: at as u64, ..AT }
    }

    fn get(&mut self, id: Id) {
        match (self.net.ops[id as usize], self.net.types[id as usize]) {
            (Op::Const(v), ValTy::I32) => self.code.instruction(&I::I32Const(v as i32)),
            (Op::Const(v), _) => self.code.instruction(&I::I64Const(v as i64)),
            _ => self.code.instruction(&I::LocalGet(self.locals[id as usize])),
        };
    }

    fn load(&mut self, ty: ValTy, at: usize) {
        self.code.instruction(&match ty {
            ValTy::I32 => I::I32Load(MemArg { align: 2, ..Self::arg(at) }),
            _ => I::I64Load(Self::arg(at)),
        });
    }

    fn store(&mut self, ty: ValTy, at: usize) {
        self.code.instruction(&match ty {
            ValTy::I32 => I::I32Store(MemArg { align: 2, ..Self::arg(at) }),
            _ => I::I64Store(Self::arg(at)),
        });
    }

    /// Turns the address on the stack, a word of the circuit, into one in bytes.
    fn address(&mut self, ty: ValTy) {
        if ty == ValTy::I64 {
            self.code.instruction(&I::I32WrapI64);
        }
        self.code.instruction(&I::I32Const(3));
        self.code.instruction(&I::I32Shl);
    }

    fn scope(&mut self, at: usize) {
        for id in std::mem::take(&mut self.plan.scopes[at].ops) {
            let ty = self.net.types[id as usize];
            match self.net.ops[id as usize] {
                // Registers and inputs are in their locals already.
                Op::Const(_) | Op::Input(_) | Op::State(_) => continue,
                Op::Read(m, a) => {
                    self.get(a);
                    self.address(self.net.types[a as usize]);
                    self.load(ty, self.places.memories[m as usize].0);
                }
                Op::One(code, a) => {
                    self.get(a);
                    self.code.raw([code as u8]);
                }
                Op::Two(code, a, b) => {
                    self.get(a);
                    self.get(b);
                    self.code.raw([code as u8]);
                }
                Op::Choose(c, a, b) => {
                    let (x, y) = self.plan.sides[id as usize].unwrap();
                    let empty = |w: &Self, s: usize| {
                        w.plan.scopes[s].ops.iter().all(|o| uses(w.net.ops[*o as usize]).next().is_none())
                    };
                    if empty(self, x) && empty(self, y) {
                        self.get(a);
                        self.get(b);
                        self.get(c);
                        self.code.instruction(&I::Select);
                    } else {
                        self.get(c);
                        self.code.instruction(&I::If(BlockType::Result(val(ty))));
                        self.scope(x);
                        self.get(a);
                        self.code.instruction(&I::Else);
                        self.scope(y);
                        self.get(b);
                        self.code.instruction(&I::End);
                    }
                }
            }
            self.code.instruction(&I::LocalSet(self.locals[id as usize]));
        }
    }
}

pub fn wasm(net: &Net) -> (Vec<u8>, Places) {
    let places = places(net);
    // Local 0 is the number of ticks, 1 how many are done, then the registers, and then the operations.
    let mut types = vec![ValType::I64];
    let mut local = |ty: ValTy| {
        types.push(val(ty));
        types.len() as u32
    };
    let state: Vec<u32> = net.state.iter().map(|r| local(net.types[r.next as usize])).collect();
    let locals = net.ops.iter().zip(&net.types).map(|(op, ty)| match op {
        Op::Const(_) => 0,
        Op::State(i) => state[*i as usize],
        _ => local(*ty),
    });
    let locals: Vec<u32> = locals.collect();
    let last = local(ValTy::I32);
    let code = Function::new_with_locals_types(types);
    let mut w = Writer { net, plan: plan(net), places: &places, locals, code };

    for (i, (r, l)) in net.state.iter().zip(&state).enumerate() {
        w.code.instruction(&I::I32Const(0));
        w.load(net.types[r.next as usize], places.state + i * 8);
        w.code.instruction(&I::LocalSet(*l));
    }
    for (id, op) in net.ops.iter().enumerate() {
        if let Op::Input(i) = op {
            w.code.instruction(&I::I32Const(0));
            w.load(net.types[id], *i as usize * 8);
            w.code.instruction(&I::LocalSet(w.locals[id]));
        }
    }
    w.code.instruction(&I::Block(BlockType::Empty));
    w.code.instruction(&I::LocalGet(0));
    w.code.instruction(&I::I64Eqz);
    w.code.instruction(&I::BrIf(0));
    w.code.instruction(&I::Loop(BlockType::Empty));
    w.scope(0);
    // Whether this was the last tick
    w.code.instruction(&I::LocalGet(1));
    w.code.instruction(&I::I64Const(1));
    w.code.instruction(&I::I64Add);
    w.code.instruction(&I::LocalTee(1));
    w.code.instruction(&I::LocalGet(0));
    w.code.instruction(&I::I64GeU);
    if let Some(p) = net.outputs.iter().find(|o| o.name == "pause") {
        w.get(p.from);
        w.code.instruction(&I::I32Or);
    }
    w.code.instruction(&I::LocalTee(last));
    w.code.instruction(&I::If(BlockType::Empty));
    for (i, o) in net.outputs.iter().enumerate() {
        w.code.instruction(&I::I32Const(0));
        w.get(o.from);
        w.store(net.types[o.from as usize], places.outputs + i * 8);
    }
    w.code.instruction(&I::End);
    for (m, memory) in net.memories.iter().enumerate() {
        if let Some(t) = memory.write {
            w.get(t.on);
            w.code.instruction(&I::If(BlockType::Empty));
            w.get(t.to);
            w.address(net.types[t.to as usize]);
            w.get(t.value);
            w.store(memory.item, places.memories[m].0);
            w.code.instruction(&I::End);
        }
    }
    // All the new values go on the stack before any register changes, as one may come from another.
    net.state.iter().for_each(|r| w.get(r.next));
    state.iter().rev().for_each(|l| {
        w.code.instruction(&I::LocalSet(*l));
    });
    w.code.instruction(&I::LocalGet(last));
    w.code.instruction(&I::I32Eqz);
    w.code.instruction(&I::BrIf(0));
    w.code.instruction(&I::End);
    w.code.instruction(&I::End);
    for (i, (r, l)) in net.state.iter().zip(&state).enumerate() {
        w.code.instruction(&I::I32Const(0));
        w.code.instruction(&I::LocalGet(*l));
        w.store(net.types[r.next as usize], places.state + i * 8);
    }
    w.code.instruction(&I::LocalGet(1));
    w.code.instruction(&I::End);

    let mut module = Module::new();
    let mut section = TypeSection::new();
    section.ty().function([ValType::I64], [ValType::I64]);
    module.section(&section);
    module.section(FunctionSection::new().function(0));
    let minimum = places.end.div_ceil(65536) as u64;
    let memory = MemoryType { minimum, maximum: None, memory64: false, shared: false, page_size_log2: None };
    module.section(MemorySection::new().memory(memory));
    module.section(ExportSection::new().export("run", ExportKind::Func, 0).export("memory", ExportKind::Memory, 0));
    module.section(CodeSection::new().function(&w.code));
    (module.finish(), places)
}
