//! From a Murulang program that gives the colour of a pixel to a list for the graphics processor.
//!
//! `pixel` gets x and y. It gives a colour, which goes to its place in the picture that starts at the job's first value and
//! has as many bytes in a line as the second value says. Or it gives a record with `colour` and `on`, which leaves the picture as it is
//! where `on` is false, or records with `to`, `value` and `on`, which go to the address `to`. A tuple or a record can have several of these.

use super::list::{self, MOST, REGISTERS, Unit};
use crate::net::{Id, Net, Op};
use crate::value;
use murulang::wasm::{ValTy, op};
use std::collections::HashMap;

/// A list in the form that the graphics processor reads
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct List {
    /// How many units the first part has, which runs once for each job
    pub once: usize,
    pub units: Vec<u32>,
}

impl List {
    /// What a job points to. The number of bytes can be divided by 8.
    pub fn bytes(&self) -> Vec<u8> {
        let units = [self.once as u32, self.units.len() as u32].into_iter().chain(self.units.iter().copied());
        let fill = (self.units.len() % 2 == 1).then_some(0);
        units.chain(fill).flat_map(u32::to_le_bytes).collect()
    }
}

impl std::fmt::Display for List {
    /// One operation in each line, with the registers as `r` and a number
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let mut at = 0;
        while let Some(code) = self.units.get(at) {
            if at == self.once {
                writeln!(f, "for each 8 pixels:")?;
            }
            let Unit { op, to, a, b, c } = Unit::from(*code);
            let name = list::NAMES.iter().find(|n| n.0 == op).map_or("?", |n| n.1);
            let next = self.units.get(at + 1).copied().unwrap_or(0);
            match op {
                list::CONST => writeln!(f, "  r{to} = {:#x} or {:?}", next, f32::from_bits(next))?,
                list::LOAD => writeln!(f, "  r{to} = memory at r{a} + {}", Unit::from(*code).offset())?,
                list::STORE => writeln!(f, "  memory at r{a} = r{b}")?,
                list::STORE_IF => writeln!(f, "  memory at r{a} = r{b} if r{c}")?,
                list::CHOOSE => writeln!(f, "  r{to} = if r{c} then r{a} else r{b}")?,
                _ if list::has_two(op) => writeln!(f, "  r{to} = {name} r{a} r{b}")?,
                _ => writeln!(f, "  r{to} = {name} r{a}")?,
            }
            at += if op == list::CONST { 2 } else { 1 };
        }
        Ok(())
    }
}

/// The operation for an instruction, and whether its operands change places
fn plain(code: u16) -> Option<(u8, bool)> {
    use list::*;
    let info = op::info(code);
    let fraction = match (info.operand, info.result) {
        (ValTy::I32, ValTy::I32) => false,
        (ValTy::F32 | ValTy::I32, ValTy::F32 | ValTy::I32) => true,
        _ => return None,
    };
    Some(match (value::name(code), fraction) {
        ("add", false) => (ADD, false),
        ("sub", false) => (SUB, false),
        ("mul", false) => (MUL, false),
        ("and", _) => (AND, false),
        ("or", _) => (OR, false),
        ("xor", _) => (XOR, false),
        ("shl", _) => (SHL, false),
        ("shr_s", _) => (SHR_S, false),
        ("shr_u", _) => (SHR_U, false),
        ("eq", false) => (EQ, false),
        ("ne", false) => (NE, false),
        ("lt_s", _) => (LT_S, false),
        ("lt_u", _) => (LT_U, false),
        ("gt_s", _) => (LT_S, true),
        ("gt_u", _) => (LT_U, true),
        ("le_s", _) => (LE_S, false),
        ("le_u", _) => (LE_U, false),
        ("ge_s", _) => (LE_S, true),
        ("ge_u", _) => (LE_U, true),
        ("clz", _) => (CLZ, false),
        ("ctz", _) => (CTZ, false),
        ("popcnt", _) => (POPCNT, false),
        ("eqz", _) => (EQZ, false),
        ("add", true) => (F_ADD, false),
        ("sub", true) => (F_SUB, false),
        ("mul", true) => (F_MUL, false),
        ("min", _) => (F_MIN, false),
        ("max", _) => (F_MAX, false),
        ("eq", true) => (F_EQ, false),
        ("ne", true) => (F_NE, false),
        ("lt", _) => (F_LT, false),
        ("gt", _) => (F_LT, true),
        ("le", _) => (F_LE, false),
        ("ge", _) => (F_LE, true),
        ("floor", _) => (FLOOR, false),
        ("ceil", _) => (CEIL, false),
        ("trunc", _) => (TRUNC, false),
        ("nearest", _) => (NEAREST, false),
        ("trunc_sat_f32_s", _) => (TO_INT, false),
        ("convert_i32_s", _) => (FROM_INT, false),
        ("div", _) => (F_DIV, false),
        ("sqrt", _) => (SQRT, false),
        _ => return None,
    })
}

