//! A circuit as a WebAssembly module, to simulate it fast. Its memory holds the inputs, the outputs, the registers and
//! then the memories of the circuit, with 8 bytes for each value, of which an `i32` uses the first 4. `run(ticks)` does that many ticks with the same
//! inputs, and gives how many it did: it stops early after a tick in which the output `pause` isn't 0.

use crate::net::{Id, Net, Op, uses};
use crate::value;
use crate::widths::widths;
use murulang::wasm::ValTy;
use std::collections::{HashMap, HashSet};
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
    /// The group that it is a side of, and whether that is the side for a condition that isn't 0
    side: Option<(usize, bool)>,
    ops: Vec<Id>,
}

/// Choices with the same condition, which become one `if`
struct Group {
    test: Id,
    members: Vec<Id>,
    yes: usize,
    no: usize,
}

/// The place where each operation is done: the innermost part of the code that has all its uses.
struct Plan {
    scopes: Vec<Scope>,
    home: Vec<Option<usize>>,
    groups: Vec<Group>,
    /// The group of each `Choose`
    group: Vec<Option<usize>>,
    /// Of two groups in the same scope, the one that is worked out first because the other needs it
    first: HashMap<(usize, usize), usize>,
}

impl Plan {
    /// The scopes from the whole tick to this one
    fn way(&self, mut at: usize) -> Vec<usize> {
        let mut way = vec![at];
        while at != 0 {
            at = self.scopes[at].parent;
            way.push(at);
        }
        way.reverse();
        way
    }

    /// Where something has to be done that both scopes use. That is a scope around both, or one that comes earlier and always runs
    /// if the later one does: what it has worked out is still there.
    fn common(&mut self, net: &Net, a: usize, b: usize) -> usize {
        if a == b {
            return a;
        }
        let (a, b) = (self.way(a), self.way(b));
        let shared = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
        let around = a[shared - 1];
        let (a, b) = (&a[shared..], &b[shared..]);
        let (Some(one), Some(other)) = (a.first(), b.first()) else { return around };
        let group = |s: usize| self.scopes[s].side.expect("only the whole tick has none").0;
        let (g, h) = (group(*one), group(*other));
        let Some(first) = self.first(net, g, h) else { return around };
        let (first, then) = if first == g { (a, b) } else { (b, a) };
        let holds = |s: usize| self.scopes[s].side.map(|(g, side)| (self.groups[g].test, side));
        let runs = first.iter().take_while(|s| then.iter().any(|t| holds(*t) == holds(**s)));
        runs.last().copied().unwrap_or(around)
    }

    /// Which of two groups in the same scope is worked out first, if the other needs it
    fn first(&mut self, net: &Net, g: usize, h: usize) -> Option<usize> {
        let both = (g.min(h), g.max(h));
        if let Some(first) = self.first.get(&both) {
            return Some(*first);
        }
        let (of_g, of_h) = (&self.groups[g].members, &self.groups[h].members);
        let first = if g == h {
            return None;
        } else if self.needs(net, of_h, of_g) {
            g
        } else if self.needs(net, of_g, of_h) {
            h
        } else {
            return None;
        };
        self.first.insert(both, first);
        Some(first)
    }

    fn used(&mut self, net: &Net, id: Id, at: usize) {
        let home = self.home[id as usize].map_or(at, |h| self.common(net, h, at));
        self.home[id as usize] = Some(home);
    }

    /// Whether working out `from` needs one of `to`, if each group so far is worked out in one go.
    fn needs(&self, net: &Net, from: &[Id], to: &[Id]) -> bool {
        let mut target = vec![false; net.ops.len()];
        to.iter().for_each(|id| target[*id as usize] = true);
        let mut seen = vec![false; net.ops.len()];
        let mut groups = vec![false; self.groups.len()];
        let mut todo: Vec<Id> = from.to_vec();
        // The start doesn't count, but what it needs does.
        while let Some(id) = todo.pop() {
            for u in uses(net.ops[id as usize]) {
                if std::mem::replace(&mut seen[u as usize], true) {
                    continue;
                }
                todo.push(u);
                if target[u as usize] {
                    return true;
                }
                let Some(g) = self.group[u as usize] else { continue };
                if !std::mem::replace(&mut groups[g], true) {
                    if self.groups[g].members.iter().any(|m| target[*m as usize]) {
                        return true;
                    }
                    todo.extend(&self.groups[g].members);
                }
            }
        }
        false
    }
}

