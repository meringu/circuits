//! `hardware/board.muru` with a memory on its bus that takes a while for each answer, and not always as long. It has to do the same as
//! the other computer.
//!
//! `MURUOS=kernel.elf cargo test --release --test board -- --ignored --nocapture` starts MuruOS on it.

use circuits::graphics::compile::compile;
use circuits::machine::{Machine, RAM, Request};
use circuits::{fast::Fast, load, open, quick::Clock};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

fn file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
}

/// Numbers that look random, the same each time
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 16
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The names that are used in every tick
const IN: [&str; 11] = [
    "axi.ar_ready",
    "axi.r_valid",
    "axi.r_data",
    "pixels.ar_ready",
    "pixels.r_valid",
    "pixels.r_data",
    "axi.aw_ready",
    "axi.w_ready",
    "axi.b_valid",
    "device.ready",
    "device.data",
];
const OUT: [&str; 15] = [
    "axi.ar_valid",
    "axi.ar_addr",
    "pixels.ar_valid",
    "pixels.ar_addr",
    "axi.aw_valid",
    "axi.aw_addr",
    "axi.w_valid",
    "axi.w_data",
    "axi.w_strb",
    "bus.on",
    "screen.signal.down",
    "screen.signal.on",
    "screen.signal.blue",
    "screen.signal.green",
    "screen.signal.red",
];

/// The memory at the other end of the buses
struct Slave {
    ram: Vec<u8>,
    /// How many ticks an answer takes: at least the first, and up to the second more
    delay: (u64, u64),
    /// Whether it also makes pauses between words, and before it takes something
    pauses: bool,
    random: Random,
    /// For each of the two buses, the bursts that were asked for: the address, how many words are done, and when it goes on
    reads: [VecDeque<(usize, usize, u64)>; 2],
    /// Addresses and words that were taken, but not both of them yet
    places: VecDeque<usize>,
    words: VecDeque<(u64, u64)>,
    /// Writes, and when they are done
    writes: VecDeque<(usize, u64, u64, u64)>,
    /// What was offered in the last tick, but not taken
    offered: [Option<u64>; 4],
    bursts: [u64; 2],
}

impl Slave {
    fn takes(&mut self, one_in: u64) -> bool {
        !(self.pauses && self.random.below(one_in) == 0)
    }

    fn word(&self, bus: usize, now: u64) -> Option<u64> {
        self.reads[bus].front().filter(|r| r.2 <= now).map(|(at, n, _)| {
            let at = at + n * 8;
            u64::from_le_bytes(self.ram[at..at + 8].try_into().unwrap())
        })
    }
}

struct Board {
    fast: Fast,
    inputs: HashMap<String, usize>,
    outputs: HashMap<String, usize>,
    /// The places of `IN` and `OUT`
    places: ([usize; IN.len()], [usize; OUT.len()]),
    slave: Slave,
    ticks: u64,
    sent: Vec<u8>,
    keys: Vec<u8>,
    off: Option<u64>,
    /// When the device will answer the request
    device: Option<u64>,
    /// The picture that the screen gets
    picture: Vec<u8>,
    at: usize,
}

impl Board {
    fn new(delay: (u64, u64)) -> Board {
        let net = open(&file("hardware/board.muru")).unwrap_or_else(|e| panic!("{e}"));
        let slave = Slave {
            ram: vec![0; 256 << 20],
            delay,
            pauses: true,
            random: Random(0x9e37_79b9_7f4a_7c15),
            reads: Default::default(),
            places: VecDeque::new(),
            words: VecDeque::new(),
            writes: VecDeque::new(),
            offered: [None; 4],
            bursts: [0; 2],
        };
        let inputs: HashMap<String, usize> = net.inputs.iter().enumerate().map(|(n, i)| (i.name.clone(), n)).collect();
        let outputs: HashMap<String, usize> =
            net.outputs.iter().enumerate().map(|(n, o)| (o.name.clone(), n)).collect();
        Board {
            fast: Fast::new(&net).unwrap(),
            places: (IN.map(|n| inputs[n]), OUT.map(|n| outputs[n])),
            inputs,
            outputs,
            slave,
            ticks: 0,
            sent: vec![],
            keys: vec![],
            off: None,
            device: None,
            picture: vec![0; 640 * 480 * 4],
            at: 0,
        }
    }

