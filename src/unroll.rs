//! From a Murulang program to a circuit. `start` gives the state at the beginning, and `step` takes the state and the
//! inputs, and gives the next state and the outputs. Calls are copied in, and loops and lists are worked out here, so
//! both have to end without knowing the state or the inputs.

use crate::net::{Id, Input, Memory, Net, Op, Output, Register, Write};
use crate::value;
use murulang::ir::{Body, Const, E, Func};
use murulang::parts::{Export, Parts, Port};
use murulang::wasm::{ValTy, mem};
use std::collections::BTreeMap;
use std::rc::Rc;

const MAX_DEPTH: usize = 200;
const MAX_CALLS: usize = 1_000_000;

/// Lists while compiling: what each address holds, with the instruction that loads it.
#[derive(Clone)]
struct Lists {
    cells: Rc<BTreeMap<i64, (u16, Id)>>,
    bytes: Rc<BTreeMap<i64, u8>>,
    top: i64,
}

/// What the result is for
#[derive(Clone, Copy, PartialEq)]
enum Use {
    Circuit,
    /// A list for the graphics processor, which has numbers of 32 bits, with a fraction too
    Pixels,
}

struct Build<'a> {
    funcs: &'a [Func],
    what: Use,
    net: Net,
    lists: Lists,
    depth: usize,
    calls: usize,
}

enum Flow {
    Done(Vec<Id>),
    /// The function calls itself as the last thing it does.
    Again(Vec<Id>),
}

/// The circuit of a program that has `start` and `step`.
pub fn circuit(name: &str, parts: &Parts) -> Result<Net, String> {
    let find = |n: &str| parts.exports.iter().find(|e| e.name == n);
    let start = find("start").ok_or("a circuit needs `start`, the state at the beginning")?;
    let step = find("step").ok_or("a circuit needs `step`, which gives the next state and the outputs")?;
    if !start.params.is_empty() {
        return Err("`start` can't have parameters".into());
    }
    let state = step.params.first().ok_or("the first parameter of `step` has to be the state")?;
    if *state != start.result {
        return Err("the first parameter of `step` has to have the type of `start`".into());
    }
    let outputs = results(step, state)?;

    let mut b = Build::new(name, parts, Use::Circuit);
    let begin = b.call(start.func, vec![])?;
    let mut args = Vec::new();
    for (i, (port, value)) in state.iter().zip(&begin).enumerate() {
        whole(port)?;
        let start = b.net.constant(*value).ok_or("`start` can't read a memory")?;
        b.net.state.push(Register { name: port.name.clone(), start, next: 0 });
        args.push(b.net.push(Op::State(i as u32), port.ty));
    }
    for (n, param) in step.params.iter().enumerate().skip(1) {
        for port in param {
            whole(port)?;
            let name = match (port.name.is_empty(), step.params.len()) {
                (true, 2) => "in".into(),
                (true, _) => format!("in{n}"),
                _ => port.name.clone(),
            };
            b.net.inputs.push(Input { name, width: width(port) });
            args.push(b.net.push(Op::Input(b.net.inputs.len() as u32 - 1), port.ty));
        }
    }
    let out = b.call(step.func, args)?;
    let (next, rest) = out.split_at(state.len());
    b.net.state.iter_mut().zip(next).for_each(|(r, id)| r.next = *id);
    b.net.outputs =
        outputs.into_iter().zip(rest).map(|((name, width), from)| Output { name, width, from: *from }).collect();
    let mut net = b.net;
    writes(&mut net)?;
    net.sweep();
    Ok(net)
}

/// What `pixel` does, as one list. Its inputs are x and y, and its outputs what it gives. The memory `job` has the
/// values of the job, and the others are all the memory of the computer, with addresses in bytes.
pub fn pixels(name: &str, parts: &Parts) -> Result<Net, String> {
    let pixel = parts.exports.iter().find(|e| e.name == "pixel");
    let pixel = pixel.ok_or("a picture needs `pixel`, which gives the colour at x and y")?;
    let places: Vec<&Port> = pixel.params.iter().flatten().collect();
    if places.iter().map(|p| p.ty).ne([ValTy::I32, ValTy::I32]) {
        return Err("`pixel` has to have two parameters, x and y, which are `i32`".into());
    }
    let mut b = Build::new(name, parts, Use::Pixels);
    let mut args = Vec::new();
    for (i, name) in ["x", "y"].into_iter().enumerate() {
        b.net.inputs.push(Input { name: name.into(), width: 32 });
        args.push(b.net.push(Op::Input(i as u32), ValTy::I32));
    }
    let out = b.call(pixel.func, args)?;
    let outputs = pixel.result.iter().zip(out);
    b.net.outputs = outputs.map(|(p, from)| Output { name: p.name.clone(), width: 32, from }).collect();
    b.net.sweep();
    Ok(b.net)
}

