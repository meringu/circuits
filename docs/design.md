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
   become one `if`. "And" and "or" with one bit are choices too if the second part takes many operations. It stops early
   after a tick in which the output `pause` is 1, so that whoever runs it can act as a device.

A memory is a function of the host: `host regs : i32 -> i64 from "memory"` reads in the same tick. An output `regs` with the
fields `on`, `to` and `value` writes at the end of the tick. With a field `mask`, only the bytes change that have a 1 there. A memory has as many words as its addresses have bits for.

A circuit can't divide with `/` or use the floating-point numbers of Murulang. `hardware/graphics/float.muru` does arithmetic
with them on the bits.

`tests/verilog.rs` gives the same random inputs to the simulator and to Icarus Verilog, for every file in `hardware`, and
compares all outputs. `tests/fast.rs` does the same with the WebAssembly, and compares what is stored too.

## The computer

`hardware/computer.muru` has the processor, a graphics processor, a screen, 256 MB of memory from 0x80000000 and a clock with a
timer at 0x02000000. The memory does one request in each tick: the screen goes first, and the two processors take turns if both
want something. A request of the processor for any other address goes out on a bus, and the output `pause` stops the simulation until something answers.
`src/machine.rs` answers for a serial port at 0x10000000, the date at 0x101000, the switch that turns the machine off at
0x100000, and up to 8 virtio devices from 0x10001000 on. The addresses are those of QEMU's `virt` machine, so that the same program runs on both.

`hardware/riscv/core.muru` is the processor: RV64IMAC, in machine mode only, without page tables. It keeps two words of 8
bytes of code and reads the next one while nothing else uses the bus. Most instructions take one tick, a load two,
multiplying three, and dividing up to 66. `fence.i` drops the two words. A load or store at an address that isn't a multiple
of its size is an error.

- `tests/riscv.rs` runs the official tests in `tests/riscv`: 102 of 105 pass, and the file says why the other three are left out.
- `hardware/processor.muru` is the processor without the computer. `tests/verilog.rs` compares it with its Verilog on random
  inputs, which are seldom valid programs. No program has been run on the Verilog yet.
- Without the WebAssembly mode, Yosys and nextpnr needed 10,400 lookup tables for it on an ECP5-85, and estimated 21 MHz. No
  FPGA has been tried. With that mode Yosys counts 82,272 lookup tables and 16,448 small memories, so it no longer fits: the
  cache and the 1024 items of the stack are read in the same tick, which the large memory blocks of an FPGA can't do.
- The simulator does 13 million ticks in a second while the graphics processor has nothing to do (2026-12-22, one core of ub01,
  with other work on the machine).

MuruOS starts on it, from `cargo xtask kernel-riscv64` in its repository. With files in memory only, seconds on 2026-12-22,
at 13 million ticks in a second for the second and third column:

| | with an interpreter in the kernel | the first time | again |
|---|---|---|---|
| to the prompt | 3 | 5.4 | |
| `echo hi` | 0.2 | 0.1 | less than 0.1 |
| `ls /bin` | 1.7 | 0.4 | 0.1 |
| `seq 1 300 \| grep 77` | 2.6 | 0.5 | 0.1 |
| compile and run `hello.muru` | 81 to 84 | 15.5 | 4.5 |

The kernel keeps the prepared code of 4 MB of modules, which is why the second time is faster. In the first compilation,
194 of 219 million ticks went to preparing 627 functions, and 24 million to running them.

The 256 MB answer in the next tick, which no memory of that size does outside of the simulator. `hardware/board.muru` is the
computer for an FPGA.

### The computer for an FPGA

`hardware/board.muru` has the processors, the screen and the clock of `computer.muru`, with another memory: AXI4 buses with 64 bits, as the
memory of an AMD FPGA has them. No FPGA has been tried.

- `hardware/memory/cache.muru` is a cache of 64 KB in front of it, for both processors, with lines of 128 bytes. What is in it takes as many
  ticks as in `computer.muru`. Every write also goes to the memory at once.
- `hardware/memory/stream.muru` reads the lines of the screen from a second bus, and asks for up to 8 bursts of 128 bytes before the first
  one comes.