    fn input(&mut self, name: &str, value: u64) {
        self.fast.input(self.inputs[name], value);
    }

    fn output(&mut self, name: &str) -> u64 {
        self.fast.output(self.outputs[name])
    }

    /// The inputs of a tick can't depend on its outputs, so each `ready` is decided before.
    fn tick(&mut self) {
        let now = self.ticks;
        let s = &mut self.slave;
        let ar_ready = [0, 1].map(|bus| s.reads[bus].len() < 8 && s.takes(3));
        let (aw_ready, w_ready) = (s.places.len() < 4 && s.takes(3), s.words.len() < 4 && s.takes(4));
        // The word is in the memory when the answer says so, not before.
        let done = s.writes.pop_front_if(|w| w.3 <= now);
        if let Some((at, data, mask, _)) = done {
            (0..8).filter(|i| mask >> i & 1 == 1).for_each(|i| s.ram[at + i] = data.to_le_bytes()[i]);
        }
        let words = [0, 1].map(|bus| s.word(bus, now));
        // The answer of a device
        let answers = self.device.is_some_and(|t| t <= now);
        let data = if answers { self.answer() } else { 0xbad };
        let values = [
            ar_ready[0] as u64,
            words[0].is_some() as u64,
            words[0].unwrap_or(0xdead_beef_dead_beef),
            ar_ready[1] as u64,
            words[1].is_some() as u64,
            words[1].unwrap_or(0xdead_beef_dead_beef),
            aw_ready as u64,
            w_ready as u64,
            done.is_some() as u64,
            answers as u64,
            data,
        ];
        self.places.0.iter().zip(values).for_each(|(at, v)| self.fast.input(*at, v));
        self.fast.run(1);

        let [ar, ar_addr, ar2, ar2_addr, aw, aw_addr, w, w_data, w_strb, bus, down, on, blue, green, red] =
            self.places.1.map(|at| self.fast.output(at));
        let s = &mut self.slave;
        // What is offered has to stay the same until it is taken.
        let offers =
            [(ar, ar_addr, ar_ready[0]), (ar2, ar2_addr, ar_ready[1]), (aw, aw_addr, aw_ready), (w, w_data, w_ready)];
        for (before, (valid, value, ready)) in s.offered.iter_mut().zip(offers) {
            assert!(before.is_none_or(|b| valid == 1 && value == b), "the bus changed in tick {now}");
            *before = (valid == 1 && !ready).then_some(value);
        }
        for bus in [0, 1] {
            if words[bus].is_some() {
                let next = now + if s.takes(8) { 1 } else { 4 };
                let read = s.reads[bus].front_mut().unwrap();
                (read.1, read.2) = (read.1 + 1, next);
                if read.1 == 16 {
                    s.reads[bus].pop_front();
                }
            }
            let (valid, at, ready) = offers[bus];
            if valid == 1 && ready {
                assert!(at % 128 == 0);
                s.bursts[bus] += 1;
                let when = now + 1 + s.delay.0 + s.random.below(s.delay.1 + 1);
                s.reads[bus].push_back((at as usize, 0, when));
            }
        }
        if aw == 1 && aw_ready {
            s.places.push_back(aw_addr as usize);
        }
        if w == 1 && w_ready {
            s.words.push_back((w_data, w_strb));
        }
        if !s.places.is_empty() && !s.words.is_empty() {
            let (at, (data, mask)) = (s.places.pop_front().unwrap(), s.words.pop_front().unwrap());
            s.writes.push_back((at, data, mask, now + 1 + s.delay.0));
        }
        if answers {
            self.device = None;
        } else if self.device.is_none() && bus == 1 {
            self.device = Some(now + 1 + s.random.below(20));
        }
        if down == 0 {
            self.at = 0;
        }
        if on == 1 {
            self.picture[self.at..self.at + 3].copy_from_slice(&[blue as u8, green as u8, red as u8]);
            self.at += 4;
        }
        self.ticks += 1;
    }

