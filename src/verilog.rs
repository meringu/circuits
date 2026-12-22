//! A circuit as Verilog, which Yosys, Verilator and the tools of FPGA makers read.

use crate::net::{Id, Net, Op};
use crate::value::{self, bits};
use crate::widths::{Widths, widths};
use murulang::wasm::op;
use std::collections::HashSet;
use std::fmt::Write;

const WORDS: &[&str] = &[
    "always",
    "and",
    "assign",
    "begin",
    "buf",
    "case",
    "clk",
    "default",
    "edge",
    "else",
    "end",
    "event",
    "for",
    "force",
    "function",
    "if",
    "initial",
    "inout",
    "input",
    "integer",
    "module",
    "nand",
    "negedge",
    "nor",
    "not",
    "or",
    "output",
    "parameter",
    "posedge",
    "real",
    "reg",
    "release",
    "repeat",
    "reset",
    "signed",
    "table",
    "task",
    "time",
    "tri",
    "unsigned",
    "wait",
    "while",
    "wire",
    "xnor",
    "xor",
    "bit",
    "byte",
    "do",
    "int",
    "logic",
    "new",
    "return",
];

struct Names(HashSet<String>);

impl Names {
    fn pick(&mut self, name: &str) -> String {
        let mut name = name.replace('.', "_");
        // `n5` is an operation.
        let digits = name.strip_prefix('n').is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()));
        if digits || WORDS.contains(&name.as_str()) || !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        {
            name.insert(0, '_');
        }
        while !self.0.insert(name.clone()) {
            name.push('_');
        }
        name
    }
}

fn range(width: u32) -> String {
    if width <= 1 { String::new() } else { format!("[{}:0] ", width - 1) }
}

struct Writer<'a> {
    net: &'a Net,
    w: Widths,
    inputs: Vec<String>,
    state: Vec<String>,
}

