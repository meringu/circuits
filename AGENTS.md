# Circuits

Hardware written in Murulang, simulated or turned into Verilog. `docs/design.md` says how it works and what comes next.

- `src` is the compiler from Murulang to a `Net`, and what is made from one. `hardware` has the circuits; each `.muru` file
  there that exports `step` is compared with its Verilog by `tests/verilog.rs`.
- `src/run.rs` is the reference: slow, simple, and what every faster way is compared with.
- To update the Murulang compiler, change the commit in `Cargo.toml` (github.com/meringu/murulang).
- The docs describe what is there now, and mark what isn't built yet.
- Text for people: plain facts that a reader can check. No slogans, no praise without a number.

Before a push: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (needs `iverilog`).
