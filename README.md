# Circuits

Hardware written in [Murulang](https://murulang.henare.dev). The same source runs in a simulator and becomes Verilog, which
the tools for FPGAs and chips read.

```muru
type State = State(count : i32)
type In = In(on : bool)
type Out = Out(last : bool)

export start : State
start = State(0)

export step : (State, In) -> (State, Out)
step(s, in) = (State(if in.on then next(s.count) else s.count), Out(s.count == 9))

next(9) = 0
next(n) = (n + 1) & 15
```

`start` is what the circuit stores at the beginning. `step` is one tick of the clock: from what is stored and the inputs, it
gives what to store next and the outputs. No line says how many wires a number needs. This counter gets 4, because its
`& 15` leaves only 4 bits that can be other than 0.

```sh
cargo run -- run hardware/counter.muru       # simulate it
cargo run -- verilog hardware/counter.muru   # write it as Verilog
cargo run --release -- speed hardware/counter.muru   # how many ticks it does in a second
cargo run -- size hardware/counter.muru      # operations, wires, bits of state
cargo test                                   # needs Icarus Verilog (iverilog)
```

The goal is a computer that starts [MuruOS](https://muruos.henare.dev), with a processor that runs WebAssembly programs
without an interpreter. [docs/design.md](docs/design.md) says how, and which parts exist.

The first version, from 2015, was a Ruby gem. It is in the history up to `d458865`.
