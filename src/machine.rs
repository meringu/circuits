//! What is around `hardware/computer.muru`, or the faster version of it: a program in its memory, and devices on its bus, at the addresses of QEMU's
//! `virt` machine.

use crate::both::Both;
use crate::fast::Fast;
use crate::net::Net;
use crate::quick::graphics::{GRAPHICS, HEIGHT, SCREEN, WIDTH};
use crate::quick::{Clock, HOT, Quick, Stop};
use crate::virtio::{self, Device};
use std::collections::VecDeque;
use std::ops::Range;

pub const RAM: u64 = 0x8000_0000;
pub const RAM_SIZE: u64 = 256 << 20;

/// Where the virtio devices are, one after another. A program looks for 8.
const VIRTIO: u64 = 0x1000_1000;
const PLACES: usize = 8;

/// Where the addresses of the graphics processor and the screen end
pub const GRAPHICS_END: u64 = GRAPHICS + 0x1000;

/// What the processor wants from a device. `mask` has a bit for each byte of the 8 from `address & !7` on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Request {
    pub write: bool,
    pub address: u64,
    pub data: u64,
    pub mask: u8,
}

/// The computer as a circuit
pub struct Circuit {
    fast: Fast,
    ram: usize,
    registers: Vec<String>,
    memories: Vec<String>,
    outputs: Vec<String>,
    /// The places of the inputs and outputs that are used here
    ready: usize,
    answer: usize,
    pause: usize,
    asleep: usize,
    bus: [usize; 4],
    /// Whether there is a screen, if this computer can have one
    plugged: Option<usize>,
}

impl Circuit {
    pub fn new(net: &Net) -> Result<Circuit, String> {
        let input =
            |n: &str| net.inputs.iter().position(|i| i.name == n).ok_or(format!("this computer has no input `{n}`"));
        let output =
            |n: &str| net.outputs.iter().position(|o| o.name == n).ok_or(format!("this computer has no output `{n}`"));
        let fast = Fast::new(net)?;
        let ram = net.memories.iter().position(|m| m.name == "ram").ok_or("this computer has no memory `ram`")?;
        Ok(Circuit {
            ram: fast.places.memories[ram].0,
            fast,
            registers: net.state.iter().map(|r| r.name.clone()).collect(),
            memories: net.memories.iter().map(|m| m.name.clone()).collect(),
            outputs: net.outputs.iter().map(|o| o.name.clone()).collect(),
            ready: input("device.ready")?,
            answer: input("device.data")?,
            pause: output("pause")?,
            asleep: output("asleep")?,
            plugged: input("plugged").ok(),
            bus: [output("bus.write")?, output("bus.address")?, output("bus.data")?, output("bus.mask")?],
        })
    }

    pub fn ram(&mut self) -> &mut [u8] {
        let from = self.ram;
        &mut self.fast.bytes()[from..from + RAM_SIZE as usize]
    }

    /// Where a register of the circuit is, by its name
    pub fn register(&self, name: &str) -> Option<usize> {
        self.registers.iter().position(|r| r == name).map(|i| self.fast.places.state + i * 8)
    }

    /// The place of an output, by its name
    pub fn place(&self, name: &str) -> Option<usize> {
        self.outputs.iter().position(|o| o == name)
    }

    /// Where the first item of a memory is
    pub fn memory(&self, name: &str) -> Option<usize> {
        self.memories.iter().position(|m| m == name).map(|i| self.fast.places.memories[i].0)
    }

    pub fn get(&mut self, at: usize) -> u64 {
        self.fast.get(at)
    }

    /// What the circuit wants from a device after a tick
    pub fn request(&mut self) -> Option<Request> {
        if self.fast.output(self.pause) & 1 == 0 {
            return None;
        }
        let [write, address, data, mask] = self.bus.map(|o| self.fast.output(o));
        Some(Request { write: write & 1 != 0, address, data, mask: mask as u8 })
    }