    fn answer(&mut self) -> u64 {
        let [write, address, data] = ["bus.write", "bus.address", "bus.data"].map(|n| self.output(n));
        match (write, address) {
            (1, 0x1000_0000) => self.sent.push(data as u8),
            (0, 0x1000_0000) => return self.keys.pop().unwrap_or(0) as u64,
            (0, 0x1000_0005) => return (0x60 | !self.keys.is_empty() as u64) << 40,
            (1, 0x10_0000) => self.off = Some(data & 0xffff),
            _ => {}
        }
        0
    }

    /// Reads or writes the memory as the program does that answers for the devices.
    fn door(&mut self, r: Request) -> u64 {
        for (name, value) in
            [("on", 1), ("write", r.write as u64), ("address", r.address), ("data", r.data), ("mask", r.mask as u64)]
        {
            self.input(&format!("door.{name}"), value);
        }
        for _ in 0..100_000 {
            self.tick();
            if self.output("door.ready") == 1 {
                let data = self.output("door.data");
                self.input("door.on", 0);
                return data;
            }
        }
        panic!("the door never answers");
    }

    fn read(&mut self, address: u64) -> u64 {
        self.door(Request { write: false, address, data: 0, mask: 0 })
    }
}

/// The parts of a program that belong into the memory, as the other computer loads them
fn loaded(elf: &[u8]) -> Vec<u8> {
    let mut machine = Machine::quick(Clock::Instructions);
    machine.load(elf).unwrap();
    machine.ram().to_vec()
}