- `bus` has the requests for devices, such as the serial port. A program outside of the FPGA gives the answer as `device`, at any later time.
  With `door` it reads and writes the memory of the computer through the cache, as a disk or a network card has to. That program isn't
  written yet.
- A reset empties `cache.muru`, but not the code that the processor has prepared for programs. After a reset the FPGA has to be configured
  again.

`tests/board.rs` puts a memory on the buses that answers late and at random, and checks that nothing on a bus changes before it is taken.
It runs 7 of the official tests, reads and writes 40,000 words with `door`, and compares a picture on the screen, with answers up to 64
ticks late.

MuruOS, in million ticks (2026-12-22).:

| | to the prompt | `ls /bin` again |
|---|---|---|
| `computer.muru` | about 100 | |
| `board.muru`, answers after 0 ticks | 113 | 2.0 |
| after 12 to 18 ticks | 124 | 2.2 |
| the same, with a screen | 139 | 7.7 |
| after 40 to 50 ticks, with a screen | 165 | 8.3 |

Yosys counts these for the chip of AMD's KV260 board (`synth_xilinx -family xcup`), which has 117,120 lookup tables. The clock speed isn't
known: that needs AMD's own tools.

| | lookup tables | of these as small memories | multipliers | memory blocks |
|---|---|---|---|---|
| `processor.muru` | 44,633 | 20,560 | 19 | 0 |
| `graphics.muru` | 38,705 | 2,240 | 40 | 0 |
| `board.muru`, all of it | 95,171 | 28,880 | 59 | 16 |

### The fast version

`src/quick` is the computer a second time, in Rust: whole instructions and steps instead of wires. `circuits boot` and
`circuits start` use it. With `--circuit hardware/computer.muru` they simulate the circuit.

- Its registers have the same values after each instruction, except for the time. An instruction takes one step of its clock
  if everything has to happen again in the same way, as in the tests. For `boot` the clock is the real one.
- All of a program's stack is in memory, so `flush` has nothing to do.
- What a program uses, such as its memory and its stack, has to be in the memory of the computer. The circuit could also
  have it in a device.

A place in a program that is reached 500 times becomes WebAssembly for the engine of the host, `src/quick/hot.rs`: all that
can be reached from there without leaving the function. The stack items of the function are locals in it. It is left for
calls of the kernel, errors and interrupts, and then writes the registers and the stack as the processor would have them.
Calls between such functions are calls of the host. When `code` is written or `fence.i` done, each is used again only after
a look whether its prepared code is still the same. With the real clock, four threads compile them while the program goes on.
With the other clock the program waits for them, so that everything happens in the same way again.

This needs the number of results of each function, which `prepare` puts where the processor doesn't look: `8000` and the
number in the unit before the code of a function and in the third of the four units of one that isn't prepared yet, and the
upper 4 bits in the number of a type, where 15 means more than 14.

The kernel gets the same, in `src/quick/kernel.rs`. A part of it has up to 400 instructions that are reached by jumps to a fixed
place, and the registers are locals in it. At a call or a return it looks for a part at the new place in a table, and goes on
there without coming back first. Control registers, devices, the upper half of signed products and
atomic minimum and maximum are left to the interpreter, which does about 200 million instructions in a second.

| seconds, 2026-12-22 | circuit | fast version |
|---|---|---|
| MuruOS to the prompt | 5.5 | 0.2 |
| compile and run `hello.muru` | 15.5 | 0.43 |
| the same again | 4.5 | 0.16 |
| `sort` of 20,000 lines with `circuits start` | 17.0 | 0.11 |

`src/both.rs` runs the circuit and the fast version together, and compares all registers and the stack of the program after every
instruction and every tick of a program. `--compare hardware/computer.muru` does that for any program. MuruOS was compared from
its start over `ls /bin` and `seq 1 300 | grep 77` to `poweroff`: 70 million instructions, 1.4 million steps of
programs and 10 interrupts (2026-12-22). `tests/riscv.rs` and `tests/program.rs` compare the official tests. That compares single
steps. For the WebAssembly made from them, `tests/program.rs` runs the official tests again with all places compiled the first
time, with and without interrupts. For the kernel, `tests/riscv.rs` does the same, and `tests/quick.rs` compares the state after 1500
made-up programs with and without WebAssembly.

