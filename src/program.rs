//! Runs WebAssembly modules on `hardware/computer.muru` without an operating system. A small RISC-V program enters them, and
//! what a kernel would do for them is done here.

use crate::machine::{Machine, RAM};
use prepare::steps::{cause, help, message, register};
use prepare::{Module, PAGE, float};

// Where things are in the memory of the computer
const LETTER: usize = 0x1000;
const CODE: usize = 1 << 20;
const STACK: usize = 32 << 20;
const GLOBALS: usize = 48 << 20;
const TABLE: usize = 50 << 20;
const MEMORY: usize = 64 << 20;
const MOST_PAGES: usize = (192 << 20) / PAGE;
/// Items of the stack, without the 1024 that are for the end
const ITEMS: usize = (16 << 20) / 8 - 1024;

// What the letter says, in words of 8 bytes: first the registers, and from 32 on the answer
const GO: usize = 0;
const REGISTERS: usize = 1;
/// The pc, the fp and the sp
const PLACES: usize = REGISTERS + 8;
const HAS_VALUE: usize = 12;
const VALUE: usize = 13;
/// So many ticks until the interrupt of the timer. 0 is none.
const SHARE: usize = 14;
/// Whether the first eight registers are different, which empties the cache for code
const HAS_REGISTERS: usize = 15;
const CAUSE: usize = 32;
const FROM: usize = 33;
const UNTIL: usize = 34;
const NOW: usize = 35;
const ARGUMENTS: usize = 40;

/// The program that waits for a letter, does what it says, and answers
fn driver() -> Vec<u32> {
    const LETTER_AT: u32 = 8;
    const A: u32 = 5;
    const B: u32 = 6;
    let load = |to: u32, from: u32, at: usize| (at as u32) << 20 | from << 15 | 3 << 12 | to << 7 | 0x03;
    let store = |what: u32, to: u32, at: usize| {
        let at = at as u32;
        (at >> 5) << 25 | what << 20 | to << 15 | 3 << 12 | (at & 31) << 7 | 0x23
    };
    let set = |register: u16, from: u32| (register as u32) << 20 | from << 15 | 1 << 12 | 0x73;
    let get = |to: u32, register: u16| (register as u32) << 20 | 2 << 12 | to << 7 | 0x73;
    // Leaves out so many instructions.
    let if_zero = |what: u32, out: u32| {
        let by = (out + 1) * 4;
        (by >> 5) << 25 | what << 15 | (by >> 1 & 15) << 8 | 0x63
    };
    let mut p = vec![
        // The letter is 0x1000 after the start.
        1 << 12 | LETTER_AT << 7 | 0x17,
        load(A, LETTER_AT, GO * 8),
        // Back to the load as long as there is nothing
        (0xfe0u32 << 20) | A << 15 | 0xe << 8 | 1 << 7 | 0x63,
    ];
    p.extend([load(A, LETTER_AT, HAS_REGISTERS * 8), if_zero(A, 16)]);
    for i in 0..11 {
        p.extend([load(A, LETTER_AT, (REGISTERS + i) * 8), set(register::CODE + i as u16, A)]);
    }
    p.extend([load(A, LETTER_AT, HAS_VALUE * 8), if_zero(A, 2)]);
    p.extend([load(A, LETTER_AT, VALUE * 8), set(register::PUSH, A)]);
    // mie = 0, and with a share the time for the timer
    const TIMER: u32 = 7;
    p.push(set(0x304, 0));
    p.extend([load(A, LETTER_AT, SHARE * 8), if_zero(A, 6)]);
    p.extend([
        get(B, 0xc01),
        B << 20 | A << 15 | A << 7 | 0x33,
        0x2004 << 12 | TIMER << 7 | 0x37,
        store(A, TIMER, 0),
        // A = 0x80, which enables it
        0x80 << 20 | A << 7 | 0x13,
        set(0x304, A),
    ]);
    // `enter`
    p.extend([get(B, 0xc00), A << 7 | 0x0b, store(A, LETTER_AT, CAUSE * 8), store(B, LETTER_AT, FROM * 8)]);
    p.extend([get(B, 0xc00), store(B, LETTER_AT, UNTIL * 8)]);
    for i in 0..16 {
        p.extend([get(A, register::ARGUMENTS + i as u16), store(A, LETTER_AT, (ARGUMENTS + i) * 8)]);
    }
    // `flush`
    p.push(1 << 12 | 0x0b);
    for i in 0..3 {
        p.extend([get(A, register::PC + i as u16), store(A, LETTER_AT, (NOW + i) * 8)]);
    }
    p.push(store(0, LETTER_AT, GO * 8));
    let back = 4 - p.len() as i32 * 4;
    let jump = back as u32;
    p.push((jump >> 20 & 1) << 31 | (jump >> 1 & 0x3ff) << 21 | (jump >> 11 & 1) << 20 | (jump & 0xff000) | 0x6f);
    p
}

/// What an imported function gives: its result, which one without a result can leave at 0, or why the program has to stop.
pub type Answer = Result<u64, String>;
/// The imported functions, with their number, their arguments and the memory of the program
pub type Host<'a> = dyn FnMut(usize, &[u64], &mut [u8]) -> Answer + 'a;

pub struct Program {
    /// Another program can have it afterwards.
    pub machine: Machine,
    pub module: Module,
    pages: usize,
    /// The parts of the data that `data.drop` was called for
    dropped: Vec<u64>,
    /// The ticks that the processor was in the program
    pub ticks: u64,
    /// How often the kernel had to do something
    pub exits: u64,
    /// The ticks after which an interrupt stops the program for a moment, to test that. 0 is never.
    pub share: u64,
    /// Whether to look at the code again
    changed: bool,
}

