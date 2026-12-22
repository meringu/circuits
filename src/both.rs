//! The circuit and the fast processor at the same time: after every instruction of the kernel and every step of a program,
//! their registers and the stack of the program have to be the same. The circuit goes first, and tells the other the time, and
//! when an interrupt comes. A difference ends everything with a message.

use crate::machine::{Circuit, GRAPHICS_END, RAM, RAM_SIZE, Request};
use crate::quick::graphics::SCREEN;
use crate::quick::{Clock, Quick, State, Stop};
use std::ops::Range;

pub struct Both {
    pub circuit: Circuit,
    quick: Quick,
    before: State,
    places: Places,
    /// The parts of the memory of the circuit that someone else could write to
    written: Vec<Range<usize>>,
    /// Whether that was since the last tick
    just: bool,
    /// The items of the stack when they were last compared: their numbers, and what each of the two had
    items: Vec<(u64, u64, u64)>,
    /// The size of the stack before the program called the kernel the last time
    top: u64,
    /// How many instructions, steps and interrupts were compared
    pub counts: [u64; 3],
}

/// Where the circuit has what is compared
struct Places {
    /// In the order of `State`
    state: Vec<usize>,
    registers: usize,
    stack: usize,
    low: usize,
    phases: [usize; 2],
    loading: usize,
    time: usize,
    ticks: usize,
    /// What the graphics processor or the screen answered last
    told: Option<usize>,
    /// Whether the graphics processor writes, and where
    drew: [Option<usize>; 2],
}

/// An item of the stack that wasn't compared yet
const NONE: (u64, u64, u64) = (u64::MAX, 0, 0);

impl Places {
    fn new(c: &Circuit) -> Result<Places, String> {
        let find = |n: &str| c.register(n).ok_or(format!("this computer has no register `{n}`"));
        let memory = |n: &str| c.memory(n).ok_or(format!("this computer has no memory `{n}`"));
        let control = ["on", "before", "enabled", "vector", "back", "cause", "value", "scratch"];
        let program = ["code", "memory", "size", "stack", "most", "globals", "table", "entries", "pc", "fp", "sp"];
        let mut names = vec!["core.pc".to_string()];
        names.extend(control.map(|n| format!("core.control.{n}")));
        names.extend(["core.reserved", "core.place", "core.done", "alarm", "software"].map(String::from));
        names.extend(program.map(|n| format!("core.program.{n}")));
        Ok(Places {
            state: names.iter().map(|n| find(n)).collect::<Result<_, _>>()?,
            registers: memory("regs")?,
            stack: memory("stack")?,
            low: find("core.program.low")?,
            phases: [find("core.program.phase")?, find("core.unit.phase")?],
            loading: find("ready")?,
            time: find("time")?,
            ticks: find("core.ticks")?,
            told: c.register("told"),
            drew: ["drew.on", "drew.to"].map(|n| c.place(n)),
        })
    }

    fn state(&self, c: &mut Circuit) -> State {
        let mut s = State::default();
        (1..32).for_each(|i| s.x[i] = c.get(self.registers + i * 8));
        s.others().into_iter().zip(&self.state).for_each(|(to, at)| *to = c.get(*at));
        s
    }
}

impl Both {
    pub fn new(mut circuit: Circuit) -> Result<Both, String> {
        let places = Places::new(&circuit)?;
        let before = places.state(&mut circuit);
        Ok(Both {
            circuit,
            quick: Quick::new(Clock::Instructions, u32::MAX),
            before,
            places,
            written: vec![],
            just: false,
            items: vec![NONE; 1024],
            top: 0,
            counts: [0; 3],
        })
    }

    /// A part of the memory, to write to
    pub fn part(&mut self, part: Range<usize>) -> &mut [u8] {
        self.just = true;
        if self.written.last() != Some(&part) {
            self.written.push(part.clone());
        }
        &mut self.circuit.ram()[part]
    }

    /// Copies what was written from the circuit, except for the stack that it doesn't have in its memory. A load that the
    /// circuit had begun got what was there before, and ends in this tick.
    fn copy(&mut self) {
        if self.written.is_empty() || std::mem::take(&mut self.just) && self.circuit.get(self.places.loading) != 0 {
            return;
        }
        self.items.fill(NONE);
        let low = self.circuit.get(self.places.low);
        let s = &self.before;
        let in_ram = |item: u64| (s.stack + item * 8).saturating_sub(RAM).min(RAM_SIZE) as usize;
        // After a call of the kernel, its values are above the others.
        let own = if low < self.top.max(s.sp) { in_ram(low)..in_ram(self.top.max(s.sp)) } else { 0..0 };
        let (from, to) = (self.circuit.ram(), self.quick.ram());
        for part in self.written.drain(..) {
            let before = part.start..part.end.min(own.start.max(part.start));
            let after = part.start.max(own.end).min(part.end)..part.end;
            for part in if own.is_empty() { [part, 0..0] } else { [before, after] } {
                to[part.clone()].copy_from_slice(&from[part]);
            }
        }
    }