fn width(port: &Port) -> u32 {
    if port.bool { 1 } else { value::bits(port.ty) }
}

fn whole(port: &Port) -> Result<(), String> {
    match port.ty {
        ValTy::I32 | ValTy::I64 => Ok(()),
        _ => Err(format!("`{}` is a floating-point number, which a circuit can't hold", port.name)),
    }
}

/// The names of the outputs: what follows the state in the result of `step`.
fn results(step: &Export, state: &[Port]) -> Result<Vec<(String, u32)>, String> {
    if step.result == state {
        return Ok(vec![]);
    }
    let strip = |p: &Port, n: &str| p.name.strip_prefix(n).map(|r| r.trim_start_matches('.').to_string());
    let (first, rest) = step.result.split_at(state.len().min(step.result.len()));
    let same = first.len() == state.len()
        && first.iter().zip(state).all(|(a, b)| strip(a, "0").as_deref() == Some(&b.name) && a.ty == b.ty);
    if !same {
        return Err("the result of `step` has to be the state, or a pair of the state and the outputs".into());
    }
    let mut names = Vec::new();
    for p in rest {
        whole(p)?;
        let name = strip(p, "1").ok_or("the result of `step` can only be a pair: put the outputs in a record")?;
        names.push((if name.is_empty() { "out".into() } else { name }, width(p)));
    }
    Ok(names)
}

/// A memory `regs` is written by the outputs `regs.on`, `regs.to` and `regs.value`, which can be a part of another record. With
/// `regs.mask` too, only the bytes change that have a 1 there.
fn writes(net: &mut Net) -> Result<(), String> {
    for m in 0..net.memories.len() {
        let name = net.memories[m].name.clone();
        let is = |o: &Output, part: &str| {
            let rest = o.name.strip_suffix(part).and_then(|n| n.strip_suffix('.')).and_then(|n| n.strip_suffix(&name));
            rest.is_some_and(|r| r.is_empty() || r.ends_with('.'))
        };
        let find = |part: &str| net.outputs.iter().find(|o| is(o, part)).map(|o| o.from);
        let write = match (find("on"), find("to"), find("value")) {
            (Some(on), Some(to), Some(value)) => Write { on, to, value, mask: find("mask") },
            (None, None, None) => continue,
            _ => return Err(format!("writing to `{name}` needs an output `{name}` with `on`, `to` and `value`")),
        };
        if net.types[write.value as usize] != net.memories[m].item {
            return Err(format!("`{name}.value` has to have the type that `{name}` gives"));
        }
        if write.mask.is_some() && net.memories[m].item != ValTy::I64 {
            return Err(format!("`{name}.mask` is only for a memory of `i64`"));
        }
        net.memories[m].write = Some(write);
        net.outputs.retain(|o| !["on", "to", "value", "mask"].iter().any(|p| is(o, p)));
    }
    Ok(())
}

