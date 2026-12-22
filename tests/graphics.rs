//! The circuit of the graphics processor and its fast version do the same jobs, and have to leave the same in memory.

use circuits::graphics::compile::{List, compile};
use circuits::graphics::list::{self, Unit};
use circuits::machine::{RAM, Request};
use circuits::quick::{Clock, Quick, graphics::GRAPHICS};
use circuits::{fast::Fast, load, open};
use std::path::{Path, PathBuf};

const SIZE: usize = 1 << 20;

fn file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
}

/// The circuit, with a memory that answers in the tick after a request
struct Circuit {
    fast: Fast,
    names: [Vec<String>; 2],
    ram: Vec<u8>,
    ticks: u64,
}

impl Circuit {
    fn new() -> Circuit {
        let net = open(&file("hardware/graphics.muru")).unwrap_or_else(|e| panic!("{e}"));
        let inputs = net.inputs.iter().map(|i| i.name.clone()).collect();
        let outputs = net.outputs.iter().map(|o| o.name.clone()).collect();
        Circuit { fast: Fast::new(&net).unwrap(), names: [inputs, outputs], ram: vec![0; SIZE], ticks: 0 }
    }

    fn input(&mut self, name: &str, value: u64) {
        let n = self.names[0].iter().position(|n| n == name).unwrap();
        self.fast.input(n, value);
    }

    fn output(&mut self, name: &str) -> u64 {
        let n = self.names[1].iter().position(|n| n == name).unwrap();
        self.fast.output(n)
    }

    fn set(&mut self, place: u64, value: u64) {
        [("set.on", 1), ("set.place", place), ("set.data", value)].iter().for_each(|(n, v)| self.input(n, *v));
        self.input("answer.ready", 0);
        self.fast.run(1);
        self.input("set.on", 0);
    }

    /// Does all jobs, and gives the error.
    fn run(&mut self) -> u64 {
        let mut waited = None;
        for _ in 0..50_000_000 {
            self.input("set.place", 16);
            self.input("answer.ready", waited.is_some() as u64);
            self.input("answer.data", waited.unwrap_or(0));
            self.fast.run(1);
            self.ticks += 1;
            if self.output("tell") == 0 {
                self.input("set.place", 24);
                self.fast.run(1);
                return self.output("tell");
            }
            let asks = self.output("ask.on") == 1 && waited.is_none();
            waited = asks.then(|| {
                let at = (self.output("ask.address") - RAM) as usize;
                let word = &mut self.ram[at..at + 8];
                let old = u64::from_le_bytes(word.try_into().unwrap());
                let (data, mask) = (self.output("ask.data").to_le_bytes(), self.output("ask.mask"));
                if self.output("ask.write") == 1 {
                    let word = &mut self.ram[at..at + 8];
                    (0..8).filter(|i| mask >> i & 1 == 1).for_each(|i| word[i] = data[i]);
                }
                old
            });
        }
        panic!("the job never ends");
    }
}

struct Both {
    circuit: Circuit,
    quick: Quick,
}

/// Where the lists, the job and the pictures are
const LIST: usize = 0x1000;
const JOB: usize = 0x4000;
const PICTURE: usize = 0x10000;

impl Both {
    fn new() -> Both {
        Both { circuit: Circuit::new(), quick: Quick::new(Clock::Instructions, u32::MAX) }
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.circuit.ram[at..at + bytes.len()].copy_from_slice(bytes);
        self.quick.ram()[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn job(&mut self, at: usize, next: usize, list: usize, place: [i32; 4], values: &[u32]) {
        let head = [next as u32, list as u32].into_iter().chain(place.map(|n| n as u32)).chain(values.iter().copied());
        self.put(at, &head.flat_map(u32::to_le_bytes).collect::<Vec<u8>>());
    }

    /// Does the jobs from this one on, and compares.
    fn run(&mut self, from: usize, size: usize, job: usize, what: &str) -> u64 {
        for (place, value) in [(0, RAM + from as u64), (8, size as u64), (16, job as u64)] {
            self.circuit.set(place, value);
            self.quick.module(Request { write: true, address: GRAPHICS + place, data: value, mask: 0xff });
        }
        let error = self.circuit.run();
        let mut tell = |place| self.quick.module(Request { write: false, address: GRAPHICS + place, data: 0, mask: 0 });
        assert_eq!((tell(16), tell(24)), (0, error), "{what}");
        let differs = self.circuit.ram.iter().zip(self.quick.ram()).position(|(a, b)| a != b);
        if let Some(at) = differs {
            let at = at & !3;
            let word = |ram: &[u8]| u32::from_le_bytes(ram[at..at + 4].try_into().unwrap());
            let (a, b) = (word(&self.circuit.ram), word(self.quick.ram()));
            panic!("{what}: at {at:#x} the circuit has {a:#x}, and the other {b:#x}");
        }
        error
    }

    fn pixel(&self, x: usize, y: usize, line: usize) -> u32 {
        let at = PICTURE + y * line + x * 4;
        u32::from_le_bytes(self.circuit.ram[at..at + 4].try_into().unwrap())
    }
}

/// Numbers that look random, the same each time
struct Random(u64);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as u32
    }

    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }

    fn number(&mut self) -> u32 {
        match self.below(6) {
            0 => self.below(64),
            1 => self.below(1000).wrapping_neg(),
            2 => (self.below(2000) as f32 / 16.0 - 40.0).to_bits(),
            // An address, mostly
            3 => PICTURE as u32 + self.below(0x4000),
            4 => 1 << self.below(32),
            _ => self.next(),
        }
    }
}

