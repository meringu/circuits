//! `hardware/computer.muru` written a second time, to be fast: whole instructions instead of wires. The processor, its mode
//! for WebAssembly, the memory and the clock do the same as those of the circuit, except for the time that each instruction
//! takes. `tests/quick.rs` compares the two after every instruction and step.
//!
//! What a program uses, such as its stack and its memory, has to be in the memory of the computer, not in a device.

mod riscv;
mod short;
mod steps;

use crate::machine::{RAM, RAM_SIZE, Request};
use riscv::{Instruction, What, decode};
use std::time::Instant;

pub use short::expand;

/// The state of the processor and the clock. Numbers of 32 bits and bits have the rest 0.
#[repr(C)]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct State {
    pub x: [u64; 32],
    pub pc: u64,
    /// `mstatus`: whether interrupts are on, and were before the error
    pub on: u64,
    pub before: u64,
    pub enabled: u64,
    pub vector: u64,
    pub back: u64,
    pub cause: u64,
    pub value: u64,
    pub scratch: u64,
    pub reserved: u64,
    pub place: u64,
    pub done: u64,
    pub alarm: u64,
    pub software: u64,
    /// The registers for programs
    pub code: u64,
    pub memory: u64,
    pub size: u64,
    pub stack: u64,
    pub most: u64,
    pub globals: u64,
    pub table: u64,
    pub entries: u64,
    /// The place in the code of the program
    pub at: u64,
    pub fp: u64,
    pub sp: u64,
}

impl State {
    /// All but `x`, in their order
    pub fn others(&mut self) -> [&mut u64; 25] {
        let State { x: _, pc, on, before, enabled, vector, back, cause, value, scratch, reserved, place, done, .. } =
            self;
        let State { alarm, software, code, memory, size, stack, most, globals, table, entries, at, fp, sp, .. } = self;
        [
            pc, on, before, enabled, vector, back, cause, value, scratch, reserved, place, done, alarm, software, code,
            memory, size, stack, most, globals, table, entries, at, fp, sp,
        ]
    }
}

/// Why the processor doesn't go on with the next instruction
#[derive(Debug, Clone, Copy)]
pub enum Stop {
    /// It has done as many as it should.
    End,
    /// The answer has to come with `answer`, and then the instruction goes on.
    Device(Request),
    /// It waits for an interrupt.
    Asleep,
    /// Something changed that can cause an interrupt.
    Look,
    /// Its cause and value
    Error(u64, u64),
}

/// How the clock of the computer goes, which has 10 million steps in a second
#[derive(Debug, Clone, Copy)]
pub enum Clock {
    /// One step for each instruction, so that everything happens again in the same way
    Instructions,
    /// Like the real time since then
    Real(Instant),
}

const KNOWN: usize = 1 << 14;

pub struct Quick {
    state: Box<State>,
    ram: Vec<u8>,
    clock: Clock,
    /// The time and `mcycle` when `left` was `share`
    time: u64,
    ticks: u64,
    share: u64,
    left: u64,
    /// What a device answered for the instruction that comes next, which can need two answers
    answers: Vec<u64>,
    used: usize,
    look: bool,
    wrote_done: bool,
    /// Instructions taken apart, each at a place that depends on its address
    known: Vec<(u64, Instruction)>,
}

fn get(ram: &[u8], at: u64, size: u8) -> u64 {
    let at = at as usize;
    match size {
        1 => ram[at] as u64,
        2 => u16::from_le_bytes(ram[at..at + 2].try_into().unwrap()) as u64,
        4 => u32::from_le_bytes(ram[at..at + 4].try_into().unwrap()) as u64,
        _ => u64::from_le_bytes(ram[at..at + 8].try_into().unwrap()),
    }
}

fn put(ram: &mut [u8], at: u64, size: u8, value: u64) {
    let (at, size) = (at as usize, size as usize);
    let bytes = value.to_le_bytes();
    match size {
        1 => ram[at] = bytes[0],
        2 => ram[at..at + 2].copy_from_slice(&bytes[..2]),
        4 => ram[at..at + 4].copy_from_slice(&bytes[..4]),
        _ => ram[at..at + 8].copy_from_slice(&bytes),
    }
}

/// No instruction is at this address.
const NOWHERE: u64 = u64::MAX;

impl Quick {
    pub fn new(clock: Clock) -> Quick {
        let nothing = (NOWHERE, decode(0));
        Quick {
            state: Box::new(State { pc: RAM, alarm: u64::MAX, ..State::default() }),
            ram: vec![0; RAM_SIZE as usize],
            clock,
            time: 0,
            ticks: 0,
            share: 0,
            left: 0,
            answers: vec![],
            used: 0,
            look: false,
            wrote_done: false,
            known: vec![nothing; KNOWN],
        }
    }

    pub fn state(&mut self) -> &mut State {
        &mut self.state
    }

    pub fn ram(&mut self) -> &mut [u8] {
        &mut self.ram
    }

    /// Where so many bytes are in `ram`, if all of them are
    fn in_ram(&self, at: u64, size: u64) -> Option<u64> {
        let place = at.wrapping_sub(RAM);
        (place < RAM_SIZE && size <= RAM_SIZE - place).then_some(place)
    }

    /// What `mtime` is
    pub fn now(&self) -> u64 {
        match self.clock {
            Clock::Instructions => self.time.wrapping_add(self.share - self.left),
            Clock::Real(_) => self.time,
        }
    }

    pub fn set_time(&mut self, time: u64) {
        self.time = self.time.wrapping_add(time.wrapping_sub(self.now()));
        if let Clock::Real(start) = &mut self.clock {
            *start =
                Instant::now().checked_sub(std::time::Duration::from_nanos(time.saturating_mul(100))).unwrap_or(*start);
        }
    }