fn plan(net: &Net) -> Plan {
    let mut p = Plan {
        scopes: vec![Scope { parent: 0, depth: 0, side: None, ops: vec![] }],
        home: vec![None; net.ops.len()],
        groups: vec![],
        group: vec![None; net.ops.len()],
        first: HashMap::new(),
    };
    let mut open: HashMap<(usize, Id), Vec<usize>> = HashMap::new();
    net.ends().into_iter().for_each(|id| p.used(net, id, 0));
    // Backwards, so that all uses of an operation are placed before it.
    for id in (0..net.ops.len() as Id).rev() {
        let Some(at) = p.home[id as usize] else { continue };
        p.scopes[at].ops.push(id);
        let Op::Choose(test, a, b) = net.ops[id as usize] else {
            uses(net.ops[id as usize]).for_each(|u| p.used(net, u, at));
            continue;
        };
        p.used(net, test, at);
        let same = open.entry((at, test)).or_default();
        let fits = |g: &&usize| {
            let members = &p.groups[**g].members;
            !p.needs(net, members, &[id]) && !p.needs(net, &[id], members)
        };
        let g = same.iter().find(fits).copied().unwrap_or_else(|| {
            let depth = p.scopes[at].depth + 1;
            let yes = p.scopes.len();
            let group = p.groups.len();
            p.scopes.extend([true, false].map(|s| Scope { parent: at, depth, side: Some((group, s)), ops: vec![] }));
            p.groups.push(Group { test, members: vec![], yes, no: yes + 1 });
            same.push(p.groups.len() - 1);
            p.groups.len() - 1
        });
        p.groups[g].members.push(id);
        p.group[id as usize] = Some(g);
        let (yes, no) = (p.groups[g].yes, p.groups[g].no);
        p.used(net, a, yes);
        p.used(net, b, no);
    }
    p.scopes.iter_mut().for_each(|s| s.ops.reverse());
    p
}

/// An operation needs more than so many others before leaving it out is worth a branch.
const WORTH: usize = 12;

const AND: u16 = 0x71;
const OR: u16 = 0x72;

