//! The official tests of WebAssembly (github.com/WebAssembly/testsuite), as programs on `hardware/computer.muru`.

use circuits::{machine::Machine, net::Net, open, program::Program};
use prepare::Module;
use std::collections::BTreeMap;
use std::path::Path;
use wast::core::{NanPattern, WastArgCore, WastRetCore};
use wast::lexer::Lexer;
use wast::parser::{ParseBuffer, parse};
use wast::{Wast, WastArg, WastDirective, WastExecute, WastRet};

/// What a computer without another module can't do. The modules that need it are left out, with their tests.
const LEFT_OUT: &[&str] = &[
    "it imports",
    "multiple memories",
    "constant expression required",
    "there is no",
    "it has more than one table",
    "which isn't supported",
    "too large",
];

#[derive(Default)]
struct Tests {
    program: Option<Program>,
    passed: usize,
    left_out: BTreeMap<String, usize>,
    failed: Vec<String>,
}

fn arg(a: &WastArg) -> Option<u64> {
    let WastArg::Core(a) = a else { return None };
    Some(match a {
        WastArgCore::I32(n) => *n as u32 as u64,
        WastArgCore::I64(n) => *n as u64,
        WastArgCore::F32(f) => f.bits as u64,
        WastArgCore::F64(f) => f.bits,
        _ => return None,
    })
}

fn same(want: &WastRet, got: u64) -> bool {
    let WastRet::Core(want) = want else { return false };
    let nan = |bits: u64, quiet: u64| bits & quiet == quiet;
    match want {
        WastRetCore::I32(n) => *n as u32 as u64 == got,
        WastRetCore::I64(n) => *n as u64 == got,
        WastRetCore::F32(NanPattern::Value(f)) => f.bits as u64 == got,
        WastRetCore::F64(NanPattern::Value(f)) => f.bits == got,
        WastRetCore::F32(_) => nan(got, 0x7fc0_0000),
        WastRetCore::F64(_) => nan(got, 0x7ff8 << 48),
        _ => false,
    }
}

/// The first line is what counts.
fn message(e: impl ToString) -> String {
    e.to_string().lines().next().unwrap_or("").to_string()
}

impl Tests {
    /// Nothing if the module was left out
    fn run(&mut self, what: WastExecute) -> Option<Result<Vec<u64>, String>> {
        let program = self.program.as_mut()?;
        match what {
            WastExecute::Invoke(call) => {
                // Only the last module is there.
                let args: Vec<u64> = call.args.iter().map(arg).collect::<Option<_>>()?;
                let function = program.module.export(call.name).filter(|_| call.module.is_none())?;
                Some(program.call(function, &args, &mut |_, _, _| Ok(None)))
            }
            _ => None,
        }
    }

    fn check(&mut self, name: String, result: Option<Result<Vec<u64>, String>>, want: Result<Vec<WastRet>, &str>) {
        let problem = match (result, want) {
            (Some(Err(e)), _) if e.contains("isn't supported") => return self.leave_out(&e),
            (None, _) => {
                self.leave_out("another module, or one that was left out");
                return;
            }
            (Some(Ok(got)), Ok(want)) if got.len() == want.len() && want.iter().zip(&got).all(|(w, g)| same(w, *g)) => {
                self.passed += 1;
                return;
            }
            (Some(Err(got)), Err(want)) if got.starts_with(want) || want.starts_with(&got) => {
                self.passed += 1;
                return;
            }
            (Some(got), want) => format!("{got:x?} instead of {want:?}"),
        };
        self.failed.push(format!("{name}: {problem}"));
    }

    fn leave_out(&mut self, why: &str) {
        *self.left_out.entry(why.into()).or_default() += 1;
    }

    fn module(&mut self, name: &str, bytes: Vec<u8>, net: &Net, share: u64) {
        let machine = self.program.take().map_or_else(|| Machine::new(net).unwrap(), |p| p.machine);
        let print = |module: &str, name: &str| (module == "spectest" && name.starts_with("print")).then_some(0);
        let program = Module::new(bytes, &mut { print }).and_then(|m| Program::new(machine, m));
        match program {
            Ok(mut p) => {
                p.share = share;
                if let Some(start) = p.module.start
                    && let Err(e) = p.call(start, &[], &mut |_, _, _| Ok(None))
                {
                    self.failed.push(format!("{name}: start: {e}"));
                }
                self.program = Some(p);
            }
            Err(e) if LEFT_OUT.iter().any(|l| e.contains(l)) => self.leave_out(&message(e)),
            Err(e) => self.failed.push(format!("{name}: {e}")),
        }
    }
}

/// With a share, the timer stops the program again and again after so many ticks.
fn official_tests(share: u64, only: &[&str]) {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    let net = open(&folder.join("hardware/computer.muru")).unwrap_or_else(|e| panic!("{e}"));
    let mut files: Vec<_> = std::fs::read_dir(folder.join("tests/wasm")).unwrap().map(|f| f.unwrap().path()).collect();
    files.retain(|f| f.extension().is_some_and(|e| e == "wast"));
    files.retain(|f| only.is_empty() || only.contains(&f.file_stem().unwrap().to_str().unwrap()));
    files.sort();
    let mut t = Tests::default();
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lexer = Lexer::new(&text);
        lexer.allow_confusing_unicode(true);
        let buffer = ParseBuffer::new_with_lexer(lexer).unwrap();
        let wast = parse::<Wast>(&buffer).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let file = path.file_stem().unwrap().to_str().unwrap();
        for d in wast.directives {
            let name = format!("{file}:{}", d.span().linecol_in(&text).0 + 1);
            match d {
                WastDirective::Module(mut m) => t.module(&name, m.encode().unwrap(), &net, share),
                WastDirective::Invoke(call) => {
                    let result = t.run(WastExecute::Invoke(call));
                    t.check(name, result, Ok(vec![]));
                }
                WastDirective::AssertReturn { exec, results, .. } => {
                    let result = t.run(exec);
                    t.check(name, result, Ok(results));
                }
                WastDirective::AssertTrap { exec, message, .. } => {
                    let result = t.run(exec);
                    t.check(name, result, Err(message));
                }
                WastDirective::AssertExhaustion { call, message, .. } => {
                    let result = t.run(WastExecute::Invoke(call));
                    t.check(name, result, Err(message));
                }
                // About modules that aren't valid, which wasmparser finds, and about several modules
                _ => t.leave_out("a test of something else"),
            }
        }
    }
    println!("{} passed, left out: {:#?}", t.passed, t.left_out);
    assert!(t.failed.is_empty(), "{} passed, {} failed:\n{}", t.passed, t.failed.len(), t.failed.join("\n"));
}

#[test]
fn official() {
    official_tests(0, &[]);
}

#[test]
fn official_with_interrupts() {
    official_tests(60, &["br_table", "call_indirect", "fac", "return_call"]);
}
