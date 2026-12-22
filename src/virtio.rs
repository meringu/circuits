//! Devices of virtio 1.2, with their registers in memory: a disk, a network card and random numbers. They read and write
//! the memory of the computer between two ticks. They have no interrupts: a program looks whether something is done.

use crate::machine::{RAM, RAM_SIZE};
use crate::network::Network;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// How many bytes of addresses a device has
pub const STEP: u64 = 0x1000;

/// The most parts that a queue can have
const LONGEST: u32 = 256;
const SECTOR: u64 = 512;

/// The feature that says virtio 1.0 or later
const MODERN: u64 = 1 << 32;

/// What makes one kind of device different from another
trait Kind {
    fn number(&self) -> u32;
    fn features(&self) -> u64 {
        0
    }
    fn queues(&self) -> usize {
        1
    }
    /// The registers that only this kind has
    fn about(&self) -> [u8; 8] {
        [0; 8]
    }
    /// Does a request with the bytes `sent`, and gives at most `room` bytes for it. `None` if it has to wait.
    fn answer(&mut self, queue: usize, sent: &[u8], room: usize) -> Option<Vec<u8>>;
    /// Does what doesn't come from a request.
    fn poll(&mut self) {}
}

#[derive(Clone, Copy, Default)]
struct Queue {
    size: u32,
    ready: bool,
    /// Where its parts, the requests and the answers are
    places: [u64; 3],
    /// How many requests are done
    done: u16,
}

pub struct Device {
    kind: Box<dyn Kind>,
    status: u32,
    offered_part: u32,
    wanted_part: u32,
    wanted: u64,
    chosen: usize,
    queues: Vec<Queue>,
    interrupt: u32,
}

impl Device {
    fn new(kind: impl Kind + 'static) -> Device {
        let queues = vec![Queue::default(); kind.queues()];
        let kind = Box::new(kind);
        Device { kind, status: 0, offered_part: 0, wanted_part: 0, wanted: 0, chosen: 0, queues, interrupt: 0 }
    }

    /// A disk whose contents are a file. No other program that locks it can use it meanwhile.
    pub fn disk(path: &Path) -> Result<Device, String> {
        let open = || {
            let file = File::options().read(true).write(true).open(path)?;
            file.try_lock()?;
            let sectors = file.metadata()?.len() / SECTOR;
            Ok(Disk { file, sectors })
        };
        open().map(Device::new).map_err(|e: std::io::Error| format!("{}: {e}", path.display()))
    }

    pub fn card(network: Network) -> Device {
        Device::new(Card(network))
    }

    pub fn random() -> Result<Device, String> {
        let from = "/dev/urandom";
        File::open(from).map(|file| Device::new(Random(file))).map_err(|e| format!("{from}: {e}"))
    }

    /// The 8 bytes at `at`, a multiple of 8
    pub fn read(&self, at: u64) -> u64 {
        self.register(at) as u64 | (self.register(at + 4) as u64) << 32
    }

    /// Writes the halves of `data` that `mask` names. Its bits are for one byte each.
    pub fn write(&mut self, at: u64, data: u64, mask: u8, ram: &mut [u8]) {
        for (at, data, mask) in [(at, data as u32, mask & 15), (at + 4, (data >> 32) as u32, mask >> 4)] {
            if mask == 15 {
                self.set(at, data, ram);
            }
        }
    }

    fn features(&self) -> u64 {
        self.kind.features() | MODERN
    }

    fn register(&self, at: u64) -> u32 {
        let queue = self.queues.get(self.chosen);
        match at {
            0x00 => u32::from_le_bytes(*b"virt"),
            0x04 => 2,
            0x08 => self.kind.number(),
            0x10 if self.offered_part < 2 => (self.features() >> (32 * self.offered_part)) as u32,
            0x34 if queue.is_some() => LONGEST,
            0x44 => queue.is_some_and(|q| q.ready) as u32,
            0x60 => self.interrupt,
            0x70 => self.status,
            0x100 | 0x104 => {
                let from = at as usize - 0x100;
                u32::from_le_bytes(self.kind.about()[from..from + 4].try_into().unwrap())
            }
            _ => 0,
        }
    }