    /// Does up to so many ticks, as `Circuit::run`.
    pub fn run(&mut self, ticks: u64) -> u64 {
        for done in 1..=ticks {
            self.copy();
            let clock = [self.places.time, self.places.ticks].map(|at| self.circuit.get(at));
            self.circuit.run(1);
            self.follow(clock);
            self.drew();
            if let Some(want) = self.circuit.request() {
                self.ask(want, clock);
                return done;
            }
        }
        ticks
    }

    /// The other has to ask the same.
    fn ask(&mut self, want: Request, [time, ticks]: [u64; 2]) {
        self.quick.set_time(time);
        self.quick.set_ticks(ticks);
        let got = self.quick.one();
        assert!(matches!(got, Err(Stop::Device(r)) if r == want), "at {:#x}: {got:x?}, not {want:x?}", self.before.pc);
    }

    pub fn answer(&mut self, value: u64) {
        self.copy();
        self.quick.answer(value);
        let clock = [self.places.time, self.places.ticks].map(|at| self.circuit.get(at));
        self.circuit.answer(value);
        self.follow(clock);
        self.drew();
    }

    /// The other has no graphics processor here, and gets what that of the circuit writes.
    fn drew(&mut self) {
        let [on, to] = self.places.drew;
        if self.circuit.output(on) != 0 {
            let at = self.circuit.output(to) as usize * 8;
            self.part(at..at + 8);
        }
    }

    /// Lets the other do what the circuit has done in a tick.
    fn follow(&mut self, [time, ticks]: [u64; 2]) {
        let after = self.places.state(&mut self.circuit);
        let before = &self.before;
        let (done, q) = (after.done != before.done, &mut self.quick);
        let told = self.places.told.map(|at| self.circuit.get(at));
        q.set_time(time);
        q.set_ticks(ticks);
        let inside = q.enters();
        if !done && before.on == 1 && after.on == 0 && after.cause >> 63 == 1 && after.pc == before.vector {
            q.interrupt();
            self.counts[2] += 1;
        } else if let Some(to) = inside {
            let why = done.then(|| after.x[to as usize]);
            let place = |s: &State| (s.at, s.fp, s.sp);
            let between = self.places.phases.iter().all(|p| self.circuit.get(*p) == 0);
            if why == Some(0) {
                q.interrupt();
                self.counts[2] += 1;
            } else if done || between && place(&after) != place(before) {
                // One tick of the circuit does up to four steps.
                for n in 0.. {
                    let s = q.state();
                    if if done { s.pc != before.pc } else { place(s) == place(&after) } {
                        break;
                    }
                    assert!(n < 4, "from {before:x?} the circuit goes to {after:x?}, and the other to {s:x?}");
                    let _ = q.one();
                    self.counts[1] += 1;
                }
                if done {
                    self.top = before.sp;
                }
                // After an error the circuit is before all the steps that it did together.
                if why.is_some_and(|why| why & 0xff > 1) {
                    let s = q.state();
                    (s.at, s.sp) = (after.at, after.sp);
                }
            } else {
                return;
            }
        } else if done || (after.pc, after.cause, after.back) != (before.pc, before.cause, before.back) {
            let (shown, flushes) = (q.shows(), q.flushes());
            let mut result = q.one();
            // The other has neither graphics processor nor screen here. It gets the answer that the circuit got.
            if let (Err(Stop::Device(Request { address: SCREEN..GRAPHICS_END, .. })), Some(told)) = (&result, told) {
                q.answer(told);
                result = q.one();
            }
            assert!(!matches!(result, Err(Stop::Device(_) | Stop::Asleep)), "{result:x?} at {:#x}", before.pc);
            // The kernel can look at more values than the call has. The others are old ones, which can be different.
            if let Some((to, n)) = shown
                && before.sp + n >= self.top
            {
                q.state().set(to, after.x[to as usize]);
            }
            // Then those values are in memory, or the stack is another one.
            if flushes || after.sp != before.sp {
                self.top = 0;
            }
            self.counts[0] += 1;
        } else {
            return;
        }
        let ours = q.state().clone();
        assert!(ours == after, "after {before:x?} the circuit has {after:x?}, and the other {ours:x?}");
        if inside.is_some() {
            // A local without a value yet has an old one, which can be another one in each. So of the new items only the last
            // is compared, which is a result or a link.
            for i in self.circuit.get(self.places.low)..after.sp {
                let now = (i, self.circuit.get(self.places.stack + (i as usize & 1023) * 8), q.slot(i));
                let last = std::mem::replace(&mut self.items[i as usize & 1023], now);
                let fresh = last.0 == i && last != now && (i < before.sp || i + 1 == after.sp);
                assert!(!fresh || now.1 == now.2, "after step {:#x}, item {i} of the stack: {now:x?}", before.at);
            }
        }
        self.before = after;
    }
}