/// The same circuit, but where `and` and `or` of two bits have one that takes much longer to work out, the other one
/// chooses whether that happens.
fn lazy(net: &Net) -> Net {
    let mut net = net.with_bits();
    // How many operations a value needs, up to `most`
    let size = |net: &Net, id: Id, most: usize| {
        let (mut seen, mut todo) = (HashSet::from([id]), vec![id]);
        while let Some(id) = todo.pop().filter(|_| seen.len() <= most) {
            todo.extend(uses(net.ops[id as usize]).filter(|u| seen.insert(*u)));
        }
        seen.len()
    };
    let bits = widths(&net).full;
    for i in 0..net.ops.len() {
        let Op::Two(code @ (AND | OR), a, b) = net.ops[i] else { continue };
        if [a, b].iter().any(|v| bits[*v as usize] > 1 || net.constant(*v).is_some()) {
            continue;
        }
        let (of_a, of_b) = (size(&net, a, 4 * WORTH), size(&net, b, 4 * WORTH));
        let (test, other) = if of_a <= of_b { (a, b) } else { (b, a) };
        if of_a.abs_diff(of_b) > WORTH {
            net.ops[i] = if code == AND { Op::Choose(test, other, 0) } else { Op::Choose(test, 1, other) };
        }
    }
    net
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
    done: Vec<bool>,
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

    /// Eight bits for each of the lowest 8 bits of a value, as `value::spread`
    fn bits(&mut self, mask: Id) {
        self.get(mask);
        if self.net.types[mask as usize] == ValTy::I32 {
            self.code.instruction(&I::I64ExtendI32U);
        }
        let steps = [
            I::I64Const(255),
            I::I64And,
            I::I64Const(value::EACH as i64),
            I::I64Mul,
            I::I64Const(value::ONE_EACH as i64),
            I::I64And,
            I::I64Const(value::EACH as i64 * 0x7f),
            I::I64Add,
            I::I64Const(7),
            I::I64ShrU,
            I::I64Const(value::EACH as i64),
            I::I64And,
            I::I64Const(255),
            I::I64Mul,
        ];
        steps.iter().for_each(|i| {
            self.code.instruction(i);
        });
    }

    /// Whether an operation needs code: constants are written where they are used, and the rest is in locals already.
    fn has_code(&self, id: Id) -> bool {
        !matches!(self.net.ops[id as usize], Op::Const(_) | Op::Input(_) | Op::State(_))
    }

    fn scope(&mut self, at: usize) {
        for id in self.plan.scopes[at].ops.clone() {
            self.op(id, at);
        }
    }

    /// First does what an operation needs from the same scope.
    fn before(&mut self, id: Id, at: usize) {
        if self.plan.home[id as usize] == Some(at) {
            self.op(id, at);
        }
    }

    /// The same for all that a scope inside `at` needs
    fn before_scope(&mut self, inner: usize, at: usize) {
        for id in self.plan.scopes[inner].ops.clone() {
            uses(self.net.ops[id as usize]).for_each(|u| self.before(u, at));
            // Once for each group, not for each of its members
            if let Some(g) = self.plan.group[id as usize].filter(|g| self.plan.groups[*g].members[0] == id) {
                let (yes, no) = (self.plan.groups[g].yes, self.plan.groups[g].no);
                self.before_scope(yes, at);
                self.before_scope(no, at);
            }
        }
    }

    fn op(&mut self, id: Id, at: usize) {
        if !self.has_code(id) || std::mem::replace(&mut self.done[id as usize], true) {
            return;
        }
        let ty = self.net.types[id as usize];
        match self.net.ops[id as usize] {
            Op::Const(_) | Op::Input(_) | Op::State(_) => {}
            Op::Read(m, a) => {
                self.before(a, at);
                self.get(a);
                self.address(self.net.types[a as usize]);
                self.load(ty, self.places.memories[m as usize].0);
            }
            Op::One(code, a) => {
                self.before(a, at);
                self.get(a);
                self.code.raw([code as u8]);
            }
            Op::Two(code, a, b) => {
                self.before(a, at);
                self.before(b, at);
                self.get(a);
                self.get(b);
                self.code.raw([code as u8]);
            }
            Op::Choose(..) => return self.choices(self.plan.group[id as usize].unwrap(), at),
        }
        self.code.instruction(&I::LocalSet(self.locals[id as usize]));
    }

    fn choices(&mut self, g: usize, at: usize) {
        let group = &self.plan.groups[g];
        let (test, yes, no, members) = (group.test, group.yes, group.no, group.members.clone());
        members.iter().for_each(|m| self.done[*m as usize] = true);
        self.before(test, at);
        let sides = members.iter().map(|m| match self.net.ops[*m as usize] {
            Op::Choose(_, a, b) => (*m, a, b),
            _ => unreachable!(),
        });
        let sides: Vec<(Id, Id, Id)> = sides.collect();
        for (_, a, b) in &sides {
            self.before(*a, at);
            self.before(*b, at);
        }
        self.before_scope(yes, at);
        self.before_scope(no, at);
        let empty = |s: usize| !self.plan.scopes[s].ops.iter().any(|o| self.has_code(*o));
        if members.len() < 4 && empty(yes) && empty(no) {
            for (m, a, b) in sides {
                self.get(a);
                self.get(b);
                self.get(test);
                self.code.instruction(&I::Select);
                self.code.instruction(&I::LocalSet(self.locals[m as usize]));
            }
            return;
        }
        self.get(test);
        self.code.instruction(&I::If(BlockType::Empty));
        self.scope(yes);
        for (m, a, _) in &sides {
            self.get(*a);
            self.code.instruction(&I::LocalSet(self.locals[*m as usize]));
        }
        self.code.instruction(&I::Else);
        self.scope(no);
        for (m, _, b) in &sides {
            self.get(*b);
            self.code.instruction(&I::LocalSet(self.locals[*m as usize]));
        }
        self.code.instruction(&I::End);
    }
}

pub fn wasm(net: &Net) -> (Vec<u8>, Places) {
    let net = &lazy(net);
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
    // For writes to some bytes of a word
    let (cell, kept) = (local(ValTy::I32), local(ValTy::I64));
    let code = Function::new_with_locals_types(types);
    let mut w = Writer { net, plan: plan(net), places: &places, locals, done: vec![false; net.ops.len()], code };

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
            if let Some(mask) = t.mask {
                w.code.instruction(&I::LocalTee(cell));
                w.code.instruction(&I::LocalGet(cell));
                w.load(memory.item, places.memories[m].0);
                w.bits(mask);
                w.code.instruction(&I::LocalTee(kept));
                w.code.instruction(&I::I64Const(-1));
                w.code.instruction(&I::I64Xor);
                w.code.instruction(&I::I64And);
                w.get(t.value);
                w.code.instruction(&I::LocalGet(kept));
                w.code.instruction(&I::I64And);
                w.code.instruction(&I::I64Or);
            } else {
                w.get(t.value);
            }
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