### Disk and network

`src/virtio.rs` has a disk, a network card and random numbers, as virtio 1.2 describes them with registers in memory. They are
Rust and not circuits: they do a request between two ticks, and read and write the memory of the computer themselves. They
don't interrupt the processor, because the computer has no interrupt controller. A program looks whether something is done, as
MuruOS does.

- `--disk IMAGE` is a file with the contents of a disk, and is locked while the computer uses it. MuruOS uses a disk only if it
  starts with `MURUOS DISK` and a byte 3, so that it never writes over another one:
  `truncate -s 256M home.img; printf 'MURUOS DISK\x03' | dd of=home.img conv=notrunc`.
- `--network` puts a router at the other end of the cable, `src/network.rs`. It gives the computer the address 10.0.2.15, and
  makes a connection of the simulator's own for each TCP connection and UDP port, so it needs no rights. 10.0.2.2 is the
  computer that runs the simulator, with the ports that are open only to its own programs, and 10.0.2.3 is its DNS server.
  Nobody can connect to the simulated computer. There is no IPv6, and only the router answers `ping`.

`tests/virtio.rs` uses the registers and queues as a program does. With MuruOS, a file of 3 MB came over HTTP and onto the
disk in 7.4 seconds, and `fetch https://example.com` took 3 (2026-12-22).

## WebAssembly as user mode

The kernel is RISC-V, and programs are WebAssembly. The instruction `enter` of the kernel runs steps of a program until the
program needs the kernel, and then gives the cause. `hardware/riscv/program.muru` does the steps, and shares the memory and
the part that multiplies and divides with the rest of the processor. The registers of the kernel stay as they are meanwhile.

### Prepared code

The kernel turns each function into units of 16 bits when it is called for the first time. That is `prepare`, a crate
without `std`, which checks the function with wasmparser. The lower 8 bits of the first unit are the number of the step,
mostly the one that WebAssembly has for it. The upper 8 bits are its number `n`: a local, a constant, or an offset.

| step | units | what it does |
|---|---|---|
| `01` | 3 | the step whose number is `n`, with a number of 32 bits |
| `02` | 4 | a branch that keeps `n` values: the size of the stack without them, and how far in 32 bits |
| `04`, `0d`, `0c` | 2 | a branch if the value is 0, if it isn't, or always. `n` is the size of the stack then, or 255 to leave it. The second unit says how far |
| `05` | 2 | calls the kernel with `n` values: the number of the function |
| `06`, `07` | 1 | copies or fills memory |
| `0e` | 3 | takes one of the branches (`02` or `0f`) that follow. The other units are their number, without the last |
| `0f` | 2 | returns `n` values: where the link is |
| `10` | 4 | calls a function with `n` parameters: where the link goes, and the place of the function in 32 bits |
| `11` | 2 | calls a function of the table: the number of its type |
| `12` | 5 | a call in place of the function that is running: where the link is, where the new one goes, and the place |
| `41`, `42` | 1 | a constant from -128 to 127 |
| `43`, `44` | 3, 5 | a constant of 32 or 64 bits |

`block`, `loop`, `end` and the conversions that keep the bits are no steps. Places in the code are counted in units from its
start, so the code can be anywhere. It starts with four units for each function, which call the kernel until the function is
prepared, and are a branch to it afterwards. A local that is read before it certainly has a value is set to 0 by ordinary
steps at the start of the function.

### The stack

Parameters, other locals, a link and values are items of 8 bytes in one stack. The link is the place to return to and the
caller's first local. The processor holds the last 1024 items, and moves others to memory and back, one at a time, when it
needs room or they are needed. A function can use up to 900.

### Several steps in one tick

The processor sees 5 to 8 units at once. Up to two `local.get` or constants, a step that uses them, and a `local.set` or a
branch after it take one tick together. A load takes one more. A cache holds 16 KB of prepared code.

