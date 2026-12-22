//! Steps with floating-point numbers, which the processor leaves to the kernel. `step` is the number after
//! `help::FLOAT`, and the values are the bits.

use libm::{ceil, ceilf, floor, floorf, rint, rintf, sqrt, sqrtf, trunc, truncf};

/// The result, or why there is none (from `steps::cause`, where 10 is a number that is no integer)
pub fn work(step: u16, args: &[u64]) -> Result<u64, u64> {
    let a = args[0];
    let b = args.get(1).copied().unwrap_or(0);
    let (fa, fb) = (f32::from_bits(a as u32), f32::from_bits(b as u32));
    let (da, db) = (f64::from_bits(a), f64::from_bits(b));
    let bit = |on: bool| Ok(on as u64);
    let single = |f: f32| Ok(f.to_bits() as u64);
    let double = |f: f64| Ok(f.to_bits());
    /// Turns a number into an integer, if its whole part is between these two.
    fn whole(f: f64, above: f64, below: f64) -> Result<f64, u64> {
        match f {
            _ if f.is_nan() => Err(NO_INTEGER),
            _ if f > above && f < below => Ok(f),
            _ => Err(crate::steps::cause::OVERFLOW),
        }
    }
    const TWO_31: f64 = 2147483648.0;
    const TWO_32: f64 = 4294967296.0;
    const TWO_63: f64 = 9223372036854775808.0;
    const TWO_64: f64 = 18446744073709551616.0;
    // The number just below -2^63, for which there is no fraction left
    const BELOW_63: f64 = -9223372036854777856.0;
    match step {
        0x5b => bit(fa == fb),
        0x5c => bit(fa != fb),
        0x5d => bit(fa < fb),
        0x5e => bit(fa > fb),
        0x5f => bit(fa <= fb),
        0x60 => bit(fa >= fb),
        0x61 => bit(da == db),
        0x62 => bit(da != db),
        0x63 => bit(da < db),
        0x64 => bit(da > db),
        0x65 => bit(da <= db),
        0x66 => bit(da >= db),
        0x8b => Ok(a & 0x7fff_ffff),
        0x8c => Ok(a ^ 0x8000_0000),
        0x8d => single(quiet(fa, ceilf)),
        0x8e => single(quiet(fa, floorf)),
        0x8f => single(quiet(fa, truncf)),
        0x90 => single(quiet(fa, rintf)),
        0x91 => single(sqrtf(fa)),
        0x92 => single(fa + fb),
        0x93 => single(fa - fb),
        0x94 => single(fa * fb),
        0x95 => single(fa / fb),
        0x96 | 0x97 if fa.is_nan() || fb.is_nan() => single(fa + fb),
        // With the same number twice, only the signs of two zeros can be different.
        0x96 => single(if fa == fb {
            f32::from_bits((a | b) as u32)
        } else if fa < fb {
            fa
        } else {
            fb
        }),
        0x97 => single(if fa == fb {
            f32::from_bits((a & b) as u32)
        } else if fa > fb {
            fa
        } else {
            fb
        }),
        0x98 => Ok(a & 0x7fff_ffff | b & 0x8000_0000),
        0x99 => Ok(a & !(1 << 63)),
        0x9a => Ok(a ^ 1 << 63),
        0x9b => double(quiet_64(da, ceil)),
        0x9c => double(quiet_64(da, floor)),
        0x9d => double(quiet_64(da, trunc)),
        0x9e => double(quiet_64(da, rint)),
        0x9f => double(sqrt(da)),
        0xa0 => double(da + db),
        0xa1 => double(da - db),
        0xa2 => double(da * db),
        0xa3 => double(da / db),
        0xa4 | 0xa5 if da.is_nan() || db.is_nan() => double(da + db),
        0xa4 => double(if da == db {
            f64::from_bits(a | b)
        } else if da < db {
            da
        } else {
            db
        }),
        0xa5 => double(if da == db {
            f64::from_bits(a & b)
        } else if da > db {
            da
        } else {
            db
        }),
        0xa6 => Ok(a & !(1 << 63) | b & 1 << 63),
        0xa8 => Ok(whole(fa as f64, -TWO_31 - 1.0, TWO_31)? as i32 as u32 as u64),
        0xa9 => Ok(whole(fa as f64, -1.0, TWO_32)? as u32 as u64),
        0xaa => Ok(whole(da, -TWO_31 - 1.0, TWO_31)? as i32 as u32 as u64),
        0xab => Ok(whole(da, -1.0, TWO_32)? as u32 as u64),
        0xae => Ok(whole(fa as f64, BELOW_63, TWO_63)? as i64 as u64),
        0xaf => Ok(whole(fa as f64, -1.0, TWO_64)? as u64),
        0xb0 => Ok(whole(da, BELOW_63, TWO_63)? as i64 as u64),
        0xb1 => Ok(whole(da, -1.0, TWO_64)? as u64),
        0xb2 => single(a as i32 as f32),
        0xb3 => single(a as u32 as f32),
        0xb4 => single(a as i64 as f32),
        0xb5 => single(a as f32),
        0xb6 => single(da as f32),
        0xb7 => double(a as i32 as f64),
        0xb8 => double(a as u32 as f64),
        0xb9 => double(a as i64 as f64),
        0xba => double(a as f64),
        0xbb => double(fa as f64),
        0x100 => Ok(fa as i32 as u32 as u64),
        0x101 => Ok(fa as u32 as u64),
        0x102 => Ok(da as i32 as u32 as u64),
        0x103 => Ok(da as u32 as u64),
        0x104 => Ok(fa as i64 as u64),
        0x105 => Ok(fa as u64),
        0x106 => Ok(da as i64 as u64),
        0x107 => Ok(da as u64),
        _ => Err(crate::steps::cause::UNREACHABLE),
    }
}

/// A cause that only `work` gives
pub const NO_INTEGER: u64 = 10;

/// These have to give a quiet NaN for one that isn't.
fn quiet(f: f32, work: fn(f32) -> f32) -> f32 {
    if f.is_nan() { f + f } else { work(f) }
}

fn quiet_64(f: f64, work: fn(f64) -> f64) -> f64 {
    if f.is_nan() { f + f } else { work(f) }
}