impl Writer<'_> {
    /// Values without any wires are 0.
    fn wires(&self, id: Id) -> u32 {
        self.w.ops[id as usize].max(1)
    }

    fn name(&self, id: Id) -> String {
        let cut = |name: &str, all: u32| {
            let w = self.wires(id);
            if w < all { format!("{name}[{}:0]", w - 1) } else { name.to_string() }
        };
        match self.net.ops[id as usize] {
            Op::Const(v) => format!("{}'h{:x}", self.wires(id), v & value::mask(self.wires(id))),
            Op::Input(i) => cut(&self.inputs[i as usize], self.net.inputs[i as usize].width),
            Op::State(i) => cut(&self.state[i as usize], self.w.state[i as usize].max(1)),
            _ => format!("n{id}"),
        }
    }

    /// The value with zeros in front, `all` bits long.
    fn padded(&self, id: Id, all: u32) -> String {
        let w = self.wires(id);
        if w >= all { self.name(id) } else { format!("{{{}'d0, {}}}", all - w, self.name(id)) }
    }

    fn expr(&self, id: Id) -> String {
        match self.net.ops[id as usize] {
            Op::Const(_) | Op::Input(_) | Op::State(_) => self.name(id),
            Op::Read(m, a) => format!("{}[{}]", self.net.memories[m as usize].name, self.name(a)),
            Op::Choose(c, a, b) => format!("{} ? {} : {}", self.test(c), self.name(a), self.name(b)),
            Op::One(code, a) => {
                let all = bits(op::info(code).operand);
                match value::name(code) {
                    "eqz" => format!("{} == 0", self.name(a)),
                    "extend_i32_s" if self.w.full[a as usize] == 32 => {
                        let a = self.padded(a, 32);
                        format!("{{{{32{{{a}[31]}}}}, {a}}}")
                    }
                    name @ ("clz" | "ctz" | "popcnt") => format!("{name}{all}({})", self.padded(a, all)),
                    _ => self.name(a),
                }
            }
            Op::Two(code, a, b) => {
                let all = bits(op::info(code).operand);
                let (x, y) = (self.name(a), self.name(b));
                let sign = |v: Id| self.w.full[v as usize] == all;
                let by = || match self.net.constant(b) {
                    Some(v) => (v % all as u64).to_string(),
                    None if self.wires(b) > all.ilog2() => format!("{y}[{}:0]", all.ilog2() - 1),
                    None => y.clone(),
                };
                let compare = |sym: &str| {
                    if sign(a) || sign(b) {
                        format!("$signed({}) {sym} $signed({})", self.padded(a, all), self.padded(b, all))
                    } else {
                        format!("{x} {sym} {y}")
                    }
                };
                let turn = |one: &str, other: &str| {
                    let (v, n) = (self.padded(a, all), by());
                    format!("({v} {one} {n}) | ({v} {other} ({}'d{all} - {n}))", all.ilog2() + 1)
                };
                match value::name(code) {
                    "eq" => format!("{x} == {y}"),
                    "ne" => format!("{x} != {y}"),
                    "lt_s" => compare("<"),
                    "gt_s" => compare(">"),
                    "le_s" => compare("<="),
                    "ge_s" => compare(">="),
                    "lt_u" => format!("{x} < {y}"),
                    "gt_u" => format!("{x} > {y}"),
                    "le_u" => format!("{x} <= {y}"),
                    "ge_u" => format!("{x} >= {y}"),
                    "add" => format!("{x} + {y}"),
                    "sub" => format!("{x} - {y}"),
                    "mul" => format!("{x} * {y}"),
                    "and" => format!("{x} & {y}"),
                    "or" => format!("{x} | {y}"),
                    "xor" => format!("{x} ^ {y}"),
                    "shl" => format!("{x} << {}", by()),
                    "shr_u" => format!("{x} >> {}", by()),
                    "shr_s" if sign(a) => {
                        // Without the highest bit nothing can look at copies of it.
                        if self.wires(a) < all {
                            format!("{x} >> {}", by())
                        } else {
                            format!("$signed({x}) >>> {}", by())
                        }
                    }
                    "shr_s" => format!("{x} >> {}", by()),
                    "rotl" => turn("<<", ">>"),
                    "rotr" => turn(">>", "<<"),
                    other => unreachable!("{other} isn't for circuits"),
                }
            }
        }
    }

    fn test(&self, id: Id) -> String {
        if self.wires(id) == 1 { self.name(id) } else { format!("({} != 0)", self.name(id)) }
    }
}

const COUNTS: [(&str, &str); 3] = [
    ("clz", "for (i = 0; i < SIZE; i = i + 1) if (x[i]) r = SIZE - 1 - i;"),
    ("ctz", "for (i = SIZE - 1; i >= 0; i = i - 1) if (x[i]) r = i;"),
    ("popcnt", "for (i = 0; i < SIZE; i = i + 1) r = r + {31'd0, x[i]};"),
];

