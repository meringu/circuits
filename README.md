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
cargo run --release -- boot program.elf   # start a RISC-V program, such as MuruOS; ctrl-] ends it
cargo run --release -- boot program.elf --disk home.img --network   # the same with a disk and the network
cargo run --release -- boot program.elf --screen 8000   # the same with a screen, at http://localhost:8000
cargo run --release -- draw pictures/plasma.muru --screen 8000   # draw with the graphics processor
cargo run --release -- start program.wasm   # run a WebAssembly program without an operating system
cargo run -- size hardware/counter.muru      # operations, wires, bits of state
cargo test                                   # needs Icarus Verilog (iverilog)
```

`hardware/computer.muru` is a computer with a 64-bit RISC-V processor. It passes 102 of the 105 official tests in `tests/riscv`.
The kernel of an operating system runs on that, and enters WebAssembly programs with one instruction: the processor runs their
steps itself. 19,968 checks of the official WebAssembly tests in `tests/wasm` pass. [MuruOS](https://muruos.henare.dev) starts
on it, and its shell and compiler work, with files on a disk and connections to the internet.

The computer has a screen of 640 by 480 pixels, on which MuruOS shows its console, and a graphics processor that does the same
operations for 8 pixels at a time. What it draws is written in Murulang too: `pictures` has a triangle, waves and spheres.

`boot` and `start` don't simulate that circuit, but use a second version of it in Rust that does whole instructions. MuruOS is
at its prompt in 0.2 seconds with it, and in about 5 with `--circuit hardware/computer.muru`. `--compare` runs both, and stops
if a register differs after an instruction. [docs/design.md](docs/design.md) says how, and what isn't there.

`hardware/board.muru` is the same computer for an FPGA, with a cache and AXI buses to its memory. By the count of Yosys it takes 95,171 of
the 117,120 lookup tables of AMD's KV260 board. It runs MuruOS in the simulator, and hasn't been tried on an FPGA.

The first version, from 2015, was a Ruby gem. It is in the history up to `d458865`.
