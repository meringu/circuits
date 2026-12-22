# Design

## From Murulang to hardware

1. The Murulang compiler gives the optimised functions of the program (`murulang::parts`).
2. `unroll` copies every call into `step` and works out loops and lists. What ends a loop can't depend on the state or the
   inputs. An `if` that does depend on them becomes both sides and a choice. The result is a `Net`: one list of operations,
   each of which uses only earlier ones.
3. `widths` finds how many wires each value needs, from the bits that are always 0 and those that nothing looks at.
4. `verilog` writes it for other tools.
5. `run` simulates it one operation at a time, and `wasm` turns it into a WebAssembly module, which `fast` runs with
   Wasmtime. The module works out one side of a choice only when that side is chosen, and choices with the same condition
   become one `if`. It stops early after a tick in which
   the output `pause` is 1, so that whoever runs it can act as a device.

A memory is a function of the host: `host regs : i32 -> i64 from "memory"` reads in the same tick. An output `regs` with the
fields `on`, `to` and `value` writes at the end of the tick. A memory has as many words as its addresses have bits for.

A circuit can't divide with `/` or use floating-point numbers. Both need a circuit that takes several ticks.

`tests/verilog.rs` gives the same random inputs to the simulator and to Icarus Verilog, for every file in `hardware`, and
compares all outputs. `tests/fast.rs` does the same with the WebAssembly, and compares what is stored too.

## The computer

`hardware/computer.muru` has the processor, 256 MB of memory from 0x80000000 and a clock with a timer at 0x02000000. A request
for any other address goes out on a bus, and the output `pause` stops the simulation until something answers.
`src/machine.rs` answers for a serial port at 0x10000000, the date at 0x101000 and the switch that turns the machine off at
0x100000. The addresses are those of QEMU's `virt` machine, so that the same program runs on both.

`hardware/riscv/core.muru` is the processor: RV64IMAC, in machine mode only, without page tables. It keeps two words of 8
bytes of code and reads the next one while nothing else uses the bus. Most instructions take one tick, a load two,
multiplying three, and dividing up to 66. `fence.i` drops the two words. A load or store at an address that isn't a multiple
of its size is an error.

- `tests/riscv.rs` runs the official tests in `tests/riscv`: 102 of 105 pass, and the file says why the other three are left out.
- `hardware/processor.muru` is the processor without the computer. `tests/verilog.rs` compares it with its Verilog on random
  inputs, which are seldom valid programs. No program has been run on the Verilog yet.
- On an ECP5-85, Yosys and nextpnr need 10,400 lookup tables for it, and estimate 21 MHz. No FPGA has been tried.
- The simulator does about 28 million ticks in a second (2026-12-22, one core of ub01).

MuruOS starts on it, from `cargo xtask kernel-riscv64` in its repository, with files in memory only. Measured on 2026-12-22,
when MuruOS interprets its programs: 3 seconds to the prompt, 0.2 for `echo hi`, 1.7 for `ls /bin`, 2.6 for
`seq 1 300 | grep 77` (5 in one of two runs), and 81 to 84 to compile and run `hello.muru`.

The memory writes 8 bytes at once, after putting the new bytes among the old ones in the same tick. The memory blocks of
an FPGA can't read and write like that, so the computer needs another memory there.

## Next

1. **A disk and a network card**, each a module on the bus.
2. **WebAssembly as user mode.** The processor has a second decoder. An instruction of the kernel starts or continues a
   program. A call of an imported function, an error such as a division by zero, and the clock's interrupt go back to the
   kernel. Each load and store adds the start of the program's memory and compares with its end, so programs are kept
   apart without page tables. When the kernel loads a program, it writes the numbers in the code with a fixed length and
   puts the target into each branch. The steps `local.get`, `local.get`, `i32.add`, `local.set` are done as one.
3. **A graphics processor** that runs one list of operations for many pixels at the same time, and a screen.

Simulating each wire is slow. So each module can have a second version that is only fast: the processor turned into
WebAssembly while it runs, user programs given to the browser's own WebAssembly engine, graphics given to the graphics card.
Tests compare it with the circuit, step by step.
