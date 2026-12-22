//! The operations of `hardware/graphics`, and what each of them gives.
//!
//! A list is made of units of 32 bits. The lowest 8 bits of a unit are the operation, and then come 6 bits each for
//! the register that it changes and those that it uses, `a`, `b` and `c`.

/// `to` = the next unit
pub const CONST: u8 = 1;
/// `to` = the memory at `a`, and 4 bytes further for each one in `b` and `c`, which are one number here
pub const LOAD: u8 = 2;
/// The memory at `a` = `b`, if `c` isn't 0
pub const STORE_IF: u8 = 3;
/// The memory at `a` = `b`
pub const STORE: u8 = 4;
/// `to` = `a` if `c` isn't 0, otherwise `b`
pub const CHOOSE: u8 = 5;
pub const ADD: u8 = 8;
pub const SUB: u8 = 9;
pub const MUL: u8 = 10;
pub const AND: u8 = 11;
pub const OR: u8 = 12;
pub const XOR: u8 = 13;
pub const SHL: u8 = 14;
pub const SHR_S: u8 = 15;
pub const SHR_U: u8 = 16;
pub const EQ: u8 = 17;
pub const NE: u8 = 18;
pub const LT_S: u8 = 19;
pub const LT_U: u8 = 20;
pub const LE_S: u8 = 21;
pub const LE_U: u8 = 22;
pub const CLZ: u8 = 23;
pub const CTZ: u8 = 24;
pub const POPCNT: u8 = 25;
pub const EQZ: u8 = 26;
pub const F_ADD: u8 = 32;
pub const F_SUB: u8 = 33;
pub const F_MUL: u8 = 34;
pub const F_MIN: u8 = 35;
pub const F_MAX: u8 = 36;
pub const F_EQ: u8 = 37;
pub const F_NE: u8 = 38;
pub const F_LT: u8 = 39;
pub const F_LE: u8 = 40;
pub const FLOOR: u8 = 41;
pub const CEIL: u8 = 42;
pub const TRUNC: u8 = 43;
pub const NEAREST: u8 = 44;
pub const TO_INT: u8 = 45;
pub const FROM_INT: u8 = 46;
pub const F_DIV: u8 = 47;
pub const SQRT: u8 = 48;

/// The operations from 8 on, with a name to show
pub const NAMES: &[(u8, &str)] = &[
    (ADD, "add"),
    (SUB, "sub"),
    (MUL, "mul"),
    (AND, "and"),
    (OR, "or"),
    (XOR, "xor"),
    (SHL, "shl"),
    (SHR_S, "shr_s"),
    (SHR_U, "shr_u"),
    (EQ, "eq"),
    (NE, "ne"),
    (LT_S, "lt_s"),
    (LT_U, "lt_u"),
    (LE_S, "le_s"),
    (LE_U, "le_u"),
    (CLZ, "clz"),
    (CTZ, "ctz"),
    (POPCNT, "popcnt"),
    (EQZ, "eqz"),
    (F_ADD, "f_add"),
    (F_SUB, "f_sub"),
    (F_MUL, "f_mul"),
    (F_MIN, "f_min"),
    (F_MAX, "f_max"),
    (F_EQ, "f_eq"),
    (F_NE, "f_ne"),
    (F_LT, "f_lt"),
    (F_LE, "f_le"),
    (FLOOR, "floor"),
    (CEIL, "ceil"),
    (TRUNC, "trunc"),
    (NEAREST, "nearest"),
    (TO_INT, "to_int"),
    (FROM_INT, "from_int"),
    (F_DIV, "f_div"),
    (SQRT, "sqrt"),
];

/// Whether an operation from 8 on uses `b`
pub fn has_two(op: u8) -> bool {
    !matches!(op, CLZ..=EQZ | FLOOR..=FROM_INT | SQRT)
}

/// How many registers each lane has
pub const REGISTERS: usize = 64;
/// How many units a list can have
pub const MOST: usize = 1024;
/// How many pixels are done together
pub const LANES: usize = 8;

/// A unit, taken apart
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Unit {
    pub op: u8,
    pub to: u8,
    pub a: u8,
    pub b: u8,
    pub c: u8,
}

impl Unit {
    pub fn new(op: u8, to: u8, a: u8, b: u8, c: u8) -> Unit {
        Unit { op, to, a, b, c }
    }

    pub fn code(self) -> u32 {
        self.op as u32 | (self.to as u32) << 8 | (self.a as u32) << 14 | (self.b as u32) << 20 | (self.c as u32) << 26
    }

    pub fn from(code: u32) -> Unit {
        let part = |by: u32| (code >> by & 63) as u8;
        Unit { op: code as u8 & 63, to: part(8), a: part(14), b: part(20), c: part(26) }
    }

    /// How many bytes `LOAD` adds to the address
    pub fn offset(self) -> u32 {
        (self.b as u32 | (self.c as u32) << 6) * 4
    }

    /// Whether it changes `to`
    pub fn gives(self) -> bool {
        !matches!(self.op, STORE | STORE_IF)
    }
}

/// What an operation from 8 on gives. Numbers that no operation has give 0.
pub fn value(op: u8, a: u32, b: u32) -> u32 {
    let (x, y) = (f32::from_bits(a), f32::from_bits(b));
    let number = |v: f32| if v.is_nan() { 0x7fc0_0000 } else { v.to_bits() };
    let nan = x.is_nan() || y.is_nan();
    // -0 is less than 0 here.
    let less = x.total_cmp(&y).is_lt();
    match op {
        ADD => a.wrapping_add(b),
        SUB => a.wrapping_sub(b),
        MUL => a.wrapping_mul(b),
        AND => a & b,
        OR => a | b,
        XOR => a ^ b,
        SHL => a.wrapping_shl(b),
        SHR_S => (a as i32).wrapping_shr(b) as u32,
        SHR_U => a.wrapping_shr(b),
        EQ => (a == b) as u32,
        NE => (a != b) as u32,
        LT_S => ((a as i32) < b as i32) as u32,
        LT_U => (a < b) as u32,
        LE_S => (a as i32 <= b as i32) as u32,
        LE_U => (a <= b) as u32,
        CLZ => a.leading_zeros(),
        CTZ => a.trailing_zeros(),
        POPCNT => a.count_ones(),
        EQZ => (a == 0) as u32,
        F_ADD => number(x + y),
        F_SUB => number(x - y),
        F_MUL => number(x * y),
        F_MIN | F_MAX if nan => number(f32::NAN),
        F_MIN => {
            if less {
                a
            } else {
                b
            }
        }
        F_MAX => {
            if less {
                b
            } else {
                a
            }
        }
        F_EQ => (x == y) as u32,
        F_NE => (x != y) as u32,
        F_LT => (x < y) as u32,
        F_LE => (x <= y) as u32,
        FLOOR => number(x.floor()),
        CEIL => number(x.ceil()),
        TRUNC => number(x.trunc()),
        NEAREST => number(x.round_ties_even()),
        TO_INT => x as i32 as u32,
        FROM_INT => (a as i32 as f32).to_bits(),
        F_DIV => number(x / y),
        SQRT => number(x.sqrt()),
        _ => 0,
    }
}
