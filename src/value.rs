//! What each WebAssembly instruction on whole numbers gives. Values are kept without a sign: an `i32` is below 2^32.

use murulang::wasm::{ValTy, op};

pub fn bits(ty: ValTy) -> u32 {
    if matches!(ty, ValTy::I32 | ValTy::F32) { 32 } else { 64 }
}

pub fn mask(bits: u32) -> u64 {
    if bits >= 64 { u64::MAX } else { (1 << bits) - 1 }
}

/// The part of the name after the dot, such as `shr_u`.
pub fn name(code: u16) -> &'static str {
    op::info(code).name.split_once('.').expect("every name has a dot").1
}

/// Whether a circuit can do it. Division isn't among them: it takes many ticks, so it has to be written as a circuit.
pub fn known(code: u16) -> bool {
    let info = op::info(code);
    let whole = |t| matches!(t, ValTy::I32 | ValTy::I64);
    whole(info.operand) && whole(info.result) && !name(code).starts_with("div") && !name(code).starts_with("rem")
}

/// `y` isn't used by instructions with one operand.
pub fn work(code: u16, x: u64, y: u64) -> u64 {
    let info = op::info(code);
    if info.operand == ValTy::F32 || info.result == ValTy::F32 {
        return crate::graphics::compile::work(code, x as u32, y as u32) as u64;
    }
    let w = bits(info.operand);
    let signed = |v: u64| if w == 32 { v as u32 as i32 as i64 } else { v as i64 };
    let (sx, sy) = (signed(x), signed(y));
    let by = (y % w as u64) as u32;
    let out = match name(code) {
        "eqz" => (x == 0) as u64,
        "eq" => (x == y) as u64,
        "ne" => (x != y) as u64,
        "lt_s" => (sx < sy) as u64,
        "lt_u" => (x < y) as u64,
        "gt_s" => (sx > sy) as u64,
        "gt_u" => (x > y) as u64,
        "le_s" => (sx <= sy) as u64,
        "le_u" => (x <= y) as u64,
        "ge_s" => (sx >= sy) as u64,
        "ge_u" => (x >= y) as u64,
        "clz" => (x.leading_zeros() - (64 - w)) as u64,
        "ctz" => x.trailing_zeros().min(w) as u64,
        "popcnt" => x.count_ones() as u64,
        "add" => x.wrapping_add(y),
        "sub" => x.wrapping_sub(y),
        "mul" => x.wrapping_mul(y),
        "and" => x & y,
        "or" => x | y,
        "xor" => x ^ y,
        "shl" => x << by,
        "shr_s" => (sx >> by) as u64,
        "shr_u" => x >> by,
        "rotl" if w == 32 => (x as u32).rotate_left(by) as u64,
        "rotl" => x.rotate_left(by),
        "rotr" if w == 32 => (x as u32).rotate_right(by) as u64,
        "rotr" => x.rotate_right(by),
        "wrap_i64" | "extend_i32_u" => x,
        "extend_i32_s" => sx as u64,
        other => unreachable!("{other} isn't for circuits"),
    };
    out & mask(bits(info.result))
}

/// A 1 in each byte, and in each byte the bit with its number
pub const EACH: u64 = 0x0101_0101_0101_0101;
pub const ONE_EACH: u64 = 0x8040_2010_0804_0201;

/// Eight bits for each bit
pub fn spread(mask: u8) -> u64 {
    (((((mask as u64 * EACH) & ONE_EACH) + EACH * 0x7f) >> 7) & EACH) * 255
}