const SIGN: u32 = 1 << 31;

/// Whether a picture can use this instruction. A few become several operations.
pub fn known(code: u16) -> bool {
    let narrow = |t| matches!(t, ValTy::I32 | ValTy::F32);
    let info = op::info(code);
    plain(code).is_some()
        || narrow(info.operand)
            && narrow(info.result)
            && matches!(value::name(code), "rotl" | "rotr" | "neg" | "abs" | "copysign")
}

/// What an instruction with `f32` gives. `y` isn't used by instructions with one operand.
pub fn work(code: u16, x: u32, y: u32) -> u32 {
    match value::name(code) {
        "neg" => x ^ SIGN,
        "abs" => x & !SIGN,
        "copysign" => x & !SIGN | y & SIGN,
        _ => match plain(code).expect("the others aren't for pictures") {
            (op, false) => list::value(op, x, y),
            (op, true) => list::value(op, y, x),
        },
    }
}

/// A value of the list: where it comes from
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum From {
    Const(u32),
    /// The register that has it at the start
    Start(u8),
    /// What is at an address, and so many bytes further
    Load(usize, u32),
    Work(u8, [Option<usize>; 3]),
}

impl From {
    fn uses(self) -> impl Iterator<Item = usize> {
        let all = match self {
            From::Const(_) | From::Start(_) => [None; 3],
            From::Load(a, _) => [Some(a), None, None],
            From::Work(_, all) => all,
        };
        all.into_iter().flatten()
    }
}

const X: From = From::Start(0);
const Y: From = From::Start(1);
/// The address of the job's values. Only the first part of the list has it.
const VALUES: From = From::Start(2);

/// A value that goes to an address, if the third isn't 0
struct Store {
    to: usize,
    value: usize,
    on: Option<usize>,
}

#[derive(Default)]
struct Build {
    values: Vec<From>,
    seen: HashMap<From, usize>,
    /// Whether it can be different for each pixel
    varies: Vec<bool>,
    stores: Vec<Store>,
}

impl Build {
    fn value(&mut self, from: From) -> usize {
        if let Some(v) = self.seen.get(&from) {
            return *v;
        }
        // Another job, or this one, can write to the memory, so the first part reads only the job.
        let memory = matches!(from, From::Load(a, _) if self.values[a] != VALUES);
        let varies = from == X || from == Y || memory || from.uses().any(|u| self.varies[u]);
        self.values.push(from);
        self.varies.push(varies);
        self.seen.insert(from, self.values.len() - 1);
        self.values.len() - 1
    }

    fn work(&mut self, op: u8, a: usize, b: usize) -> usize {
        self.value(From::Work(op, [Some(a), Some(b), None]))
    }

    fn number(&mut self, n: u32) -> usize {
        self.value(From::Const(n))
    }

    fn job(&mut self, n: u32) -> usize {
        let values = self.value(VALUES);
        self.value(From::Load(values, n * 4))
    }

