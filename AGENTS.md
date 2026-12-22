# Circuits

Hardware written in Murulang, simulated or turned into Verilog. `docs/design.md` says how it works and what comes next.

- `src` is the compiler from Murulang to a `Net`, and what is made from one. `hardware` has the circuits; each `.muru` file
  there that exports `step` is compared with its Verilog by `tests/verilog.rs`.
- `src/run.rs` is the reference: slow, simple, and what every faster way is compared with.
- `src/quick` is the processor a second time, for speed. A change to `hardware/riscv` or `hardware/computer.muru` needs the same change
  there; `src/both.rs` compares the two.
- `hardware/board.muru` is the computer for an FPGA. It shares all but the memory with `computer.muru`; `tests/board.rs` runs it.
- `src/graphics` makes lists for the graphics processor from the files in `pictures`, and is its fast version. A change to
  `hardware/graphics` needs the same change there; `tests/graphics.rs` compares the two.
- `prepare` turns WebAssembly modules into the code that the processor runs. MuruOS uses it too, so it has no `std`.
- To update the Murulang compiler, change the commit in `Cargo.toml` (github.com/meringu/murulang).
- The docs describe what is there now, and mark what isn't built yet.
- Text for people: plain facts that a reader can check. No slogans, no praise without a number.

Before a push: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (needs `iverilog`).
