//! What is around `hardware/computer.muru`: a program in its memory, and devices on its bus, at the addresses of QEMU's
//! `virt` machine.

use crate::fast::Fast;
use crate::net::Net;
use crate::virtio::{self, Device};
use std::collections::VecDeque;

pub const RAM: u64 = 0x8000_0000;
pub const RAM_SIZE: u64 = 256 << 20;

/// Where the virtio devices are, one after another. A program looks for 8.
const VIRTIO: u64 = 0x1000_1000;
const PLACES: usize = 8;

/// What the processor wants from a device. `mask` has a bit for each byte of the 8 from `address & !7` on.
#[derive(Debug, Clone, Copy)]
pub struct Request {
    pub write: bool,
    pub address: u64,
    pub data: u64,
    pub mask: u8,
}

pub struct Machine {
    fast: Fast,
    ram: usize,
    registers: Vec<String>,
    /// The places of the inputs and outputs that are used here
    ready: usize,
    answer: usize,
    pause: usize,
    asleep: usize,
    bus: [usize; 4],
    pub ticks: u64,
    /// What the serial port has sent
    pub sent: Vec<u8>,
    /// What it will receive
    pub keys: VecDeque<u8>,
    /// The program has turned the machine off, with this status.
    pub off: Option<u32>,
    devices: Vec<Device>,
}

impl Machine {
    pub fn new(net: &Net) -> Result<Machine, String> {
        let input =
            |n: &str| net.inputs.iter().position(|i| i.name == n).ok_or(format!("this computer has no input `{n}`"));
        let output =
            |n: &str| net.outputs.iter().position(|o| o.name == n).ok_or(format!("this computer has no output `{n}`"));
        let fast = Fast::new(net)?;
        let ram = net.memories.iter().position(|m| m.name == "ram").ok_or("this computer has no memory `ram`")?;
        Ok(Machine {
            ram: fast.places.memories[ram].0,
            fast,
            registers: net.state.iter().map(|r| r.name.clone()).collect(),
            ready: input("device.ready")?,
            answer: input("device.data")?,
            pause: output("pause")?,
            asleep: output("asleep")?,
            bus: [output("bus.write")?, output("bus.address")?, output("bus.data")?, output("bus.mask")?],
            ticks: 0,
            sent: vec![],
            keys: VecDeque::new(),
            off: None,
            devices: vec![],
        })
    }

    pub fn ram(&mut self) -> &mut [u8] {
        let from = self.ram;
        &mut self.fast.bytes()[from..from + RAM_SIZE as usize]
    }

    /// Puts a virtio device in the next free place.
    pub fn plug(&mut self, device: Device) -> Result<(), String> {
        if self.devices.len() == PLACES {
            return Err(format!("this computer has room for {PLACES} devices"));
        }
        self.devices.push(device);
        Ok(())
    }

    /// Whether the processor waited for an interrupt in the last tick
    pub fn asleep(&mut self) -> bool {
        self.fast.output(self.asleep) & 1 != 0
    }

    /// What a register of the circuit holds, by its name.
    pub fn register(&mut self, name: &str) -> Option<u64> {
        let i = self.registers.iter().position(|r| r == name)?;
        let at = self.fast.places.state + i * 8;
        Some(self.fast.get(at))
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

    /// Runs for so many ticks, or until the program turns the machine off. The network is looked at once, at the end.
    pub fn run(&mut self, ticks: u64) {
        let end = self.ticks + ticks;
        while self.ticks < end && self.off.is_none() {
            self.ticks += self.fast.run(end - self.ticks);
            if self.fast.output(self.pause) & 1 == 0 {
                continue;
            }
            let [write, address, data, mask] = self.bus.map(|o| self.fast.output(o));
            let answer = self.device(Request { write: write & 1 != 0, address, data, mask: mask as u8 });
            self.fast.input(self.ready, 1);
            self.fast.input(self.answer, answer);
            self.ticks += self.fast.run(1);
            self.fast.input(self.ready, 0);
        }
        let ram = &mut self.fast.bytes()[self.ram..][..RAM_SIZE as usize];
        self.devices.iter_mut().for_each(|d| d.poll(ram));
    }

    /// The answer to a read has the byte of `address & !7` lowest.
    fn device(&mut self, r: Request) -> u64 {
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
                let ram = &mut self.fast.bytes()[self.ram..][..RAM_SIZE as usize];
                device.write(at % virtio::STEP, r.data, r.mask, ram);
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
