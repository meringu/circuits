//! Runs a circuit one operation at a time. It is slow and simple, and the other ways to run one are compared with it.

use crate::net::{Net, Op};
use crate::value;
use std::collections::HashMap;

pub struct Run<'a> {
    pub net: &'a Net,
    pub state: Vec<u64>,
    pub memories: Vec<HashMap<u64, u64>>,
    values: Vec<u64>,
}

impl<'a> Run<'a> {
    pub fn new(net: &'a Net) -> Self {
        let state = net.state.iter().map(|r| r.start).collect();
        Run { net, state, memories: vec![HashMap::new(); net.memories.len()], values: vec![0; net.ops.len()] }
    }

    /// One tick, and then the tock that stores what comes out of it. Gives the outputs.
    pub fn tick(&mut self, inputs: &[u64]) -> Vec<u64> {
        let v = &mut self.values;
        for (i, op) in self.net.ops.iter().enumerate() {
            v[i] = match *op {
                Op::Const(n) => n,
                Op::Input(n) => inputs[n as usize] & value::mask(self.net.inputs[n as usize].width),
                Op::State(n) => self.state[n as usize],
                Op::Read(m, a) => self.memories[m as usize].get(&v[a as usize]).copied().unwrap_or(0),
                Op::One(code, a) => value::work(code, v[a as usize], 0),
                Op::Two(code, a, b) => value::work(code, v[a as usize], v[b as usize]),
                Op::Choose(c, a, b) => v[if v[c as usize] != 0 { a } else { b } as usize],
            };
        }
        for (cells, m) in self.memories.iter_mut().zip(&self.net.memories) {
            if let Some(w) = m.write.filter(|w| v[w.on as usize] != 0) {
                let bits = w.mask.map_or(u64::MAX, |m| value::spread(v[m as usize] as u8));
                let cell = cells.entry(v[w.to as usize]).or_insert(0);
                *cell = *cell & !bits | v[w.value as usize] & bits;
            }
        }
        self.state.iter_mut().zip(&self.net.state).for_each(|(s, r)| *s = v[r.next as usize]);
        self.net.outputs.iter().map(|o| v[o.from as usize]).collect()
    }

    /// What a register holds, by its name.
    pub fn get(&self, name: &str) -> Option<u64> {
        self.net.state.iter().position(|r| r.name == name).map(|i| self.state[i])
    }
}