#[test]
fn official_tests() {
    let mut passed = 0;
    let names =
        ["rv64ui-ld_st", "rv64ui-sb", "rv64ui-fence_i", "rv64ua-lrsc", "rv64ua-amoadd_d", "rv64um-div", "rv64uc-rvc"];
    for name in names {
        let elf = std::fs::read(file("tests/riscv").join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut board = Board::new((3, 30));
        board.slave.ram = loaded(&elf);
        let at = match name {
            "rv64uc-rvc" => 0x3000,
            "rv64ui-ld_st" => 0x2000,
            _ => 0x1000,
        };
        let mut result = 0;
        while result == 0 && board.ticks < 1_000_000 {
            (0..500).for_each(|_| board.tick());
            result = board.read(RAM + at) as u32;
        }
        assert_eq!(result, 1, "{name}");
        passed += 1;
    }
    assert_eq!(passed, names.len());
}

/// The program outside reads and writes while the processor, which has nothing to do, reads its code. The addresses are chosen so that
/// lines often need the place of another.
#[test]
fn door() {
    let mut board = Board::new((1, 12));
    // jal x0, 0
    board.slave.ram[..4].copy_from_slice(&0x6fu32.to_le_bytes());
    let mut random = Random(77);
    let mut expected: HashMap<u64, u64> = HashMap::new();
    for _ in 0..40_000 {
        let address = RAM + 0x1000 + random.below(6) * 0x1_0000 + random.below(40) * 128 + random.below(16) * 8;
        let old = expected.get(&address).copied().unwrap_or(0);
        if random.below(2) == 0 {
            assert_eq!(board.read(address), old, "{address:#x}");
        } else {
            let (data, mask) = (random.next() << 16 ^ random.next(), random.below(256) as u8);
            board.door(Request { write: true, address, data, mask });
            let bytes = (0..8).filter(|i| mask >> i & 1 == 1).fold(0, |b, i| b | 0xffu64 << (i * 8));
            expected.insert(address, old & !bytes | data & bytes);
        }
    }
    println!("{} ticks, {} lines read", board.ticks, board.slave.bursts[0]);
    assert!(board.slave.bursts[0] > 5000);
}

/// The graphics processor draws while the screen shows it. The same picture has to come out as in the other computer.
#[test]
fn screen() {
    for delay in std::env::var("DELAY").map_or(vec![10, 60], |d| d.split(' ').map(|d| d.parse().unwrap()).collect()) {
        let wrong = picture(delay);
        println!("an answer after {delay} to {} ticks: {wrong} wrong pixels", delay + 4);
        assert!(wrong == 0 || std::env::var("DELAY").is_ok());
    }
}

fn picture(delay: u64) -> usize {
    const LIST: usize = 0x1000;
    const JOB: usize = 0x2000;
    const PICTURE: usize = 0x10_0000;
    let list = load(&file("pictures/plasma.muru"), compile).unwrap_or_else(|e| panic!("{e}")).bytes();
    let job = [0, LIST as u32, 40, 30, 60, 20, PICTURE as u32, 640 * 4, 1f32.to_bits()];
    let job: Vec<u8> = job.iter().flat_map(|n| n.to_le_bytes()).collect();
    let mut quick = Machine::quick(Clock::Instructions);
    let mut board = Board::new((delay, 4));
    board.slave.pauses = false;
    board.input("plugged", 1);
    // Something in every line
    let mut random = Random(5);
    let noise: Vec<u8> = (0..640 * 480).flat_map(|_| (random.next() as u32 & 0xff_ffff).to_le_bytes()).collect();
    for ram in [quick.ram(), &mut board.slave.ram[..]] {
        for (at, bytes) in [(LIST, &list), (JOB, &job), (PICTURE, &noise)] {
            ram[at..at + bytes.len()].copy_from_slice(bytes);
        }
        ram[..4].copy_from_slice(&0x6fu32.to_le_bytes());
    }
    quick.draw(JOB as u32).unwrap();
    let expected = quick.ram()[PICTURE..][..640 * 480 * 4].to_vec();
    assert!(expected != noise);
    // The processor isn't needed for this, so the registers are set by a small program.
    let code = |to: u32, value: u32| [to << 12 | 5 << 7 | 0x37, value << 12 | 6 << 7 | 0x37];
    let mut program: Vec<u32> = vec![];
    let store = |at: u32| at >> 5 << 25 | 6 << 20 | 5 << 15 | 3 << 12 | (at & 31) << 7 | 0x23;
    for (page, at, value) in
        [(0x11000u32, 8, 0x80100u32), (0x11001, 0, 0x80000), (0x11001, 8, 0x10000), (0x11001, 16, 2)]
    {
        program.extend(code(page, value));
        program.push(store(at));
    }
    program.push(0x6f);
    let bytes: Vec<u8> = program.iter().flat_map(|c| c.to_le_bytes()).collect();
    board.slave.ram[..bytes.len()].copy_from_slice(&bytes);
    (0..800 * 525 * 3).for_each(|_| board.tick());
    board.picture.chunks(4).zip(expected.chunks(4)).filter(|(a, b)| a != b).count()
}

#[test]
#[ignore = "it needs MuruOS, whose place is in MURUOS"]
fn muruos() {
    let elf = std::fs::read(std::env::var("MURUOS").expect("MURUOS has to be set")).unwrap();
    for (delay, plugged) in [((0, 0), 0), ((12, 6), 0), ((12, 6), 1), ((40, 10), 1)] {
        let mut board = Board::new(delay);
        board.input("plugged", plugged);
        board.slave.pauses = false;
        board.slave.ram = loaded(&elf);
        let waits = |board: &mut Board, what: &str| {
            let from = (board.sent.len(), board.ticks, board.slave.bursts[0]);
            while !board.sent[from.0..].ends_with(b":~$ ") && !board.sent[from.0..].ends_with(b"\x1b[0m:~$ ") {
                board.tick();
                assert!(board.ticks - from.1 < 400_000_000, "{}", String::from_utf8_lossy(&board.sent));
            }
            println!(
                "{delay:?} {plugged} {what}: {} ticks, {} lines",
                board.ticks - from.1,
                board.slave.bursts[0] - from.2
            );
        };
        waits(&mut board, "to the prompt");
        board.keys = b"ls /bin\r".iter().rev().copied().collect();
        waits(&mut board, "ls /bin");
        board.keys = b"ls /bin\r".iter().rev().copied().collect();
        waits(&mut board, "ls /bin again");
    }
}
