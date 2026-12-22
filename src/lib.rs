//! Hardware written in Murulang. `compile` turns a program into a circuit, `run` simulates it, and `verilog` writes it
//! for the tools that make chips and program FPGAs.

pub mod both;
pub mod fast;
pub mod graphics;
pub mod machine;
pub mod net;
pub mod network;
pub mod program;
pub mod quick;
pub mod run;
pub mod show;
mod unroll;
pub mod value;
pub mod verilog;
pub mod virtio;
pub mod wasi;
pub mod wasm;
pub mod widths;

use murulang::parts::Parts;
use net::Net;

/// `files` finds the files that the source imports.
pub fn compile(name: &str, source: &str, files: Files) -> Result<Net, String> {
    unroll::circuit(name, &parts(name, source, files)?)
}

/// The file that is imported under a name
type Files<'a> = &'a dyn Fn(&str) -> Option<Vec<u8>>;

fn parts(name: &str, source: &str, files: Files) -> Result<Parts, String> {
    murulang::parts::parts(source, files).map_err(|errors| {
        let lines = errors.iter().map(|e| {
            let line = source[..e.span.start.min(source.len())].matches('\n').count() + 1;
            format!("{name}:{line}: {}", e.message)
        });
        lines.collect::<Vec<_>>().join("\n")
    })
}

pub fn open(path: &std::path::Path) -> Result<Net, String> {
    load(path, compile)
}

/// Reads a file, and the files that it imports, and makes something of them.
pub fn load<T>(path: &std::path::Path, make: fn(&str, &str, Files) -> Result<T, String>) -> Result<T, String> {
    let source = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let folder = path.parent().unwrap_or(std::path::Path::new(""));
    let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("circuit");
    make(name, &source, &|file| std::fs::read(folder.join(file)).ok())
}
