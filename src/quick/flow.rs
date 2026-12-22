//! Code that jumps, as WebAssembly, which has only blocks, loops and branches out of them. The method is the one of Norman
//! Ramsey, "Beyond Relooper" (2022): what a block dominates goes inside of it, and a block with several ways to it
//! comes after a WebAssembly block that these ways leave.
//!
//! A way into the middle of a loop has no such form. It becomes one that leaves the code, which goes on in another one then.

use std::collections::HashSet;
use wasm_encoder::{BlockType, Encode, Instruction as I};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Label {
    /// The start of this block again
    Loop(usize),
    /// This block
    Before(usize),
    /// The end of the code, where the state is written that has so many items
    End(usize),
    Other,
}

/// The code of a function, while it is written
#[derive(Default)]
pub struct Code {
    pub bytes: Vec<u8>,
    labels: Vec<Label>,
}

impl Code {
    pub fn add(&mut self, i: I) -> &mut Code {
        i.encode(&mut self.bytes);
        self
    }

    pub fn all(&mut self, all: &[I]) -> &mut Code {
        all.iter().for_each(|i| i.encode(&mut self.bytes));
        self
    }

    /// A step without any numbers in it, by its number
    pub fn plain(&mut self, op: u8) -> &mut Code {
        self.bytes.push(op);
        self
    }

    pub fn open(&mut self, label: Label) {
        self.add(if let Label::Loop(_) = label { I::Loop(BlockType::Empty) } else { I::Block(BlockType::Empty) });
        self.labels.push(label);
    }

    pub fn open_if(&mut self) {
        self.add(I::If(BlockType::Empty));
        self.labels.push(Label::Other);
    }

    pub fn close(&mut self) {
        self.add(I::End);
        self.labels.pop();
    }

    fn depth(&self, label: Label) -> u32 {
        self.labels.iter().rev().position(|l| *l == label).expect("the label is open") as u32
    }

    pub fn go(&mut self, label: Label) {
        let depth = self.depth(label);
        self.add(I::Br(depth));
    }
}

/// What the blocks do. Number 0 is where the code starts.
pub trait Blocks {
    /// Where it can go from a block. The first of two is for a condition that isn't 0.
    fn next(&self, block: usize) -> &[usize];
    /// Whether the number on the stack says which of the next ones it is. The last is for all larger numbers.
    fn is_table(&self, block: usize) -> bool;
    /// What comes at the start of each turn of the loop that starts with a block
    fn turn(&mut self, block: usize, code: &mut Code);
    /// The block itself. If there are several next ones, it leaves the condition or number on the stack. If there are none,
    /// it doesn't get to its end.
    fn block(&mut self, block: usize, code: &mut Code);
    /// Leaves the code, to go on with a block
    fn leave(&mut self, block: usize, code: &mut Code);
}

struct Flow {
    rank: Vec<usize>,
    loops: Vec<bool>,
    /// Whether a block needs a WebAssembly block before it
    joins: Vec<bool>,
    /// The blocks with one that this one dominates directly, the last one first
    inside: Vec<Vec<usize>>,
    leaves: HashSet<(usize, usize)>,
}

fn order(count: usize, next: &dyn Fn(usize) -> Vec<usize>) -> Vec<usize> {
    let (mut seen, mut order) = (vec![false; count], vec![]);
    let mut open = vec![(0, next(0))];
    seen[0] = true;
    while let Some((block, left)) = open.last_mut() {
        match left.pop() {
            Some(n) if !seen[n] => {
                seen[n] = true;
                open.push((n, next(n)));
            }
            Some(_) => {}
            None => {
                order.push(*block);
                open.pop();
            }
        }
    }
    order.reverse();
    order
}