### Memory

Every load and store adds the start of the program's memory to its address and compares it with the size. That keeps programs
apart without page tables. An address doesn't have to be a multiple of anything.

### What the kernel sees

Bit 23 of `misa` says that the processor has this mode.

`enter rd` is `0000000 00000 00000 000 rd 0001011`. The lower 8 bits of `rd` are the cause: 0 an interrupt, 1 a call of the
kernel, with the number of the function above, and from 2 on errors, for which `prepare::steps::cause` has the names. `flush`,
the same with 001 instead of 000, puts all of the stack into memory. The kernel does that before another program has its turn.

| register | |
|---|---|
| `7c0` | the start of the code. Writing it empties the cache, and so does `fence.i` |
| `7c1`, `7c2` | the start of the memory, and its size in bytes |
| `7c3`, `7c4` | the start of the stack, and how many items it can have, with room for 1024 more |
| `7c5` | the start of the globals, with 8 bytes for each |
| `7c6`, `7c7` | the start of the table, and its size. Each item has the place of the function, its type from bit 32, and where its link goes from bit 48 |
| `7c8`, `7c9`, `7ca` | the place in the code, the first local, and the size of the stack |
| `7cb` | writing it puts a value on the stack, such as the result of a call |
| `7d0` to `7df` | the values of a call of the kernel |

An interrupt that is enabled in `mie` ends `enter`, or is an ordinary trap if `mstatus` allows those. It waits for the end of
a step, which for a large copy can be long.

The kernel does the steps with floating-point numbers, `memory.grow`, `memory.init` and `data.drop`. `prepare` has the
arithmetic for it. A module can have one table and one memory, and can only import functions. Steps that change the table
aren't supported. `return_call_indirect` is a call and a return, so it uses the stack.

### Tests and measurements

- `tests/program.rs` runs 57 files of the official tests of WebAssembly: 19,968 checks pass. It prints what it leaves out, and
  runs some of them again with an interrupt every 60 ticks.
- `circuits start` runs a program without an operating system. The `sort` of MuruOS needs 86 million ticks for 20,000 lines,
  and `wc` 3.6 million.
- In `sort`, a step takes 1.2 ticks, counting steps that are done together as one. Half of the ticks go to groups that start
  with `local.get`, and most of those only copy a local for a call.
- The simulator does about 8 million ticks in a second in this mode, and 20 million in the kernel (2026-12-22, with other work
  on the machine).

## The graphics processor

`hardware/graphics/core.muru` does one list of operations for 8 pixels next to each other at the same time, then for the next 8,
until a rectangle is done. Each of the 8 lanes has 64 registers of 32 bits, for whole numbers or floating-point numbers. A list has
no branches: an operation chooses between two values, and another writes to memory only if a value isn't 0.

### Pictures in Murulang

`pictures` has some. A picture exports `pixel`, which gets x and y and gives the colour, as `0xRRGGBB`:

```muru
host value : i32 -> f32 from "job"

export pixel : (i32, i32) -> i32
pixel(x, y) = (i32(value(2) * 25) << 16) | ((x & 255) << 8) | (y & 255)
```

`src/graphics/compile.rs` makes the list. What is the same for all pixels goes into a first part, which runs once.

- The host `job` gives the values of the job, by their number. The first is the address of the picture and the second the size of a
  line in bytes. Colours are written there, 4 bytes for each pixel.
- The host `memory` reads 4 bytes at an address.
- `pixel` can give a record with `on` and `colour` instead, where `on` says whether the pixel is drawn. A record with `to` and
  `value`, and `on` if needed, writes to another address. A tuple of these does several, as in `pictures/triangle.muru`, which
  also writes the depth.
- A picture can use `i32`, `f32` and `bool`, but not divide an `i32`. How often a function calls itself can't depend on the pixel
  or the values of the job.

`circuits draw pictures/plasma.muru --screen 8000` shows one, `--picture FILE.png` writes it to a file, and `circuits list` prints
the operations.

### Jobs and lists

A job has words of 32 bits: the next job or 0, the list, x, y, the width, the height, and then the values. A list has two words, how
many units the first part has and how many there are, and then up to 1024 units of 32 bits. Both start at a multiple of 8 bytes.

