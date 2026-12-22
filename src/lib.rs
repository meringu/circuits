//! Hardware written in Murulang. `compile` turns a program into a circuit, `run` simulates it, and `verilog` writes it
//! for the tools that make chips and program FPGAs.

pub mod both;
pub mod fast;
pub mod machine;
pub mod net;
pub mod network;
pub mod program;
pub mod quick;
pub mod run;
mod unroll;
pub mod value;
pub mod verilog;
pub mod virtio;
pub mod wasi;
pub mod wasm;
pub mod widths;

use net::Net;

/// `files` finds the files that the source imports.
pub fn compile(name: &str, source: &str, files: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Net, String> {
    let parts = murulang::parts::parts(source, files).map_err(|errors| {
        let lines = errors.iter().map(|e| {
            let line = source[..e.span.start.min(source.len())].matches('\n').count() + 1;
            format!("{name}:{line}: {}", e.message)
        });
        lines.collect::<Vec<_>>().join("\n")
    })?;
    unroll::circuit(name, &parts)
}

pub fn open(path: &std::path::Path) -> Result<Net, String> {
    let source = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let folder = path.parent().unwrap_or(std::path::Path::new(""));
    let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("circuit");
    compile(name, &source, &|file| std::fs::read(folder.join(file)).ok())
}