fn get(ram: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(ram[at..at + 8].try_into().unwrap())
}

fn put_all(machine: &mut Machine, at: usize, values: &[u64]) {
    let places = machine.part(at..at + values.len() * 8).as_chunks_mut::<8>().0;
    places.iter_mut().zip(values).for_each(|(to, v)| *to = v.to_le_bytes());
}

impl Program {
    pub fn new(mut machine: Machine, module: Module) -> Result<Program, String> {
        let pages = module.memory.first;
        if pages > MOST_PAGES {
            return Err("its memory is too large for this computer".into());
        }
        for (i, word) in driver().into_iter().enumerate() {
            machine.part(i * 4..i * 4 + 4).copy_from_slice(&word.to_le_bytes());
        }
        let memory = machine.part(MEMORY..MEMORY + pages * PAGE);
        memory.fill(0);
        module.fill(memory)?;
        put_all(&mut machine, GLOBALS, &module.globals);
        put_all(&mut machine, TABLE, &module.table);
        Ok(Program { machine, module, pages, dropped: vec![], ticks: 0, exits: 0, share: 0, changed: true })
    }

    pub fn memory(&mut self) -> &mut [u8] {
        self.machine.part(MEMORY..MEMORY + self.pages * PAGE)
    }

    pub fn global(&mut self, index: usize) -> u64 {
        get(self.machine.look(), GLOBALS + index * 8)
    }

    /// Calls a function, and gives its results.
    pub fn call(&mut self, function: u32, args: &[u64], host: &mut Host) -> Result<Vec<u64>, String> {
        let pc = self.module.entry(function);
        self.changed = true;
        put_all(&mut self.machine, STACK, args);
        let mut places = [pc as u64, 0, args.len() as u64];
        let mut value = None;
        loop {
            let why = self.enter(places, value.take())?;
            self.exits += 1;
            let ram = self.machine.look();
            places = [0, 1, 2].map(|i| get(ram, LETTER + (NOW + i) * 8));
            let args: Vec<u64> = (0..16).map(|i| get(ram, LETTER + (ARGUMENTS + i) * 8)).collect();
            match (why & 0xff, (why >> 8) as u16) {
                (cause::INTERRUPT, _) => {}
                (cause::HOST, help::END) => return Ok(args[..self.module.shape(function).1].to_vec()),
                (cause::HOST, help::PREPARE) => {
                    self.module.prepare(self.module.asked(places[0] as u32))?;
                    self.changed = true;
                    places[0] -= 2;
                }
                (cause::HOST, help::GROW) => {
                    value = Some(self.grow(args[0] as usize));
                    self.changed = true;
                }
                (cause::HOST, help::INIT) => {
                    let memory = self.machine.part(MEMORY..MEMORY + self.pages * PAGE);
                    let dropped = self.dropped.contains(&args[3]);
                    if !self.module.init([args[0], args[1], args[2], args[3]], dropped, memory) {
                        return Err(message(cause::MEMORY).into());
                    }
                }
                (cause::HOST, help::DROP) => self.dropped.push(args[0]),
                (cause::HOST, n) if n >= help::FLOAT => {
                    value = Some(float::work(n - help::FLOAT, &args).map_err(message)?);
                }
                (cause::HOST, n) => {
                    let import = self.module.import(n).ok_or("a call of nothing")?;
                    let memory = self.machine.part(MEMORY..MEMORY + self.pages * PAGE);
                    value = import.result(host(import.number, &args[..import.params], memory)?);
                }
                _ => return Err(message(why).into()),
            }
        }
    }

    fn grow(&mut self, by: usize) -> u64 {
        let (before, most) = (self.pages, self.module.memory.most.unwrap_or(MOST_PAGES).min(MOST_PAGES));
        if by > most - before.min(most) {
            return u32::MAX as u64;
        }
        self.pages += by;
        self.memory()[before * PAGE..].fill(0);
        before as u64
    }

    fn enter(&mut self, places: [u64; 3], value: Option<u64>) -> Result<u64, String> {
        let (size, entries, share) = ((self.pages * PAGE) as u64, self.module.table.len() as u64, self.share);
        let machine = &mut self.machine;
        if self.changed {
            put_all(machine, CODE, self.module.code());
        }
        let at = |place: usize| RAM + place as u64;
        put_all(machine, LETTER + HAS_REGISTERS * 8, &[self.changed as u64]);
        self.changed = false;
        let registers = [at(CODE), at(MEMORY), size, at(STACK), ITEMS as u64, at(GLOBALS), at(TABLE), entries];
        put_all(machine, LETTER + REGISTERS * 8, &registers);
        put_all(machine, LETTER + PLACES * 8, &places);
        put_all(machine, LETTER + HAS_VALUE * 8, &[value.is_some() as u64, value.unwrap_or(0), share]);
        put_all(machine, LETTER + GO * 8, &[1]);
        let end = self.machine.ticks + 20_000_000_000;
        // Short calls end soon after they are done, and long ones aren't stopped often.
        let mut ticks = 500;
        while get(self.machine.look(), LETTER + GO * 8) != 0 {
            if self.machine.ticks > end {
                return Err("it never ends".into());
            }
            self.machine.run(ticks);
            ticks = (ticks + ticks / 4).min(1_000_000);
        }
        let ram = self.machine.look();
        self.ticks += get(ram, LETTER + UNTIL * 8) - get(ram, LETTER + FROM * 8);
        Ok(get(ram, LETTER + CAUSE * 8))
    }
}