    /// The value at an address
    fn load(&mut self, at: usize) -> usize {
        if let From::Work(list::ADD, [Some(a), Some(b), None]) = self.values[at] {
            for (a, b) in [(a, b), (b, a)] {
                if let From::Const(n) = self.values[b]
                    && n % 4 == 0
                    && n < 4096 * 4
                {
                    return self.value(From::Load(a, n));
                }
            }
        }
        self.value(From::Load(at, 0))
    }

    /// One instruction of WebAssembly
    fn instruction(&mut self, code: u16, a: usize, b: Option<usize>) -> usize {
        if let Some((op, turned)) = plain(code) {
            return match (b, turned) {
                (None, _) => self.value(From::Work(op, [Some(a), None, None])),
                (Some(b), false) => self.work(op, a, b),
                (Some(b), true) => self.work(op, b, a),
            };
        }
        let name = value::name(code);
        if let ("rotl" | "rotr", Some(b)) = (name, b) {
            let zero = self.number(0);
            let back = self.work(list::SUB, zero, b);
            let (left, right) = if name == "rotl" { (b, back) } else { (back, b) };
            let (left, right) = (self.work(list::SHL, a, left), self.work(list::SHR_U, a, right));
            return self.work(list::OR, left, right);
        }
        let sign = self.number(SIGN);
        if name == "neg" {
            return self.work(list::XOR, a, sign);
        }
        let rest = self.number(!SIGN);
        let size = self.work(list::AND, a, rest);
        match b {
            Some(b) => {
                let sign = self.work(list::AND, b, sign);
                self.work(list::OR, size, sign)
            }
            None => size,
        }
    }
}

/// Which outputs belong together, as they have the same name but for its last part
#[derive(Default)]
struct Parts {
    on: Option<Id>,
    to: Option<Id>,
    value: Option<Id>,
    colour: Option<Id>,
}

fn stores(net: &Net) -> Result<Vec<Parts>, String> {
    let mut all: Vec<(&str, Parts)> = vec![];
    for o in &net.outputs {
        let (group, part) = o.name.rsplit_once('.').unwrap_or(("", &o.name));
        // A part of a tuple is a colour of its own.
        let alone = part.is_empty() || part.bytes().all(|b| b.is_ascii_digit());
        let group = if alone { &o.name[..] } else { group };
        let n = all.iter().position(|(g, _)| *g == group).unwrap_or_else(|| {
            all.push((group, Parts::default()));
            all.len() - 1
        });
        let parts = &mut all[n].1;
        let place = match part {
            "on" => &mut parts.on,
            "to" => &mut parts.to,
            "value" => &mut parts.value,
            "colour" => &mut parts.colour,
            _ if alone => &mut parts.colour,
            _ => return Err(format!("`pixel` can't give `{}`: only `colour`, `to`, `value` and `on`", o.name)),
        };
        *place = Some(o.from);
    }
    Ok(all.into_iter().map(|a| a.1).collect())
}

pub fn compile(name: &str, source: &str, files: crate::Files) -> Result<List, String> {
    let net = crate::unroll::pixels(name, &crate::parts(name, source, files)?)?;
    list(&net).map_err(|e| format!("{name}: {e}"))
}