    fn set(&mut self, at: u64, value: u32, ram: &mut [u8]) {
        match at {
            0x14 => self.offered_part = value,
            0x20 if self.wanted_part < 2 => {
                let shift = 32 * self.wanted_part;
                self.wanted = self.wanted & !(0xffff_ffff << shift) | (value as u64) << shift;
            }
            0x24 => self.wanted_part = value,
            0x30 => self.chosen = value as usize,
            0x50 => self.work(value as usize, ram),
            0x64 => self.interrupt &= !value,
            0x70 => self.set_status(value),
            _ => {
                let Some(queue) = self.queues.get_mut(self.chosen) else { return };
                match at {
                    0x38 => queue.size = value,
                    0x44 => queue.ready = value & 1 != 0,
                    0x80 | 0x84 | 0x90 | 0x94 | 0xa0 | 0xa4 => {
                        let (place, shift) = (&mut queue.places[(at as usize - 0x80) >> 4], (at & 4) * 8);
                        *place = *place & !(0xffff_ffff << shift) | (value as u64) << shift;
                    }
                    _ => {}
                }
            }
        }
    }

    fn set_status(&mut self, status: u32) {
        const AGREED: u32 = 8;
        if status == 0 {
            (self.status, self.wanted, self.interrupt) = (0, 0, 0);
            self.queues.fill(Queue::default());
            return;
        }
        let fine = self.wanted & !self.features() == 0 && self.wanted & MODERN != 0;
        self.status = if fine { status } else { status & !AGREED };
    }

    /// Does what waited for the world outside.
    pub fn poll(&mut self, ram: &mut [u8]) {
        self.kind.poll();
        (0..self.queues.len()).for_each(|q| self.work(q, ram));
    }

    /// Does the requests of a queue.
    fn work(&mut self, number: usize, ram: &mut [u8]) {
        const RUNNING: u32 = 4;
        const BROKEN: u32 = 64;
        if self.status & (RUNNING | BROKEN) != RUNNING {
            return;
        }
        let Some(queue) = self.queues.get_mut(number).filter(|q| q.ready) else { return };
        match serve(&mut *self.kind, number, queue, &mut Ram(ram)) {
            Some(false) => {}
            Some(true) => self.interrupt |= 1,
            None => self.status |= BROKEN,
        }
    }
}

/// Says whether a request was done. `None` if the queue makes no sense.
fn serve(kind: &mut dyn Kind, number: usize, queue: &mut Queue, ram: &mut Ram) -> Option<bool> {
    const NEXT: u64 = 1;
    const FOR_DEVICE: u64 = 2;
    if !queue.size.is_power_of_two() || queue.size > LONGEST {
        return None;
    }
    let (size, [parts, requests, answers]) = (queue.size as u64, queue.places);
    let before = queue.done;
    while ram.number(requests, 2, 2)? as u16 != queue.done {
        let turn = queue.done as u64 % size;
        let first = ram.number(requests, 4 + turn * 2, 2)?;
        let (mut sent, mut rooms, mut room) = (vec![], vec![], 0);
        let mut next = Some(first);
        for _ in 0..size {
            let Some(part) = next else { break };
            if part >= size {
                return None;
            }
            let at = part * 16;
            let (address, len) = (ram.number(parts, at, 8)?, ram.number(parts, at + 8, 4)?);
            let flags = ram.number(parts, at + 12, 2)?;
            let bytes = ram.part(address, len)?;
            if flags & FOR_DEVICE != 0 {
                rooms.push((address, len as usize));
                room += len as usize;
            } else {
                sent.extend_from_slice(bytes);
            }
            next = if flags & NEXT != 0 { Some(ram.number(parts, at + 14, 2)?) } else { None };
        }
        // More parts than there are go in a circle.
        if next.is_some() || room.max(sent.len()) as u64 > RAM_SIZE {
            return None;
        }
        let Some(answer) = kind.answer(number, &sent, room) else { break };
        let mut left = &answer[..answer.len().min(room)];
        for (address, len) in rooms {
            let (now, later) = left.split_at(len.min(left.len()));
            ram.part(address, now.len() as u64)?.copy_from_slice(now);
            left = later;
        }
        ram.put(answers, 4 + turn * 8, first as u32)?;
        ram.put(answers, 8 + turn * 8, answer.len().min(room) as u32)?;
        queue.done = queue.done.wrapping_add(1);
        ram.part(answers.checked_add(2)?, 2)?.copy_from_slice(&queue.done.to_le_bytes());
    }
    Some(queue.done != before)
}

