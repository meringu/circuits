//! Numbers that the processor and the kernel agree on

/// Steps that aren't in WebAssembly, or not with this form. Numbers of steps are in the lower half of a unit.
pub mod step {
    /// The next step has its number in two units instead of in the upper half.
    pub const WIDE: u16 = 0x01;
    /// A branch that can go anywhere, and keep values
    pub const FAR: u16 = 0x02;
    pub const UNLESS: u16 = 0x04;
    pub const HOST: u16 = 0x05;
    pub const COPY: u16 = 0x06;
    pub const FILL: u16 = 0x07;
    pub const BR: u16 = 0x0c;
    pub const BR_IF: u16 = 0x0d;
    pub const BR_TABLE: u16 = 0x0e;
    pub const RETURN: u16 = 0x0f;
    pub const CALL: u16 = 0x10;
    pub const CALL_INDIRECT: u16 = 0x11;
    pub const RETURN_CALL: u16 = 0x12;
    pub const SELECT: u16 = 0x1b;
    pub const GET: u16 = 0x20;
    pub const SET: u16 = 0x21;
    pub const TEE: u16 = 0x22;
    pub const GLOBAL_GET: u16 = 0x23;
    pub const GLOBAL_SET: u16 = 0x24;
    pub const CONST_I32: u16 = 0x41;
    pub const CONST_I64: u16 = 0x42;
    /// 32 bits in two units
    pub const CONST_32: u16 = 0x43;
    /// 64 bits in four units
    pub const CONST_64: u16 = 0x44;
}

/// Where the number of results is in the number of a type
pub const RESULTS: u32 = 12;
/// The unit before the code of a function has this and the number of its results.
pub const HEADER: u16 = 0x8000;

/// What a program calls the kernel for besides its imports, which have the lower numbers. Steps with floating-point numbers are `FLOAT` and their
/// number in WebAssembly, and those that start with 0xfc are `FLOAT` and 0x100 and their second number.
pub mod help {
    pub const FLOAT: u16 = 0x4000;
    pub const GROW: u16 = 0x4040;
    pub const INIT: u16 = 0x4108;
    pub const DROP: u16 = 0x4109;
    /// The function has to be prepared, and then the program goes on two units before.
    pub const PREPARE: u16 = 0xffff;
    /// The function that the kernel called has returned.
    pub const END: u16 = 0xfffe;
}

/// Why a program stopped: the lower 8 bits of what `enter` gives. The rest is the number of the function for `HOST`, and
/// the place in the table for `EMPTY`.
pub mod cause {
    pub const INTERRUPT: u64 = 0;
    pub const HOST: u64 = 1;
    pub const UNREACHABLE: u64 = 2;
    pub const DIVIDE: u64 = 3;
    pub const OVERFLOW: u64 = 4;
    pub const MEMORY: u64 = 5;
    pub const TABLE: u64 = 6;
    pub const EMPTY: u64 = 7;
    pub const TYPE: u64 = 8;
    /// The kernel can move the stack to a larger place, and let the program do the call again.
    pub const STACK: u64 = 9;
}

/// The message for a cause, with the words of the WebAssembly specification
pub fn message(cause: u64) -> &'static str {
    match cause & 0xff {
        cause::UNREACHABLE => "unreachable",
        cause::DIVIDE => "integer divide by zero",
        cause::OVERFLOW => "integer overflow",
        cause::MEMORY => "out of bounds memory access",
        cause::TABLE => "undefined element",
        cause::EMPTY => "uninitialized element",
        cause::TYPE => "indirect call type mismatch",
        cause::STACK => "call stack exhausted",
        crate::float::NO_INTEGER => "invalid conversion to integer",
        _ => "unknown",
    }
}

/// The control registers for programs
pub mod register {
    pub const CODE: u16 = 0x7c0;
    pub const MEMORY: u16 = 0x7c1;
    /// The size of the memory, in bytes
    pub const SIZE: u16 = 0x7c2;
    pub const STACK: u16 = 0x7c3;
    /// How many items the stack can have. There has to be room for 1024 more.
    pub const MOST: u16 = 0x7c4;
    pub const GLOBALS: u16 = 0x7c5;
    pub const TABLE: u16 = 0x7c6;
    pub const ENTRIES: u16 = 0x7c7;
    pub const PC: u16 = 0x7c8;
    pub const FP: u16 = 0x7c9;
    pub const SP: u16 = 0x7ca;
    /// Writing it puts a value on the stack.
    pub const PUSH: u16 = 0x7cb;
    /// The first of 16 registers for the arguments of a call
    pub const ARGUMENTS: u16 = 0x7d0;
}
