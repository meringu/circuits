# Design

## From Murulang to hardware

1. The Murulang compiler gives the optimised functions of the program (`murulang::parts`).
2. `unroll` copies every call into `step` and works out loops and lists. What ends a loop can't depend on the state or the
   inputs. An `if` that does depend on them becomes both sides and a choice. The result is a `Net`: one list of operations,
   each of which uses only earlier ones.
3. `widths` finds how many wires each value needs, from the bits that are always 0 and those that nothing looks at.
4. `verilog` writes it for other tools.
5. `run` simulates it one operation at a time, and `wasm` turns it into a WebAssembly module, which `fast` runs with
   Wasmtime. The module works out one side of a choice only when that side is chosen. It stops early after a tick in which
   the output `pause` is 1, so that whoever runs it can act as a device.

A memory is a function of the host: `host regs : i32 -> i64 from "memory"` reads in the same tick. An output `regs` with the
fields `on`, `to` and `value` writes at the end of the tick. A memory has as many words as its addresses have bits for.

A circuit can't divide with `/` or use floating-point numbers. Both need a circuit that takes several ticks.

`tests/verilog.rs` gives the same random inputs to the simulator and to Icarus Verilog, for every file in `hardware`, and
compares all outputs. `tests/fast.rs` does the same with the WebAssembly, and compares what is stored too.

## The computer

Not built yet, in the order planned:

1. **A RISC-V processor**, RV64IMAC, for the kernel. It has the memory map of QEMU's `virt` machine, so that the same kernel
   runs in QEMU, and the two can be compared.
2. **MuruOS on it**, with a serial port, a clock, a disk and a network card. Each is a module of its own.
3. **WebAssembly as user mode.** The processor has a second decoder. An instruction of the kernel starts or continues a
   program. A call of an imported function, an error such as a division by zero, and the clock's interrupt go back to the
   kernel. Each load and store adds the start of the program's memory and compares with its end, so programs are kept
   apart without page tables. When the kernel loads a program, it writes the numbers in the code with a fixed length and
   puts the target into each branch. The steps `local.get`, `local.get`, `i32.add`, `local.set` are done as one.
4. **A graphics processor** that runs one list of operations for many pixels at the same time, and a screen.

Simulating each wire is slow. So each module can have a second version that is only fast: the processor turned into
WebAssembly while it runs, user programs given to the browser's own WebAssembly engine, graphics given to the graphics card.
Tests compare it with the circuit, step by step.