impl Build<'_> {
    fn new<'a>(name: &str, parts: &'a Parts, what: Use) -> Build<'a> {
        let data = parts.data.iter().enumerate().map(|(i, b)| (parts.data_start as i64 + i as i64, *b)).collect();
        let top = (parts.data_start as i64 + parts.data.len() as i64 + 15) & !15;
        let lists = Lists { cells: Rc::default(), bytes: Rc::new(data), top };
        let net = Net { name: name.into(), ..Net::default() };
        Build { funcs: &parts.funcs, what, net, lists, depth: 0, calls: 0 }
    }

    fn known(&self, id: Id, what: &str) -> Result<i64, String> {
        let v = self.net.constant(id).ok_or_else(|| format!("{what} has to be known while compiling"))?;
        Ok(v as u32 as i32 as i64)
    }

    fn call(&mut self, id: usize, args: Vec<Id>) -> Result<Vec<Id>, String> {
        let f = &self.funcs[id];
        self.calls += 1;
        if self.depth == MAX_DEPTH || self.calls > MAX_CALLS {
            return Err(format!(
                "`{}` calls itself too often. What ends the repeating can't depend on {}",
                f.name,
                if self.what == Use::Pixels { "the pixel or the values of the job" } else { "the state or the inputs" }
            ));
        }
        let e = match &f.body {
            Body::Ir(e) => e,
            Body::Host { module, field, pure: true }
                if module == "memory" || (module == "job" && self.what == Use::Pixels) =>
            {
                let field = if module == "job" { module } else { field };
                let ([at], [item]) = (&args[..], &f.results[..]) else {
                    return Err(format!("the memory `{field}` has to take one address and give one number"));
                };
                let m =
                    self.net.memories.iter().position(|m| m.name == *field && m.item == *item).unwrap_or_else(|| {
                        self.net.memories.push(Memory { name: field.clone(), item: *item, write: None });
                        self.net.memories.len() - 1
                    });
                return Ok(vec![self.net.push(Op::Read(m as u32, *at), *item)]);
            }
            _ => return Err(format!("a circuit can't use `{}`", f.name)),
        };
        // Nothing is freed or changed in place here, so nobody has to count who holds a block.
        match f.name.as_str() {
            "dup!" | "release!" | "free!" => return Ok(vec![]),
            "fits!" => return Ok(vec![self.net.fixed(0, ValTy::I32)]),
            _ => {}
        }
        self.depth += 1;
        let mut locals = args;
        let out = loop {
            locals.resize(f.locals.len(), 0);
            match self.last(e, &mut locals, id)? {
                Flow::Done(out) => break out,
                Flow::Again(args) => locals = args,
            }
            self.calls += 1;
            if self.calls > MAX_CALLS {
                return Err(format!("`{}` never stops", f.name));
            }
        };
        self.depth -= 1;
        Ok(out)
    }

    /// An expression whose value is the result of function `id`.
    fn last(&mut self, e: &E, locals: &mut Vec<Id>, id: usize) -> Result<Flow, String> {
        match e {
            E::Let(names, value, body) => {
                self.bind(names, value, locals)?;
                self.last(body, locals, id)
            }
            E::If(c, a, b) => {
                let test = self.one(c, locals)?;
                match self.net.constant(test) {
                    Some(0) => self.last(b, locals, id),
                    Some(_) => self.last(a, locals, id),
                    None => Ok(Flow::Done(self.both(test, a, b, locals)?)),
                }
            }
            E::Call(to, args) if *to == id => Ok(Flow::Again(self.many(args, locals)?)),
            e => Ok(Flow::Done(self.expr(e, locals)?)),
        }
    }

    fn bind(&mut self, names: &[usize], value: &E, locals: &mut Vec<Id>) -> Result<(), String> {
        let value = self.expr(value, locals)?;
        names.iter().zip(value).for_each(|(l, v)| locals[*l] = v);
        Ok(())
    }

    /// Both sides of an `if` whose condition isn't known become hardware, and the condition chooses.
    fn both(&mut self, c: Id, a: &E, b: &E, locals: &mut Vec<Id>) -> Result<Vec<Id>, String> {
        let before = self.lists.clone();
        let a = self.expr(a, locals)?;
        let after = std::mem::replace(&mut self.lists, before);
        let b = self.expr(b, locals)?;
        self.lists.top = self.lists.top.max(after.top);
        if !Rc::ptr_eq(&after.cells, &self.lists.cells) {
            for (at, (ty, x)) in after.cells.iter() {
                let new = match self.lists.cells.get(at) {
                    Some((other, y)) if other == ty && x != y => self.net.choose(c, *x, *y),
                    Some(_) => continue,
                    None => *x,
                };
                Rc::make_mut(&mut self.lists.cells).insert(*at, (*ty, new));
            }
        }
        Ok(a.into_iter().zip(b).map(|(a, b)| self.net.choose(c, a, b)).collect())
    }

    fn one(&mut self, e: &E, locals: &mut Vec<Id>) -> Result<Id, String> {
        Ok(self.expr(e, locals)?[0])
    }

    fn many(&mut self, items: &[E], locals: &mut Vec<Id>) -> Result<Vec<Id>, String> {
        let mut out = Vec::new();
        for i in items {
            out.extend(self.expr(i, locals)?);
        }
        Ok(out)
    }

    fn check(&self, code: u16) -> Result<(), String> {
        let name = value::name(code);
        if self.what == Use::Pixels {
            if crate::graphics::compile::known(code) {
                return Ok(());
            }
            return Err(if name.starts_with("div") || name.starts_with("rem") {
                "a picture can't divide whole numbers: use shifts, or `f32`".into()
            } else {
                format!(
                    "a picture can only use `i32`, `f32` and `bool`, and not `{}`",
                    murulang::wasm::op::info(code).name
                )
            });
        }
        if value::known(code) {
            return Ok(());
        }
        Err(if name.starts_with("div") || name.starts_with("rem") {
            "a circuit can't divide in one tick: use shifts, or a divider that takes several ticks".into()
        } else {
            "a circuit can't work with floating-point numbers".into()
        })
    }

    fn expr(&mut self, e: &E, locals: &mut Vec<Id>) -> Result<Vec<Id>, String> {
        Ok(vec![match e {
            E::Const(Const::I32(n)) => self.net.fixed(*n as u32 as u64, ValTy::I32),
            E::Const(Const::I64(n)) => self.net.fixed(*n as u64, ValTy::I64),
            E::Const(Const::F32(n)) if self.what == Use::Pixels => self.net.fixed(*n as u64, ValTy::F32),
            E::Const(_) if self.what == Use::Pixels => return Err("a picture can't use `f64`: use `f32`".into()),
            E::Const(_) => return Err("a circuit can't work with floating-point numbers".into()),
            E::Local(l) => locals[*l],
            E::Op1(o, a) => {
                self.check(*o)?;
                let a = self.one(a, locals)?;
                self.net.work(*o, a, None)
            }
            E::Op2(o, a, b) => {
                self.check(*o)?;
                let a = self.one(a, locals)?;
                let b = self.one(b, locals)?;
                self.net.work(*o, a, Some(b))
            }
            E::Let(names, value, body) => {
                self.bind(names, value, locals)?;
                return self.expr(body, locals);
            }
            E::Multi(items) => return self.many(items, locals),
            E::Call(id, args) => {
                let args = self.many(args, locals)?;
                return self.call(*id, args);
            }
            E::If(c, a, b) => {
                let c = self.one(c, locals)?;
                return match self.net.constant(c) {
                    Some(0) => self.expr(b, locals),
                    Some(_) => self.expr(a, locals),
                    None => self.both(c, a, b, locals),
                };
            }
            E::Mem(code, offset, args) => {
                let args = self.many(args, locals)?;
                return self.list(*code, *offset, &args);
            }
            E::Slot(_) => return Err("a circuit can't pass functions to the host".into()),
        }])
    }

    fn list(&mut self, code: u16, offset: u32, args: &[Id]) -> Result<Vec<Id>, String> {
        const PLACE: &str = "the length of a list, and the position of an item in it,";
        let text = || Err("a circuit can't use text".to_string());
        match code {
            mem::GLOBAL_GET => Ok(vec![self.net.fixed(self.lists.top as u64, ValTy::I32)]),
            mem::GLOBAL_SET => {
                self.lists.top = self.known(args[0], PLACE)?;
                Ok(vec![])
            }
            // Always enough
            mem::SIZE => Ok(vec![self.net.fixed(0xffff, ValTy::I32)]),
            mem::COPY => {
                let (to, from) = (self.known(args[0], PLACE)?, self.known(args[1], PLACE)?);
                let n = self.known(args[2], PLACE)?;
                let cells: Vec<_> = self.lists.cells.range(from..from + n).map(|(k, v)| (k - from + to, *v)).collect();
                let bytes: Vec<_> = self.lists.bytes.range(from..from + n).map(|(k, v)| (k - from + to, *v)).collect();
                Rc::make_mut(&mut self.lists.cells).extend(cells);
                Rc::make_mut(&mut self.lists.bytes).extend(bytes);
                Ok(vec![])
            }
            mem::UNREACHABLE => {
                Err("this circuit would stop with an error, such as reading past the end of a list".into())
            }
            mem::LOAD_BYTE | mem::STORE_BYTE => text(),
            _ if mem::result(code).is_some() => {
                let ty = mem::result(code).unwrap();
                let at = self.known(args[0], PLACE)? + offset as i64;
                match self.lists.cells.get(&at) {
                    Some((other, id)) if *other == code => Ok(vec![*id]),
                    Some(_) => text(),
                    None => {
                        let size = value::bits(ty) as i64 / 8;
                        let bytes = self.lists.bytes.range(at..at + size);
                        let v = bytes.fold(0, |v, (i, b)| v | (*b as u64) << (8 * (i - at)));
                        Ok(vec![self.net.fixed(v, ty)])
                    }
                }
            }
            _ if args.len() == 2 => {
                let at = self.known(args[0], PLACE)? + offset as i64;
                Rc::make_mut(&mut self.lists.cells).insert(at, (code - 14, args[1]));
                Ok(vec![])
            }
            _ => Err("this circuit uses too much memory while compiling".into()),
        }
    }
}