fn flow(blocks: &dyn Blocks, count: usize) -> Flow {
    let mut leaves = HashSet::new();
    loop {
        let next = |b: usize| blocks.next(b).iter().copied().filter(|n| !leaves.contains(&(b, *n))).collect::<Vec<_>>();
        let order = order(count, &next);
        let mut rank = vec![usize::MAX; count];
        order.iter().enumerate().for_each(|(i, b)| rank[*b] = i);
        let mut from = vec![vec![]; count];
        order.iter().for_each(|b| next(*b).iter().for_each(|n| from[*n].push(*b)));
        // The dominator of each, by Cooper, Harvey and Kennedy
        let mut above = vec![usize::MAX; count];
        above[0] = 0;
        let mut changed = true;
        while std::mem::take(&mut changed) {
            for &b in &order[1..] {
                let mut new = usize::MAX;
                for &f in from[b].iter().filter(|f| above[**f] != usize::MAX) {
                    if new == usize::MAX {
                        new = f;
                        continue;
                    }
                    let mut other = f;
                    while new != other {
                        if rank[new] > rank[other] { new = above[new] } else { other = above[other] }
                    }
                }
                changed |= above[b] != new;
                above[b] = new;
            }
        }
        let dominates = |a: usize, mut b: usize| {
            while rank[b] > rank[a] {
                b = above[b];
            }
            a == b
        };
        let (mut loops, mut forward) = (vec![false; count], vec![0; count]);
        let mut bad = vec![];
        for &b in &order {
            for n in next(b) {
                if rank[n] > rank[b] {
                    forward[n] += if blocks.is_table(b) { 2 } else { 1 };
                } else if dominates(n, b) {
                    loops[n] = true;
                } else {
                    bad.push((b, n));
                }
            }
        }
        if !bad.is_empty() {
            leaves.extend(bad);
            continue;
        }
        let joins: Vec<bool> = forward.iter().map(|n| *n > 1).collect();
        let mut inside = vec![vec![]; count];
        order.iter().rev().filter(|b| joins[**b]).for_each(|b| inside[above[*b]].push(*b));
        return Flow { rank, loops, joins, inside, leaves };
    }
}

/// Writes all blocks. Nothing gets to the end of what it writes.
pub fn write(blocks: &mut dyn Blocks, count: usize, code: &mut Code) {
    let flow = flow(blocks, count);
    tree(&flow, blocks, 0, code);
    code.add(I::Unreachable);
}

fn tree(flow: &Flow, blocks: &mut dyn Blocks, block: usize, code: &mut Code) {
    if flow.loops[block] {
        code.open(Label::Loop(block));
        blocks.turn(block, code);
    }
    within(flow, blocks, block, &flow.inside[block], code);
    if flow.loops[block] {
        code.close();
    }
}

fn within(flow: &Flow, blocks: &mut dyn Blocks, block: usize, after: &[usize], code: &mut Code) {
    if let Some((last, others)) = after.split_first() {
        code.open(Label::Before(*last));
        within(flow, blocks, block, others, code);
        code.close();
        return tree(flow, blocks, *last, code);
    }
    let next = blocks.next(block).to_vec();
    if blocks.is_table(block) && next.len() > 1 {
        // A number is there only after the block, so the ways out are opened before it.
        let mut out: Vec<usize> = next.iter().copied().filter(|n| flow.leaves.contains(&(block, *n))).collect();
        out.sort_unstable();
        out.dedup();
        out.iter().for_each(|_| code.open(Label::Other));
        blocks.block(block, code);
        let depth = |n: &usize| match out.iter().rev().position(|o| o == n) {
            Some(i) => i as u32,
            None => code.depth(way(flow, block, *n)),
        };
        let all: Vec<u32> = next.iter().map(depth).collect();
        let (last, all) = all.split_last().expect("there are several");
        code.add(I::BrTable(all.into(), *last));
        for n in out.iter().rev() {
            code.close();
            blocks.leave(*n, code);
        }
        return;
    }
    blocks.block(block, code);
    match next[..] {
        [] => {}
        [n] => go(flow, blocks, block, n, code),
        [yes, no] => {
            code.open_if();
            go(flow, blocks, block, yes, code);
            code.add(I::Else);
            go(flow, blocks, block, no, code);
            code.close();
        }
        _ => unreachable!("only a table has more than two"),
    }
}

fn way(flow: &Flow, from: usize, to: usize) -> Label {
    if flow.rank[to] <= flow.rank[from] { Label::Loop(to) } else { Label::Before(to) }
}

fn go(flow: &Flow, blocks: &mut dyn Blocks, from: usize, to: usize, code: &mut Code) {
    if flow.leaves.contains(&(from, to)) {
        blocks.leave(to, code);
    } else if flow.rank[to] <= flow.rank[from] || flow.joins[to] {
        code.go(way(flow, from, to));
    } else {
        tree(flow, blocks, to, code);
    }
}