/// A list that uses a register only after it was set in the same part, or in the first
fn random(r: &mut Random) -> List {
    let mut units = vec![];
    let mut have = vec![2];
    let unit = |r: &mut Random, have: &mut Vec<u8>, units: &mut Vec<u32>, once: bool, kept: &[u8]| {
        let some = |r: &mut Random| have[r.below(have.len() as u32) as usize];
        let (a, b, c) = (some(r), some(r), some(r));
        let to = loop {
            let to = r.below(if once { 24 } else { 64 }) as u8;
            // The second part must leave what the first one gave.
            if !kept.contains(&to) {
                break to;
            }
        };
        let op = match r.below(20) {
            0..5 => list::CONST,
            5 => list::LOAD,
            6 if !once => list::STORE,
            7 if !once => list::STORE_IF,
            8 => list::CHOOSE,
            9..14 => list::ADD + r.below(19) as u8,
            14..19 => list::F_ADD + r.below(17) as u8,
            _ => return,
        };
        let u = if op == list::LOAD { Unit::new(op, to, a, r.below(64) as u8, 0) } else { Unit::new(op, to, a, b, c) };
        units.push(u.code());
        if op == list::CONST {
            units.push(r.number());
        }
        if u.gives() && !have.contains(&to) {
            have.push(to);
        }
    };
    (0..r.below(20)).for_each(|_| unit(r, &mut have, &mut units, true, &[]));
    let once = units.len();
    let kept: Vec<u8> = have.clone();
    if !have.contains(&0) && !have.contains(&1) {
        have.extend([0, 1]);
    } else {
        // They have x and y in the second part, whatever the first one gave.
        have.retain(|h| *h > 1);
        have.extend([0, 1]);
    }
    let kept: Vec<u8> = kept.into_iter().filter(|k| *k > 1).collect();
    (0..5 + r.below(60)).for_each(|_| unit(r, &mut have, &mut units, false, &kept));
    // Addresses that are in a row, and what the last registers have
    let last = |r: &mut Random| have[have.len() - 1 - r.below(have.len().min(8) as u32) as usize];
    let (two, line) = (last(r), last(r));
    let free = (2..64).filter(|n| !kept.contains(n)).take(3).collect::<Vec<u8>>();
    units.extend([Unit::new(list::CONST, free[0], 0, 0, 0).code(), PICTURE as u32 + 0x8000]);
    units.extend([Unit::new(list::CONST, free[1], 0, 0, 0).code(), 2]);
    units.push(Unit::new(list::SHL, free[1], 0, free[1], 0).code());
    units.push(Unit::new(list::ADD, free[1], free[1], free[0], 0).code());
    if !free[..2].contains(&two) {
        units.push(Unit::new(list::STORE, 0, free[1], two, 0).code());
    }
    if !free[..2].contains(&line) {
        units.push(Unit::new(list::LOAD, free[2], free[1], 16, 0).code());
        units.push(Unit::new(list::STORE_IF, 0, free[0], free[2], line).code());
    }
    List { once, units }
}