pub fn list(net: &Net) -> Result<List, String> {
    let mut b = Build::default();
    let mut ids: Vec<usize> = vec![];
    for op in &net.ops {
        let id = |i: Id| ids[i as usize];
        let new = match *op {
            Op::Const(n) => b.number(n as u32),
            Op::Input(0) => b.value(X),
            Op::Input(_) => b.value(Y),
            Op::State(_) => unreachable!("a picture has no state"),
            Op::Read(m, a) if net.memories[m as usize].name == "job" => {
                let n = net.constant(a).filter(|n| *n < 4096);
                b.job(n.ok_or("which value of the job it needs has to be known while compiling, and below 4096")? as u32)
            }
            Op::Read(_, a) => b.load(id(a)),
            Op::One(code, a) => b.instruction(code, id(a), None),
            Op::Two(code, x, y) => b.instruction(code, id(x), Some(id(y))),
            Op::Choose(c, x, y) => b.value(From::Work(list::CHOOSE, [Some(id(x)), Some(id(y)), Some(id(c))])),
        };
        ids.push(new);
    }
    for parts in stores(net)? {
        let (to, value) = match parts {
            Parts { to: Some(to), value: Some(value), colour: None, .. } => (ids[to as usize], ids[value as usize]),
            Parts { to: None, value: None, colour: Some(colour), .. } => {
                let (start, line, four) = (b.job(0), b.job(1), b.number(2));
                let (x, y) = (b.value(X), b.value(Y));
                let (x, y) = (b.work(list::SHL, x, four), b.work(list::MUL, y, line));
                let y = b.work(list::ADD, start, y);
                (b.work(list::ADD, y, x), ids[colour as usize])
            }
            _ => return Err("`pixel` has to give a `colour`, or a `value` and the address `to`".into()),
        };
        let on = parts.on.map(|on| ids[on as usize]);
        match on.map(|on| b.values[on]) {
            Some(From::Const(0)) => {}
            Some(From::Const(_)) | None => b.stores.push(Store { to, value, on: None }),
            Some(_) => b.stores.push(Store { to, value, on }),
        }
    }
    if b.stores.is_empty() {
        return Err("`pixel` never writes anything".into());
    }

    // Constants stay in registers. If that leaves too few of them, those with the fewest uses are made where they are needed.
    let mut uses = vec![0; b.values.len()];
    let order = order(&b, &mut uses);
    let mut constants: Vec<usize> = (0..b.values.len()).filter(|v| matches!(b.values[*v], From::Const(_))).collect();
    constants.sort_by_key(|v| uses[*v]);
    let mut again = vec![false; b.values.len()];
    let mut next = constants.into_iter().filter(|v| uses[*v] > 0);
    loop {
        if let Some(list) = write(&b, &order, &again) {
            if list.units.len() > MOST {
                return Err(format!("it needs {} units, and a list has room for {MOST}", list.units.len()));
            }
            return Ok(list);
        }
        let v = next.next().ok_or(format!("it needs more than {REGISTERS} values at the same time"))?;
        again[v] = true;
    }
}

/// The values in the order in which they are worked out: each just before the first that needs it. Counts their uses.
fn order(b: &Build, count: &mut [u32]) -> Vec<usize> {
    fn visit(b: &Build, v: usize, count: &mut [u32], out: &mut Vec<usize>) {
        count[v] += 1;
        if count[v] == 1 {
            // What needs more of the list first, so that less has to be kept meanwhile
            let mut all: Vec<usize> = b.values[v].uses().collect();
            all.sort_by_key(|u| std::cmp::Reverse(*u));
            all.into_iter().for_each(|u| visit(b, u, count, out));
            out.push(v);
        }
    }
    let mut out = vec![];
    for s in &b.stores {
        [Some(s.value), s.on, Some(s.to)].into_iter().flatten().for_each(|v| visit(b, v, count, &mut out));
    }
    out
}

/// Writes one part of the list.
struct Writer<'a> {
    b: &'a Build,
    /// The register of each value that has one now
    place: Vec<Option<u8>>,
    free: Vec<bool>,
    /// How many uses are left in this part
    left: Vec<u32>,
    units: Vec<u32>,
    /// Constants without a register of their own
    again: &'a [bool],
}

