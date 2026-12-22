//! The graphics processor and the screen of the fast version. A job that the kernel starts goes on for a while at once, and then a
//! part of it each time that `work` is called.

use super::engine::Engine;
use crate::graphics::compile::List;
use crate::graphics::list::{LANES, MOST};
use crate::machine::{RAM, RAM_SIZE, Request};

/// How many operations for 8 pixels are done before the processor goes on
const SHARE: u64 = 4_000_000;

/// The addresses of its registers, as in `hardware/computer.muru`
pub const SCREEN: u64 = 0x1100_0000;
pub const GRAPHICS: u64 = 0x1100_1000;

/// Why it stopped, as in `hardware/graphics/core.muru`
const OUTSIDE: u64 = 1;
const BAD_LIST: u64 = 2;

struct Draw {
    /// The number of the module in the engine
    module: usize,
    values: u32,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    /// The line that comes next
    row: u32,
    cost: u64,
}

#[derive(Default)]
pub(super) struct Graphics {
    from: u64,
    size: u64,
    /// The job that comes next, or 0
    job: u32,
    now: Option<Draw>,
    error: u64,
    /// The place of the last list in this chain of jobs, its module and how much it does for 8 pixels
    known: Option<(u32, usize, u64)>,
}

impl Graphics {
    pub fn busy(&self) -> bool {
        self.job != 0 || self.now.is_some()
    }

    pub fn tell(&self, place: u64) -> u64 {
        match place {
            0 => self.from,
            8 => self.size,
            16 => self.busy() as u64,
            24 => self.error,
            _ => 0,
        }
    }

    pub fn set(&mut self, place: u64, value: u64, engine: &mut Engine) {
        match place {
            0 => self.from = value & 0xffff_ffff,
            8 => self.size = value & 0xffff_ffff,
            16 => {
                (self.job, self.now, self.error, self.known) = (value as u32 & !7, None, 0, None);
                self.work(engine);
            }
            _ => {}
        }
    }

    /// Two numbers next to each other in the memory of the job. There are only zeros outside of the computer's memory.
    fn pair(&self, engine: &mut Engine, at: u32) -> Result<(u32, u32), u64> {
        if at as u64 + 8 > self.size {
            return Err(OUTSIDE);
        }
        let at = (self.from + at as u64).wrapping_sub(RAM) & !7;
        let ram = engine.ram();
        let get = |at: usize| ram.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
        Ok(if at < RAM_SIZE { (get(at as usize), get(at as usize + 4)) } else { (0, 0) })
    }

    /// Reads the next job.
    fn begin(&mut self, engine: &mut Engine) -> Result<(), u64> {
        let job = std::mem::take(&mut self.job);
        let (next, place) = self.pair(engine, job)?;
        let (x, y) = self.pair(engine, job.wrapping_add(8))?;
        let (width, height) = self.pair(engine, job.wrapping_add(16))?;
        let (place, width, height) = (place & !7, width & 0xffff, height & 0xffff);
        if width > 0 && height > 0 {
            if self.known.is_none_or(|k| k.0 != place) {
                let (once, count) = self.pair(engine, place)?;
                if once >= count || count as usize > MOST {
                    return Err(BAD_LIST);
                }
                let mut units = vec![];
                for at in (0..count).step_by(2) {
                    let (a, b) = self.pair(engine, place.wrapping_add(8 + at * 4))?;
                    units.extend([a, b]);
                }
                units.truncate(count as usize);
                let module = engine.picture(List { once: once as usize, units });
                self.known = Some((place, module, count as u64));
            }
            let (_, module, cost) = self.known.expect("it was just set");
            let values = job.wrapping_add(24);
            self.now = Some(Draw { module, values, x: x as i32, y: y as i32, width, height, row: 0, cost });
        }
        self.job = next & !7;
        Ok(())
    }

    pub fn work(&mut self, engine: &mut Engine) {
        // A job that draws nothing takes some time too, so that jobs in a circle don't stop everything.
        let mut left = SHARE;
        while left > 0 && self.busy() {
            let Some(d) = &mut self.now else {
                left = left.saturating_sub(100);
                if let Err(why) = self.begin(engine) {
                    (self.job, self.now, self.error) = (0, None, why);
                }
                continue;
            };
            let line = d.width.div_ceil(LANES as u32) as u64 * d.cost;
            let lines = (left / line).clamp(1, (d.height - d.row) as u64) as u32;
            left = left.saturating_sub(lines as u64 * line);
            // The addresses that are in the memory of the computer and below `size`
            let low = RAM.saturating_sub(self.from);
            let high = self.size.min((RAM + RAM_SIZE).saturating_sub(self.from));
            let span = (high.saturating_sub(low) & !3) as i32;
            let shift = self.from.wrapping_sub(RAM) as i32;
            let rows = (d.row as i32, (d.row + lines) as i32);
            engine.draw(d.module, (shift, low as i32, span, d.values as i32, d.x, d.y, d.width as i32, rows.0, rows.1));
            d.row += lines;
            if d.row == d.height {
                self.now = None;
            }
        }
    }
}

/// The screen: 640 by 480 pixels of 4 bytes, blue first
#[derive(Default)]
pub struct Screen {
    /// Whether there is one
    pub plugged: bool,
    pub from: u64,
}

pub const WIDTH: usize = 640;
pub const HEIGHT: usize = 480;
/// 60 pictures in a second, in steps of the clock
const PICTURE: u64 = 10_000_000 / 60;

impl Screen {
    pub fn tell(&self, place: u64, time: u64) -> u64 {
        match place {
            0 if self.plugged => WIDTH as u64 | (HEIGHT as u64) << 32,
            8 => self.from,
            16 => time / PICTURE,
            _ => 0,
        }
    }

    pub fn set(&mut self, place: u64, value: u64) {
        if place == 8 {
            self.from = value & 0xffff_fff8;
        }
    }
}

impl super::Quick {
    /// What the graphics processor or the screen answers. `set` writes 8 bytes; a write of fewer keeps the others.
    pub fn module(&mut self, r: Request) -> u64 {
        let (graphics, place, time) = (r.address & 0xf000 != 0, r.address & 0x18, self.now());
        let old = if graphics { self.graphics.tell(place) } else { self.screen.tell(place, time) };
        if r.write {
            let bits = (0..8).filter(|i| r.mask >> i & 1 == 1).fold(0, |bits, i| bits | 0xff << (i * 8));
            let new = old & !bits | r.data & bits;
            if graphics { self.graphics.set(place, new, &mut self.engine) } else { self.screen.set(place, new) }
        }
        old
    }

    /// Lets the graphics processor go on, if it has something to do.
    pub fn draw(&mut self) {
        if self.graphics.busy() {
            self.graphics.work(&mut self.engine);
        }
    }
}