    pub fn ticks(&self) -> u64 {
        self.ticks.wrapping_add(self.share - self.left)
    }

    pub fn set_ticks(&mut self, ticks: u64) {
        self.ticks = ticks.wrapping_sub(self.share - self.left);
    }

    /// The interrupts that wait, as in `mip`
    fn pending(&self) -> u64 {
        (if self.now() >= self.state.alarm { 0x80 } else { 0 }) | self.state.software << 3
    }

    fn waiting(&self) -> u64 {
        self.pending() & self.state.enabled
    }

    fn device(&mut self, r: Request) -> Result<u64, Stop> {
        self.used += 1;
        self.answers.get(self.used - 1).copied().ok_or(Stop::Device(r))
    }

    /// What the device answers to the request that stopped the processor
    pub fn answer(&mut self, value: u64) {
        self.answers.push(value);
    }

    /// The code may be another one now.
    fn forget(&mut self) {
        self.known.iter_mut().for_each(|k| k.0 = NOWHERE);
        self.forget_steps();
    }

    fn forget_steps(&mut self) {}

    /// The instruction at `pc`. There are only zeros outside of the memory.
    fn next(&mut self) -> Instruction {
        let pc = self.state.pc;
        let place = (pc >> 1) as usize % KNOWN;
        let (at, instruction) = self.known[place];
        if at == pc {
            return instruction;
        }
        let half = |at: u64| self.in_ram(at, 2).map_or(0, |at| get(&self.ram, at, 2)) as u32;
        let instruction = decode(half(pc) | half(pc.wrapping_add(2)) << 16);
        self.known[place] = (pc, instruction);
        instruction
    }

    /// Does one instruction, or one step of the program if the instruction is `enter`. It doesn't look for interrupts.
    pub fn one(&mut self) -> Result<(), Stop> {
        let i = self.next();
        if i.what == What::Enter {
            return match self.step() {
                Ok(()) => Ok(()),
                Err(why) => {
                    self.leave(i, why);
                    Err(Stop::Look)
                }
            };
        }
        self.used = 0;
        let result = self.instruction(i);
        match result {
            Err(Stop::Device(_)) => return result,
            Err(Stop::Error(cause, value)) => self.state.trap(cause, value),
            _ => {}
        }
        self.answers.clear();
        result
    }

    /// `enter` ends, and gives the kernel this.
    fn leave(&mut self, i: Instruction, why: u64) {
        let s = self.state();
        s.set(i.to, why);
        s.pc = s.pc.wrapping_add(i.size as u64);
        s.done = s.done.wrapping_add(1);
    }

    /// If the next instruction is `enter`, the register for its answer
    pub fn enters(&mut self) -> Option<u8> {
        let i = self.next();
        (i.what == What::Enter).then_some(i.to)
    }

    /// If the next instruction reads a value of a call of the kernel, where that goes, and which it is
    pub fn shows(&mut self) -> Option<(u8, u64)> {
        let i = self.next();
        let n = i.n as u32 >> 20;
        (i.what == What::Control && n >> 4 == 0x7d).then_some((i.to, n as u64 & 15))
    }

    /// Whether the next instruction puts the stack of the program into memory
    pub fn flushes(&mut self) -> bool {
        self.next().what == What::Flush
    }

    /// If an interrupt waits, the kernel gets it.
    pub fn interrupt(&mut self) {
        let waiting = self.waiting();
        if waiting == 0 {
            return;
        }
        if self.state.on != 0 {
            let which = if waiting & 8 != 0 { 3 } else { 7 };
            self.state.trap(1 << 63 | which, 0);
            return;
        }
        let i = self.next();
        if i.what == What::Enter {
            self.leave(i, prepare::steps::cause::INTERRUPT);
        }
    }

    /// Runs so many instructions, or fewer if it stops before that. Gives how many it did, and why it stopped.
    pub fn run(&mut self, most: u64) -> (u64, Stop) {
        let mut left = most;
        while left > 0 {
            if let Clock::Real(start) = self.clock {
                self.time = self.time.max(start.elapsed().as_nanos() as u64 / 100);
            }
            // An instruction that waits for a device isn't left.
            if self.answers.is_empty() {
                self.interrupt();
            }
            self.share = left;
            if let Clock::Instructions = self.clock
                && self.state.enabled & 0x80 != 0
                && self.state.alarm > self.time
            {
                self.share = left.min(self.state.alarm - self.time);
            }
            self.left = self.share;
            let stop = self.go();
            let done = self.share - self.left;
            left -= done;
            (self.time, self.ticks) = (self.now(), self.ticks());
            (self.share, self.left) = (0, 0);
            if let Stop::Device(_) | Stop::Asleep = stop {
                return (most - left, stop);
            }
        }
        (most, Stop::End)
    }

    fn go(&mut self) -> Stop {
        while self.left > 0 {
            let result = self.one();
            if let Err(Stop::Device(_) | Stop::Asleep) = result {
                return result.unwrap_err();
            }
            self.left -= 1;
            if let Err(stop) = result {
                return stop;
            }
        }
        Stop::End
    }

    /// Lets the clock go on while the processor waits. False if it goes on by itself.
    pub fn sleep(&mut self, steps: u64) -> bool {
        let Clock::Instructions = self.clock else { return false };
        (self.time, self.ticks) = (self.time.wrapping_add(steps), self.ticks.wrapping_add(steps));
        true
    }

    /// How long until the timer, in steps of the clock
    pub fn until_alarm(&self) -> u64 {
        if self.state.enabled & 0x80 == 0 { u64::MAX } else { self.state.alarm.saturating_sub(self.now()) }
    }
}
