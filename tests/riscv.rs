//! The official tests for RISC-V processors (github.com/riscv-software-src/riscv-tests), on `hardware/computer.muru`. Each
//! program writes to `tohost` when it ends: 1 if all is well, otherwise twice the number of
//! the case that failed, and 1.

use circuits::{machine::Machine, open};
use std::path::Path;

/// Tests for what the processor doesn't have, or does in another way that the specification allows.
const NOT_FOR_US: &[(&str, &str)] = &[
    ("rv64mi-breakpoint", "it has no triggers for debuggers"),
    ("rv64mi-pmpaddr", "it has no protection of physical memory"),
    ("rv64ui-ma_data", "a load or store at an address that isn't a multiple of its size is an error"),
];

#[test]
fn official_tests() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    let net = open(&folder.join("hardware/computer.muru")).unwrap_or_else(|e| panic!("{e}"));
    let mut names: Vec<_> = std::fs::read_dir(folder.join("tests/riscv")).unwrap().map(|f| f.unwrap().path()).collect();
    names.sort();
    let (mut failed, mut passed) = (vec![], 0);
    for path in names {
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        if name == "LICENSE" || NOT_FOR_US.iter().any(|n| n.0 == name) {
            continue;
        }
        let mut machine = Machine::new(&net).unwrap();
        machine.load(&std::fs::read(&path).unwrap()).unwrap_or_else(|e| panic!("{name}: {e}"));
        let at = match name.as_str() {
            "rv64uc-rvc" => 0x3000,
            "rv64ui-ld_st" | "rv64ui-ma_data" => 0x2000,
            _ => 0x1000,
        };
        let mut result = 0;
        while result == 0 && machine.ticks < 1_000_000 {
            machine.run(1000);
            result = u32::from_le_bytes(machine.ram()[at..at + 4].try_into().unwrap());
        }
        match result {
            1 => passed += 1,
            0 => failed.push(format!("{name}: never ends")),
            n => failed.push(format!("{name}: case {}", n >> 1)),
        }
    }
    assert!(failed.is_empty(), "{passed} passed, {} failed:\n{}", failed.len(), failed.join("\n"));
}
