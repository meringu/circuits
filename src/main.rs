use circuits::{fast::Fast, open, run::Run, verilog::verilog, widths::widths};
use std::path::Path;

const HELP: &str = "circuits: hardware written in Murulang

  circuits verilog FILE.muru       write it as Verilog
  circuits run FILE.muru [TICKS]   simulate it with all inputs 0, and show the state after each tick
  circuits speed FILE.muru [TICKS] how many ticks it does in a second, with all inputs 0
  circuits size FILE.muru          how many operations, wires and bits of state it has";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = work(&args) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn work(args: &[String]) -> Result<(), String> {
    let (Some(what), Some(file)) = (args.first(), args.get(1)) else {
        println!("{HELP}");
        return Ok(());
    };
    let net = open(Path::new(file))?;
    match what.as_str() {
        "verilog" => print!("{}", verilog(&net)),
        "run" => {
            let ticks = args.get(2).map_or(Ok(10), |n| n.parse()).map_err(|_| "TICKS has to be a number")?;
            let mut run = Run::new(&net);
            for tick in 1..=ticks {
                run.tick(&vec![0; net.inputs.len()]);
                let state: Vec<_> =
                    net.state.iter().zip(&run.state).map(|(r, v)| format!("{}={v:#x}", r.name)).collect();
                println!("{tick}: {}", state.join(" "));
            }
        }
        "speed" => {
            let ticks = args.get(2).map_or(Ok(100_000_000), |n| n.parse()).map_err(|_| "TICKS has to be a number")?;
            let mut fast = Fast::new(&net)?;
            let start = std::time::Instant::now();
            let done = fast.run(ticks);
            let time = start.elapsed().as_secs_f64();
            println!("{done} ticks in {time:.2} s: {:.1} million in a second", done as f64 / time / 1e6);
        }
        "size" => {
            let w = widths(&net);
            println!("{} operations, {} wires", net.ops.len(), w.ops.iter().sum::<u32>());
            println!("{} bits of state", w.state.iter().sum::<u32>());
        }
        _ => return Err(HELP.into()),
    }
    Ok(())
}