A unit has the operation in the lower 8 bits, then 6 bits each for the register of the result and for `a`, `b` and `c`.
`src/graphics/list.rs` has the operations and what each gives. At the start of the first part, register 2 has the address of the values.
At the start of the second, the registers 0 and 1 have x and y.

Most operations take one tick. Dividing takes 28 and a square root 27. Reading or writing takes at least one request for each 8 bytes
that the lanes need, and lanes that need the same 8 bytes share one.

Floating-point numbers follow IEEE 754 with 32 bits, rounded to the nearest, with the very small ones too. A result that isn't a
number always has the bits 0x7fc00000.

### Registers

| address | |
|---|---|
| 0x11001000 | the start of the memory that jobs can use |
| 0x11001008 | its size in bytes |
| 0x11001010 | writing the address of a job starts it, and ends the one before. 0 only ends it. Reads as 1 while it draws |
| 0x11001018 | why it stopped: 0 at the end, 1 because a job or a list isn't in its memory, 2 because of the size of a list |

All addresses in a job and in a list count from that start. An operation that reads outside gets 0, and one that writes there does
nothing. A kernel can therefore run a list of a program with the memory of that program, without looking at the list.

## The screen

`hardware/graphics/screen.muru` sends 640 by 480 pixels, with the signals and pauses of VGA: 800 × 525 ticks for each picture, which is
60 in a second at 25.2 MHz. It reads each line from memory while the one before goes out.

| address | |
|---|---|
| 0x11000000 | the width, and the height from bit 32. 0 if no screen is connected |
| 0x11000008 | the address of the picture, or 0 for none. It is used from the next picture on |
| 0x11000010 | how many pictures there were |

A pixel has 4 bytes: blue, green, red, and one that isn't used. Lines follow each other without a gap.

`circuits boot PROGRAM --screen 8000` shows it at http://localhost:8000, and sends what is typed there to the serial port. Only
the computer that runs the simulator can open that page. `--picture FILE.png` writes what the screen shows at the end to a file.
With `--circuit`, the simulator collects the pixels that the circuit sends. MuruOS shows its console on the screen.

### The fast versions

`src/graphics/fast.rs` turns a list into WebAssembly with instructions for 4 pixels at a time. `src/quick/graphics.rs` has
the registers. It draws some lines when a job is started, and more between the steps of the processor. What a group of 8 pixels
leaves in the registers for the next group isn't the same as in the circuit, so a list must not use it.

- `tests/lane.rs` compares the arithmetic of the circuit with Rust's, over about 4 million cases.
- `tests/graphics.rs` runs 1500 made-up lists and some of the pictures on the circuit and the fast version, and compares the memory.
- `tests/screen.rs` checks the signals, and that the computer shows the same picture as a circuit and as the fast version.
- `tests/verilog.rs` draws two triangles with the Verilog.
- With `--compare`, a job that the circuit draws is copied to the fast version. MuruOS with a screen was compared from its start over
  `seq 1 40`: 82 million instructions (2026-12-22).

| 2026-12-22 | operations in the list | fast version, 640 × 480 pixels |
|---|---|---|
| `pictures/plasma.muru` | 174 | 8.8 ms |
| `pictures/spheres.muru` | 442 | 16.7 ms |

The circuit needs 58,497 ticks for 50 × 40 pixels of the first, so a full picture takes about 9 million.

On an ECP5, Yosys counts 64,513 lookup tables, 32 multipliers and 1,792 small memories for the graphics processor, and 1,934
lookup tables and 480 small memories for the screen. An ECP5-85 has 84,000 lookup tables, so the graphics processor doesn't fit
next to the processor. No FPGA has been tried.

## Next

1. **How programs reach the graphics processor.** The kernel of MuruOS uses the screen only for its console, and has no call that
   starts a job or shows a picture of a program.

Each module can have a second version that is only fast, as the computer has: graphics given to the graphics card, for example.
Tests compare it with the circuit. In a browser, the modules of the fast version could go to the browser's own engine.