/// A module with the inputs and outputs of `step`, a clock and a reset. Memories start with zeros.
pub fn verilog(net: &Net) -> String {
    let mut names = Names(HashSet::new());
    let mut named = net.clone();
    named.name = names.pick(&net.name.replace(|c: char| !c.is_ascii_alphanumeric(), "_"));
    let inputs: Vec<_> = net.inputs.iter().map(|i| names.pick(&i.name)).collect();
    let outputs: Vec<_> = net.outputs.iter().map(|o| names.pick(&o.name)).collect();
    let state = net.state.iter().map(|r| names.pick(&r.name)).collect();
    named.memories.iter_mut().for_each(|m| m.name = names.pick(&m.name));
    let net = &named;
    let w = Writer { net, w: widths(net), inputs, state };

    let mut out =
        format!("// Made by circuits from {}\nmodule {} (\n  input wire clk,\n  input wire reset", net.name, net.name);
    for (i, name) in net.inputs.iter().zip(&w.inputs) {
        write!(out, ",\n  input wire {}{name}", range(i.width)).unwrap();
    }
    for (o, name) in net.outputs.iter().zip(&outputs) {
        write!(out, ",\n  output wire {}{name}", range(o.width)).unwrap();
    }
    out.push_str("\n);\n");
    for (r, (name, width)) in net.state.iter().zip(w.state.iter().zip(&w.w.state)) {
        writeln!(out, "  reg {}{name} = {}'h{:x};", range(*width), (*width).max(1), r.start & value::mask(*width))
            .unwrap();
    }
    for (m, memory) in net.memories.iter().enumerate() {
        let (name, words) = (&memory.name, 1u128 << w.w.address[m]);
        writeln!(out, "  reg {}{name} [0:{}];", range(bits(memory.item)), words - 1).unwrap();
        // Yosys doesn't let the variable of a loop get to 4000. It can't have the largest memories anyway.
        let rows = if words <= 1 << 16 { words.min(1024) } else { words };
        writeln!(out, "  integer {name}_i;").unwrap();
        for from in (0..words).step_by(rows as usize) {
            writeln!(
                out,
                "  initial for ({name}_i = 0; {name}_i < {rows}; {name}_i = {name}_i + 1) {name}[{from} + {name}_i] = 0;"
            )
            .unwrap();
        }
    }
    for (name, code) in COUNTS {
        for size in [32, 64] {
            let used =
                |o: &Op| matches!(o, Op::One(c, _) if value::name(*c) == name && bits(op::info(*c).operand) == size);
            if net.ops.iter().any(used) {
                let first = if name == "popcnt" { 0 } else { size };
                writeln!(out, "  function [31:0] {name}{size}(input [{}:0] x);", size - 1).unwrap();
                writeln!(out, "    integer i;\n    reg [31:0] r;\n    begin\n      r = {first};").unwrap();
                writeln!(
                    out,
                    "      {}\n      {name}{size} = r;\n    end\n  endfunction",
                    code.replace("SIZE", &size.to_string())
                )
                .unwrap();
            }
        }
    }
    for (id, op) in net.ops.iter().enumerate() {
        if !matches!(op, Op::Const(_) | Op::Input(_) | Op::State(_)) {
            let id = id as Id;
            writeln!(out, "  wire {}n{id} = {};", range(w.wires(id)), w.expr(id)).unwrap();
        }
    }
    for (o, name) in net.outputs.iter().zip(&outputs) {
        writeln!(out, "  assign {name} = {};", w.name(o.from)).unwrap();
    }
    if !net.state.is_empty() {
        out.push_str("  always @(posedge clk)\n    if (reset) begin\n");
        for (r, (name, width)) in net.state.iter().zip(w.state.iter().zip(&w.w.state)) {
            writeln!(out, "      {name} <= {}'h{:x};", (*width).max(1), r.start & value::mask(*width)).unwrap();
        }
        out.push_str("    end else begin\n");
        for (r, name) in net.state.iter().zip(&w.state) {
            writeln!(out, "      {name} <= {};", w.name(r.next)).unwrap();
        }
        out.push_str("    end\n");
    }
    for m in &net.memories {
        if let Some(t) = m.write {
            let on = w.test(t.on);
            if let Some(mask) = t.mask {
                let (value, mask) = (w.padded(t.value, 64), w.padded(mask, 8));
                writeln!(out, "  wire [63:0] {}_value = {value};\n  wire [7:0] {0}_mask = {mask};", m.name).unwrap();
                writeln!(out, "  always @(posedge clk) if (!reset && {on}) begin").unwrap();
                for n in 0..8 {
                    let part = format!("[{}:{}]", n * 8 + 7, n * 8);
                    writeln!(out, "    if ({}_mask[{n}]) {0}[{}]{part} <= {0}_value{part};", m.name, w.name(t.to))
                        .unwrap();
                }
                out.push_str("  end\n");
                continue;
            }
            writeln!(
                out,
                "  always @(posedge clk) if (!reset && {on}) {}[{}] <= {};",
                m.name,
                w.name(t.to),
                w.name(t.value)
            )
            .unwrap();
        }
    }
    out.push_str("endmodule\n");
    out
}
