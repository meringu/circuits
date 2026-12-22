//! The few functions of WASI that a program needs to read its input and write

use crate::machine::Machine;
use crate::program::{Answer, Program};
use prepare::Module;
use std::io::{Read, Write};

const NAMES: &[&str] = &[
    "args_sizes_get",
    "args_get",
    "environ_sizes_get",
    "clock_time_get",
    "random_get",
    "fd_read",
    "fd_write",
    "proc_exit",
];
/// All others say that they aren't there.
const OTHERS: u16 = NAMES.len() as u16;
const NOSYS: u64 = 52;
const FAULT: u64 = 21;
const IO: u64 = 29;

fn put(memory: &mut [u8], at: u64, bytes: &[u8]) -> Option<()> {
    memory.get_mut(at as usize..at as usize + bytes.len())?.copy_from_slice(bytes);
    Some(())
}

fn word(memory: &[u8], at: u64) -> Option<u64> {
    let bytes = memory.get(at as usize..at as usize + 4)?;
    Some(u32::from_le_bytes(bytes.try_into().unwrap()) as u64)
}

/// Runs `_start`, and gives the status of the program.
pub fn start(machine: Machine, wasm: Vec<u8>, args: &[String]) -> Result<i32, String> {
    let find = |_: &str, name: &str| Some(NAMES.iter().position(|n| *n == name).map_or(OTHERS, |i| i as u16));
    let module = Module::new(wasm, &mut { find })?;
    let start = module.export("_start").ok_or("the program has no `_start`")?;
    let mut program = Program::new(machine, module)?;
    let mut status = None;
    let mut host = |n: u16, a: &[u64], memory: &mut [u8]| -> Answer {
        if NAMES.get(n as usize) == Some(&"proc_exit") {
            status = Some(a[0] as i32);
            return Err("the program ended".into());
        }
        Ok(Some(call(n, a, memory, args).unwrap_or(FAULT)))
    };
    let begun = std::time::Instant::now();
    let result = program.call(start, &[], &mut host);
    let time = begun.elapsed().as_secs_f64();
    eprintln!("{} ticks in the program, {} calls of the kernel, {time:.2} s", program.ticks, program.exits);
    match (result, status) {
        (_, Some(status)) => Ok(status),
        (result, None) => result.map(|_| 0),
    }
}

/// The number of an error, or 0. Nothing if an address is wrong.
fn call(n: u16, a: &[u64], memory: &mut [u8], args: &[String]) -> Option<u64> {
    match NAMES.get(n as usize).copied().unwrap_or("") {
        "args_sizes_get" => {
            put(memory, a[0], &(args.len() as u32).to_le_bytes())?;
            let size: usize = args.iter().map(|a| a.len() + 1).sum();
            put(memory, a[1], &(size as u32).to_le_bytes())?;
        }
        "args_get" => {
            let mut at = a[1];
            for (i, arg) in args.iter().enumerate() {
                put(memory, a[0] + 4 * i as u64, &(at as u32).to_le_bytes())?;
                put(memory, at, arg.as_bytes())?;
                put(memory, at + arg.len() as u64, &[0])?;
                at += arg.len() as u64 + 1;
            }
        }
        "environ_sizes_get" => {
            put(memory, a[0], &[0; 4])?;
            put(memory, a[1], &[0; 4])?;
        }
        "clock_time_get" => {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            put(memory, a[2], &(now.as_nanos() as u64).to_le_bytes())?;
        }
        // The same each time, so that two runs can be compared
        "random_get" => memory.get_mut(a[0] as usize..(a[0] + a[1]) as usize)?.fill(7),
        name @ ("fd_read" | "fd_write") => {
            let mut all = 0;
            for i in 0..a[2] {
                let (at, size) = (word(memory, a[1] + i * 8)?, word(memory, a[1] + i * 8 + 4)?);
                let part = memory.get_mut(at as usize..(at + size) as usize)?;
                let done = match (name, a[0]) {
                    ("fd_read", 0) => std::io::stdin().read(part),
                    ("fd_write", 1) => std::io::stdout().write_all(part).map(|()| part.len()),
                    ("fd_write", 2) => std::io::stderr().write_all(part).map(|()| part.len()),
                    _ => return Some(8),
                };
                let Ok(n) = done else { return Some(IO) };
                all += n;
                if n < size as usize {
                    break;
                }
            }
            put(memory, a[3], &(all as u32).to_le_bytes())?;
        }
        _ => return Some(NOSYS),
    }
    Some(0)
}
