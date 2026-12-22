//! What only the fast processor needs. `tests/riscv.rs` and `tests/program.rs` compare it with the circuit.

use circuits::{compile, fast::Fast, quick::expand};
use std::path::Path;

/// Every instruction of 16 bits becomes the same one of 32 bits as in the circuit.
#[test]
fn short_instructions() {
    let source = "import \"short.muru\"\ntype State = State(last : i32)\ntype In = In(code : i32)\ntype Out = Out(full : i32)\n\
                  export start : State\nstart = State(0)\nexport step : (State, In) -> (State, Out)\n\
                  step(_, in) = (State(in.code), Out(short.expand(in.code & 0xffff)))\n";
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("hardware/riscv");
    let net = compile("short", source, &|f| std::fs::read(folder.join(f)).ok()).unwrap_or_else(|e| panic!("{e}"));
    let mut fast = Fast::new(&net).unwrap();
    for code in (0..0x10000).filter(|c| c & 3 != 3) {
        fast.input(0, code as u64);
        fast.run(1);
        assert_eq!(fast.output(0) as u32, expand(code), "{code:#06x}");
    }
}