/// The memory of the computer, by its addresses. `None` where there is no memory.
struct Ram<'a>(&'a mut [u8]);

impl Ram<'_> {
    fn part(&mut self, address: u64, len: u64) -> Option<&mut [u8]> {
        let from = address.checked_sub(RAM)?;
        self.0.get_mut(from as usize..from.checked_add(len)? as usize)
    }

    fn number(&mut self, place: u64, at: u64, len: u64) -> Option<u64> {
        Some(self.part(place.checked_add(at)?, len)?.iter().rev().fold(0, |v, b| v << 8 | *b as u64))
    }

    fn put(&mut self, place: u64, at: u64, value: u32) -> Option<()> {
        self.part(place.checked_add(at)?, 4)?.copy_from_slice(&value.to_le_bytes());
        Some(())
    }
}

struct Disk {
    file: File,
    sectors: u64,
}

impl Disk {
    /// Does what the 16 bytes of `order` say, with the bytes to write, or room for those to read.
    fn request(&mut self, order: &[u8], write: &[u8], read: &mut [u8]) -> std::io::Result<()> {
        let wrong = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
        let kind = order[0..4].try_into().map(u32::from_le_bytes).unwrap();
        let sector = order[8..16].try_into().map(u64::from_le_bytes).unwrap();
        if kind == 4 {
            return self.file.sync_data();
        }
        let len = write.len().max(read.len()) as u64;
        let end = sector.checked_add(len / SECTOR).ok_or_else(wrong)?;
        if !len.is_multiple_of(SECTOR) || end > self.sectors {
            return Err(wrong());
        }
        self.file.seek(SeekFrom::Start(sector * SECTOR))?;
        if kind == 0 { self.file.read_exact(read) } else { self.file.write_all(write) }
    }
}

impl Kind for Disk {
    fn number(&self) -> u32 {
        2
    }

    /// Orders to put everything on the disk
    fn features(&self) -> u64 {
        1 << 9
    }

    fn about(&self) -> [u8; 8] {
        self.sectors.to_le_bytes()
    }

    /// The last byte of the answer says how it went.
    fn answer(&mut self, _: usize, sent: &[u8], room: usize) -> Option<Vec<u8>> {
        const FAILED: u8 = 1;
        const UNKNOWN: u8 = 2;
        let mut answer = vec![0; room];
        let (result, read) = answer.split_last_mut()?;
        *result = match sent.split_at_checked(16) {
            Some((order, write)) if matches!(order[..4], [0 | 1 | 4, 0, 0, 0]) => {
                if self.request(order, write, read).is_ok() { 0 } else { FAILED }
            }
            _ => UNKNOWN,
        };
        Some(answer)
    }
}

struct Card(Network);

/// Before each frame come 12 bytes about it.
const ABOUT: usize = 12;

impl Kind for Card {
    fn number(&self) -> u32 {
        1
    }

    /// It has an address.
    fn features(&self) -> u64 {
        1 << 5
    }

    fn queues(&self) -> usize {
        2
    }

    fn about(&self) -> [u8; 8] {
        // The address that QEMU gives its first card
        [0x52, 0x54, 0x00, 0x12, 0x34, 0x56, 0, 0]
    }

    fn answer(&mut self, queue: usize, sent: &[u8], _: usize) -> Option<Vec<u8>> {
        if queue == 1 {
            self.0.send(sent.get(ABOUT..).unwrap_or(&[]));
            return Some(vec![]);
        }
        let frame = self.0.receive()?;
        // The last two say that the frame is in one request.
        Some([&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0], &frame[..]].concat())
    }

    fn poll(&mut self) {
        self.0.poll();
    }
}

struct Random(File);

impl Kind for Random {
    fn number(&self) -> u32 {
        4
    }

    fn answer(&mut self, _: usize, _: &[u8], room: usize) -> Option<Vec<u8>> {
        let mut answer = vec![0; room.min(4096)];
        self.0.read_exact(&mut answer).ok()?;
        Some(answer)
    }
}