    /// What an output was in the last tick, or 0 if this computer doesn't have it
    pub fn output(&mut self, place: Option<usize>) -> u64 {
        place.map_or(0, |o| self.fast.output(o))
    }

    /// Whether the processor waited for an interrupt in the last tick
    pub fn asleep(&mut self) -> bool {
        self.fast.output(self.asleep) & 1 != 0
    }

    /// Does up to so many ticks, and stops early if it wants something from a device. Gives how many it did.
    pub fn run(&mut self, ticks: u64) -> u64 {
        self.fast.run(ticks)
    }

    /// Does the tick in which the device answers.
    pub fn answer(&mut self, value: u64) {
        self.fast.input(self.ready, 1);
        self.fast.input(self.answer, value);
        self.fast.run(1);
        self.fast.input(self.ready, 0);
    }
}

/// What does the instructions: the circuit, or the same written to be fast
enum Processor {
    Circuit(Box<Circuit>),
    Quick(Box<Quick>),
    Both(Box<Both>),
}

fn ram(processor: &mut Processor) -> &mut [u8] {
    match processor {
        Processor::Circuit(c) => c.ram(),
        Processor::Quick(q) => q.ram(),
        Processor::Both(b) => b.part(0..RAM_SIZE as usize),
    }
}

pub struct Machine {
    processor: Processor,
    pub ticks: u64,
    /// What the serial port has sent
    pub sent: Vec<u8>,
    /// What it will receive
    pub keys: VecDeque<u8>,
    /// The program has turned the machine off, with this status.
    pub off: Option<u32>,
    asleep: bool,
    devices: Vec<Device>,
}

impl Machine {
    /// Simulates the circuit.
    pub fn new(net: &Net) -> Result<Machine, String> {
        Ok(Machine::with(Processor::Circuit(Box::new(Circuit::new(net)?))))
    }

    /// Does the same as the circuit, but faster.
    pub fn quick(clock: Clock) -> Machine {
        Machine::with(Processor::Quick(Box::new(Quick::new(clock, HOT))))
    }

    /// The same, but everything that a program does gets code of its own the first time, to test that.
    pub fn eager() -> Machine {
        Machine::with(Processor::Quick(Box::new(Quick::new(Clock::Instructions, 1))))
    }

    /// Simulates the circuit, and compares the other with it after every instruction.
    pub fn both(net: &Net) -> Result<Machine, String> {
        Ok(Machine::with(Processor::Both(Box::new(Both::new(Circuit::new(net)?)?))))
    }

    /// How many instructions, steps of programs and interrupts were compared
    pub fn compared(&self) -> Option<[u64; 3]> {
        match &self.processor {
            Processor::Both(b) => Some(b.counts),
            _ => None,
        }
    }

    fn with(processor: Processor) -> Machine {
        let (sent, keys, devices) = (vec![], VecDeque::new(), vec![]);
        Machine { processor, ticks: 0, sent, keys, off: None, asleep: false, devices }
    }

    pub fn ram(&mut self) -> &mut [u8] {
        ram(&mut self.processor)
    }

    /// A part of the memory. That is the same as `ram`, but takes less time if two processors are compared.
    pub fn part(&mut self, part: Range<usize>) -> &mut [u8] {
        match &mut self.processor {
            Processor::Both(b) => b.part(part),
            p => &mut ram(p)[part],
        }
    }

    /// The memory, only to read
    pub fn look(&mut self) -> &[u8] {
        match &mut self.processor {
            Processor::Both(b) => b.circuit.ram(),
            p => ram(p),
        }
    }

    /// Puts a virtio device in the next free place.
    pub fn plug(&mut self, device: Device) -> Result<(), String> {
        if self.devices.len() == PLACES {
            return Err(format!("this computer has room for {PLACES} devices"));
        }
        self.devices.push(device);
        Ok(())
    }