#[test]
fn random_lists() {
    let (mut both, mut r) = (Both::new(), Random(7));
    let noise: Vec<u8> = (0..SIZE).map(|_| r.next() as u8).collect();
    let mut errors = 0;
    for n in 0..1500 {
        both.put(PICTURE, &noise[..0x10000]);
        let l = random(&mut r);
        both.put(LIST, &l.bytes());
        let values: Vec<u32> = (0..70).map(|_| r.number()).collect();
        let place = [r.below(40) as i32 - 5, r.below(5) as i32, r.below(30) as i32, r.below(4) as i32];
        // Two jobs with the same list
        both.job(JOB, if n % 3 == 0 { JOB + 0x800 } else { 0 }, LIST, place, &values);
        both.job(JOB + 0x800, 0, LIST, [3, 4, 5, 2], &values[1..]);
        // Now and then without the memory above some address
        let size = if n % 5 == 0 { PICTURE + r.below(0x10000) as usize } else { SIZE };
        let size = if n % 50 == 0 { r.below(0x5000) as usize } else { size };
        errors += (both.run(0, size, JOB, &format!("list {n}, {l:x?}, {place:?}, {size:#x}")) != 0) as u32;
    }
    assert!(errors > 5 && errors < 100, "{errors} errors");
}

#[test]
fn pictures() {
    let mut both = Both::new();
    let line = 200;
    let list = |both: &mut Both, name: &str| {
        let list = load(&file(&format!("pictures/{name}.muru")), compile).unwrap_or_else(|e| panic!("{e}"));
        both.put(LIST, &list.bytes());
        println!("{name}: {} units before the pixels and {} for them", list.once, list.units.len() - list.once);
    };
    // All before `PICTURE` is out of reach, and the addresses count from there but for the job and the list.
    let target = [PICTURE as u32, line as u32];
    list(&mut both, "fill");
    both.job(JOB, 0, LIST, [3, 2, 11, 5], &[target[0], target[1], 0x123456]);
    assert_eq!(both.run(0, SIZE, JOB, "fill"), 0);
    let inside = |x, y| (3..14).contains(&x) && (2..7).contains(&y);
    for (x, y) in (0..50).flat_map(|x| (0..10).map(move |y| (x, y))) {
        assert_eq!(both.pixel(x, y, line), if inside(x, y) { 0x123456 } else { 0 }, "{x}, {y}");
    }

    list(&mut both, "copy");
    both.job(JOB, 0, LIST, [20, 3, 4, 4], &[target[0], target[1], target[0] - 17 * 4, target[1]]);
    both.run(0, SIZE, JOB, "copy");
    assert_eq!([both.pixel(20, 3, line), both.pixel(23, 6, line), both.pixel(24, 3, line)], [0x123456, 0x123456, 0]);

    list(&mut both, "plasma");
    let before = both.circuit.ticks;
    both.job(JOB, 0, LIST, [0, 0, 50, 40], &[target[0], target[1], 1.5f32.to_bits()]);
    both.run(0, SIZE, JOB, "plasma");
    println!("{} ticks for 50 by 40 pixels", both.circuit.ticks - before);

    // A part of the picture with a ball and the floor
    list(&mut both, "spheres");
    let up = target[0].wrapping_sub(200 * line as u32 + 100 * 4);
    both.job(JOB, 0, LIST, [100, 200, 50, 40], &[up, target[1], 1.5f32.to_bits()]);
    both.run(0, SIZE, JOB, "spheres");

    list(&mut both, "triangle");
    let depths = PICTURE + 0x8000;
    both.put(depths, &[1000f32.to_le_bytes(); 50 * 40].concat());
    let corner = |x: f32, y: f32, z: f32, c: [f32; 3]| [x, y, z, c[0], c[1], c[2]].map(f32::to_bits);
    let near = [corner(5.0, 5.0, 1.0, [255.0, 0.0, 0.0]), corner(45.0, 8.0, 1.0, [0.0, 255.0, 0.0])];
    let near = [&near[0][..], &near[1], &corner(20.0, 35.0, 9.0, [0.0, 0.0, 255.0])].concat();
    let far = [corner(0.0, 0.0, 5.0, [255.0; 3]), corner(49.0, 0.0, 5.0, [255.0; 3])];
    let far = [&far[0][..], &far[1], &corner(20.0, 40.0, 5.0, [255.0; 3])].concat();
    let start = [target[0], target[1], depths as u32];
    both.job(JOB, JOB + 0x100, LIST, [0, 0, 50, 40], &[&start[..], &near].concat());
    both.job(JOB + 0x100, 0, LIST, [0, 0, 50, 40], &[&start[..], &far].concat());
    both.run(0, SIZE, JOB, "triangle");
    // The first is in front at its upper side, and behind at its lowest corner.
    assert_ne!(both.pixel(20, 10, line), 0xffffff);
    assert_eq!(both.pixel(20, 33, line), 0xffffff);
}
