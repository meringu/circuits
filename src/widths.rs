//! How many wires each value needs. Murulang has numbers of 32 and 64 bits, but a circuit that counts to 5 needs 3 wires.
//! There are two ways to save some: bits that are always 0, and bits that nothing looks at.

use crate::net::{Id, Net, Op};
use crate::value::{self, bits};
use murulang::wasm::op;

pub struct Widths {
    /// For each operation. Zeros above its wires give the right value if `exact`; otherwise nobody looks there.
    pub ops: Vec<u32>,
    pub state: Vec<u32>,
    /// Bits of the address of each memory
    pub address: Vec<u32>,
    pub items: Vec<u32>,
    /// Bits that can be other than 0, whether anything looks at them or not
    pub full: Vec<u32>,
}

fn size(v: u64) -> u32 {
    64 - v.leading_zeros()
}

pub fn widths(net: &Net) -> Widths {
    let (full, state) = low(net);
    let (need, need_state) = needed(net, &full);
    let ops: Vec<u32> = full.iter().zip(&need).map(|(a, b)| *a.min(b)).collect();
    let state = state.iter().zip(&need_state).map(|(a, b)| *a.min(b)).collect();
    let mut address = vec![0; net.memories.len()];
    for op in &net.ops {
        if let Op::Read(m, a) = op {
            address[*m as usize] = address[*m as usize].max(full[*a as usize]);
        }
    }
    let mut items = Vec::new();
    for (m, a) in net.memories.iter().zip(&mut address) {
        items.push(m.write.map_or(0, |w| full[w.value as usize]));
        if let Some(w) = m.write {
            *a = (*a).max(full[w.to as usize]);
        }
    }
    Widths { ops, state, address, items, full }
}

/// For each value, how many of its lowest bits can be other than 0.
fn low(net: &Net) -> (Vec<u32>, Vec<u32>) {
    let mut state: Vec<u32> = net.state.iter().map(|r| size(r.start)).collect();
    loop {
        let mut w: Vec<u32> = Vec::with_capacity(net.ops.len());
        for (op, ty) in net.ops.iter().zip(&net.types) {
            let all = bits(*ty);
            let at = |id: Id| w[id as usize];
            let width = match *op {
                Op::Const(v) => size(v),
                Op::Input(i) => net.inputs[i as usize].width,
                Op::State(i) => state[i as usize],
                Op::Read(..) => all,
                Op::Choose(_, a, b) => at(a).max(at(b)),
                Op::One(code, a) => match value::name(code) {
                    "eqz" => 1,
                    "clz" | "ctz" | "popcnt" => size(bits(op::info(code).operand) as u64),
                    "extend_i32_s" if at(a) == 32 => 64,
                    _ => at(a),
                },
                Op::Two(code, a, b) => {
                    let by = net.constant(b).map(|v| (v % all as u64) as u32);
                    let most = by.unwrap_or_else(|| if at(b) > 6 { all } else { (1 << at(b)) - 1 }).min(all);
                    match value::name(code) {
                        "and" => at(a).min(at(b)),
                        "or" | "xor" => at(a).max(at(b)),
                        "add" => at(a).max(at(b)) + 1,
                        "mul" => at(a) + at(b),
                        "shl" => at(a) + most,
                        "shr_u" => at(a) - by.unwrap_or(0).min(at(a)),
                        "shr_s" if at(a) < all => at(a) - by.unwrap_or(0).min(at(a)),
                        "sub" | "shr_s" | "rotl" | "rotr" => all,
                        _ => 1,
                    }
                }
            };
            w.push(width.min(all));
        }
        let mut same = true;
        for (s, r) in state.iter_mut().zip(&net.state) {
            let next = w[r.next as usize];
            same &= next <= *s;
            *s = next.max(*s);
        }
        if same {
            return (w, state);
        }
    }
}

/// For each value, how many of its lowest bits something looks at.
fn needed(net: &Net, full: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let mut state = vec![0; net.state.len()];
    loop {
        let mut need = vec![0u32; net.ops.len()];
        let look = |need: &mut Vec<u32>, id: Id, n: u32| need[id as usize] = need[id as usize].max(n);
        net.outputs.iter().for_each(|o| look(&mut need, o.from, 64));
        net.state.iter().zip(&state).for_each(|(r, n)| look(&mut need, r.next, *n));
        net.memories.iter().filter_map(|m| m.write).for_each(|w| {
            [w.on, w.to, w.value].into_iter().for_each(|id| look(&mut need, id, 64));
        });
        for i in (0..net.ops.len()).rev() {
            let n = need[i];
            if n == 0 {
                continue;
            }
            match net.ops[i] {
                Op::Const(_) | Op::Input(_) | Op::State(_) => {}
                Op::Read(_, a) => look(&mut need, a, 64),
                Op::Choose(c, a, b) => {
                    look(&mut need, c, 64);
                    look(&mut need, a, n);
                    look(&mut need, b, n);
                }
                Op::One(code, a) => {
                    let n = if matches!(value::name(code), "wrap_i64" | "extend_i32_u") { n.min(32) } else { 64 };
                    look(&mut need, a, n);
                }
                Op::Two(code, a, b) => {
                    let by = net.constant(b).map(|v| (v % bits(net.types[i]) as u64) as u32);
                    let (x, y) = match (value::name(code), by) {
                        ("add" | "sub" | "mul" | "or" | "xor", _) => (n, n),
                        // Where one side is always 0, nobody looks at the other.
                        ("and", _) => (n.min(full[b as usize]), n.min(full[a as usize])),
                        ("shl", Some(by)) => (n.saturating_sub(by), 64),
                        ("shl", None) => (n, 64),
                        ("shr_u" | "shr_s", Some(by)) => (n + by, 64),
                        _ => (64, 64),
                    };
                    look(&mut need, a, x);
                    look(&mut need, b, y);
                }
            }
        }
        let mut same = true;
        for (op, n) in net.ops.iter().zip(&need) {
            if let Op::State(i) = op {
                same &= *n <= state[*i as usize];
                state[*i as usize] = state[*i as usize].max(*n);
            }
        }
        if same {
            return (need, state);
        }
    }
}