    /// Connects a screen. A program can see whether there is one.
    pub fn plug_screen(&mut self) -> Result<(), String> {
        let circuit = match &mut self.processor {
            Processor::Quick(q) => {
                q.screen.plugged = true;
                return Ok(());
            }
            Processor::Circuit(c) => c,
            Processor::Both(b) => &mut b.circuit,
        };
        let input = circuit.plugged.ok_or("this computer has no input `plugged` for a screen")?;
        circuit.fast.input(input, 1);
        Ok(())
    }

    /// Lets the graphics processor do a job without a program, and waits for it. Only the fast version can do that.
    pub fn draw(&mut self, job: u32) -> Result<(), String> {
        let Processor::Quick(q) = &mut self.processor else { return Err("this needs the fast version".into()) };
        let ask = |q: &mut Quick, write, place, data| {
            q.module(Request { write, address: GRAPHICS + place, data, mask: 0xff })
        };
        for (place, value) in [(0, RAM), (8, RAM_SIZE), (16, job as u64)] {
            ask(q, true, place, value);
        }
        while ask(q, false, 16, 0) != 0 {
            q.draw();
        }
        match ask(q, false, 24, 0) {
            0 => Ok(()),
            1 => Err("the job or its list isn't in the memory that it can use".into()),
            _ => Err("the list isn't right".into()),
        }
    }

    /// What the screen shows: 640 by 480 pixels with 4 bytes each, blue first. Nothing if it is off.
    pub fn picture(&mut self) -> Option<&[u8]> {
        let from = match &mut self.processor {
            Processor::Quick(q) => q.screen.from,
            Processor::Circuit(c) => c.register("screen.from").map_or(0, |at| c.get(at)),
            Processor::Both(b) => b.circuit.register("screen.from").map_or(0, |at| b.circuit.get(at)),
        };
        let from = from.checked_sub(RAM)? as usize;
        self.look().get(from..from + WIDTH * HEIGHT * 4)
    }

    /// Whether the processor waited for an interrupt at the end
    pub fn asleep(&self) -> bool {
        self.asleep
    }

    /// How many steps of the clock are left until the timer wakes the processor, if that is known
    pub fn until_alarm(&self) -> Option<u64> {
        match &self.processor {
            Processor::Quick(q) => Some(q.until_alarm()),
            _ => None,
        }
    }

    /// How many instructions it has done, and what helps to find an error: `pc`, `mepc`, `mcause` and `mtval`
    pub fn state(&mut self) -> (u64, [u64; 4]) {
        let c = match &mut self.processor {
            Processor::Circuit(c) => c,
            Processor::Both(b) => &mut b.circuit,
            Processor::Quick(q) => {
                let s = q.state();
                return (s.done, [s.pc, s.back, s.cause, s.value]);
            }
        };
        let mut get = |n: &str| c.register(&format!("core.{n}")).map_or(0, |at| c.get(at));
        (get("done"), ["pc", "control.back", "control.cause", "control.value"].map(get))
    }

    /// Copies the parts of an ELF file to where they belong.
    pub fn load(&mut self, elf: &[u8]) -> Result<(), String> {
        let short = || "this ELF file ends too early".to_string();
        let part = |at: usize, n: usize| elf.get(at..at + n).ok_or_else(short);
        let number =
            |at: usize, n: usize| Ok::<u64, String>(part(at, n)?.iter().rev().fold(0, |v, b| v << 8 | *b as u64));
        if part(0, 5)? != b"\x7fELF\x02" || number(18, 2)? != 243 {
            return Err("this isn't an ELF file for 64-bit RISC-V".into());
        }
        if number(24, 8)? != RAM {
            return Err(format!("the program has to start at {RAM:#x}"));
        }
        let (table, size, count) = (number(32, 8)? as usize, number(54, 2)? as usize, number(56, 2)? as usize);
        for h in (0..count).map(|i| table + i * size) {
            // 1 is a part to load.
            if number(h, 4)? != 1 {
                continue;
            }
            let (from, to) = (number(h + 8, 8)? as usize, number(h + 24, 8)?);
            let (stored, all) = (number(h + 32, 8)? as usize, number(h + 40, 8)?);
            let fits = to >= RAM && all <= RAM_SIZE && to - RAM <= RAM_SIZE - all && stored as u64 <= all;
            if !fits {
                return Err(format!("the program has a part at {to:#x}, where there is no memory"));
            }
            let to = (to - RAM) as usize;
            let data = part(from, stored)?;
            self.ram()[to..to + stored].copy_from_slice(data);
        }
        Ok(())
    }