impl Writer<'_> {
    fn take(&mut self) -> Option<u8> {
        let n = self.free.iter().position(|f| *f)?;
        self.free[n] = false;
        Some(n as u8)
    }

    fn constant(&mut self, n: u32) -> Option<u8> {
        let to = self.take()?;
        self.units.extend([Unit::new(list::CONST, to, 0, 0, 0).code(), n]);
        Some(to)
    }

    /// Writes an operation that uses these values, and gives the register that it changes if it `gives` something.
    fn unit(&mut self, op: u8, all: [Option<usize>; 3], offset: u32, gives: bool) -> Option<u8> {
        let mut at = [0; 3];
        let mut over = vec![];
        for (at, v) in at.iter_mut().zip(all) {
            let Some(v) = v else { continue };
            *at = match (self.b.values[v], self.place[v]) {
                (From::Const(n), None) if self.again[v] => {
                    let r = self.constant(n)?;
                    over.push(r);
                    r
                }
                (_, place) => place.expect("it was worked out before"),
            };
        }
        for v in all.into_iter().flatten() {
            self.left[v] -= 1;
            if self.left[v] == 0
                && let Some(r) = self.place[v].take()
            {
                over.push(r);
            }
        }
        // The result can go to where one of the operands was.
        over.into_iter().for_each(|r| self.free[r as usize] = true);
        let to = if gives { self.take()? } else { 0 };
        let unit = match op {
            list::LOAD => Unit::new(op, to, at[0], ((offset / 4) & 63) as u8, (offset >> 8) as u8),
            _ => Unit::new(op, to, at[0], at[1], at[2]),
        };
        self.units.push(unit.code());
        Some(to)
    }

    fn value(&mut self, v: usize) -> Option<()> {
        let to = match self.b.values[v] {
            From::Start(r) => r,
            From::Const(_) if self.again[v] => return Some(()),
            From::Const(n) => self.constant(n)?,
            From::Load(a, offset) => self.unit(list::LOAD, [Some(a), None, None], offset, true)?,
            From::Work(op, all) => self.unit(op, all, 0, true)?,
        };
        self.place[v] = Some(to);
        Some(())
    }
}

/// The list, or nothing if there aren't enough registers
fn write(b: &Build, order: &[usize], again: &[bool]) -> Option<List> {
    let none = vec![0; b.values.len()];
    let mut w = Writer {
        b,
        place: vec![None; b.values.len()],
        free: vec![true; REGISTERS],
        left: none.clone(),
        units: vec![],
        again,
    };
    // How often each part uses a value
    let (mut first, mut second) = (none.clone(), none);
    for v in order {
        let part = if b.varies[*v] { &mut second } else { &mut first };
        b.values[*v].uses().for_each(|u| part[u] += 1);
    }
    for s in &b.stores {
        [Some(s.value), Some(s.to), s.on].into_iter().flatten().for_each(|v| second[v] += 1);
    }

    // The second part uses 0 and 1 for x and y.
    w.free[..3].fill(false);
    let values = b.seen.get(&VALUES).copied();
    // What the second part needs is never free in between.
    w.left = first.iter().zip(&second).map(|(a, b)| if *b > 0 { u32::MAX } else { *a }).collect();
    for v in order.iter().filter(|v| !b.varies[**v]) {
        w.value(*v)?;
    }
    if values.is_none_or(|v| w.place[v].is_none()) {
        w.free[2] = true;
    }
    let once = w.units.len();

    let keeps: Vec<u8> = w.place.iter().flatten().copied().collect();
    w.free.iter_mut().enumerate().for_each(|(r, f)| *f = r > 1 && !keeps.contains(&(r as u8)));
    // These registers have to keep what they have until the next 8 pixels.
    w.left = second.iter().zip(&b.varies).map(|(n, varies)| if *varies { *n } else { u32::MAX }).collect();
    for (r, start) in [X, Y].into_iter().enumerate() {
        w.free[r] = !b.seen.contains_key(&start);
    }
    for v in order.iter().filter(|v| b.varies[**v]) {
        w.value(*v)?;
    }
    for s in &b.stores {
        let op = if s.on.is_some() { list::STORE_IF } else { list::STORE };
        w.unit(op, [Some(s.to), Some(s.value), s.on], 0, false)?;
    }
    Some(List { once, units: w.units })
}