    /// Runs for so many ticks, or until the program turns the machine off. The network is looked at once, at the end. The
    /// fast processor counts instructions instead of ticks. If its clock is the real one, it also ends when it has to wait.
    pub fn run(&mut self, ticks: u64) {
        let end = self.ticks + ticks;
        while self.ticks < end && self.off.is_none() {
            let left = end - self.ticks;
            if let Processor::Quick(q) = &mut self.processor {
                q.draw();
            }
            let request = match &mut self.processor {
                Processor::Circuit(c) => {
                    self.ticks += c.run(left);
                    self.asleep = c.asleep();
                    c.request()
                }
                Processor::Both(b) => {
                    self.ticks += b.run(left);
                    self.asleep = b.circuit.asleep();
                    b.circuit.request()
                }
                Processor::Quick(q) => {
                    let (done, stop) = q.run(left);
                    self.ticks += done;
                    self.asleep = matches!(stop, Stop::Asleep);
                    match stop {
                        Stop::Asleep => {
                            let waits = (left - done).min(q.until_alarm().max(1));
                            if !q.sleep(waits) {
                                break;
                            }
                            self.ticks += waits;
                            None
                        }
                        Stop::Device(r) => Some(r),
                        _ => None,
                    }
                }
            };
            let Some(request) = request else { continue };
            let answer = self.device(request);
            match &mut self.processor {
                Processor::Circuit(c) => {
                    c.answer(answer);
                    self.ticks += 1;
                }
                Processor::Both(b) => {
                    b.answer(answer);
                    self.ticks += 1;
                }
                Processor::Quick(q) => q.answer(answer),
            }
        }
        if !self.devices.is_empty() {
            let ram = ram(&mut self.processor);
            self.devices.iter_mut().for_each(|d| d.poll(ram));
        }
    }

    /// The answer to a read has the byte of `address & !7` lowest.
    fn device(&mut self, r: Request) -> u64 {
        if let (SCREEN..GRAPHICS_END, Processor::Quick(q)) = (r.address, &mut self.processor) {
            return q.module(r);
        }
        match r.address & !7 {
            0x1000_0000 => self.serial(r),
            // The date: nanoseconds since 1970, in two halves
            0x10_1000 if !r.write => {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
                now.map_or(0, |t| t.as_nanos() as u64)
            }
            0x10_0000 if r.write => {
                match r.data as u32 & 0xffff {
                    0x5555 => self.off = Some(0),
                    0x3333 => self.off = Some(r.data as u32 >> 16),
                    _ => {}
                }
                0
            }
            at => {
                let place = at.checked_sub(VIRTIO).map(|a| (a / virtio::STEP) as usize);
                let Some(device) = place.and_then(|p| self.devices.get_mut(p)) else { return 0 };
                if !r.write {
                    return device.read(at % virtio::STEP);
                }
                device.write(at % virtio::STEP, r.data, r.mask, ram(&mut self.processor));
                0
            }
        }
    }

    /// The 16550: data in register 0, and in register 5 whether there is some. It can always send.
    fn serial(&mut self, r: Request) -> u64 {
        match (r.write, r.address & 7) {
            (true, 0) => self.sent.push(r.data as u8),
            (false, 0) => return self.keys.pop_front().unwrap_or(0) as u64,
            (false, 5) => return (0x60 | !self.keys.is_empty() as u64) << 40,
            _ => {}
        }
        0
    }
}
