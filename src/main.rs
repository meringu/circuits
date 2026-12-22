use circuits::{
    fast::Fast,
    graphics::compile::{List, compile},
    load,
    machine::Machine,
    network::Network,
    open,
    quick::Clock,
    quick::graphics::{HEIGHT, WIDTH},
    run::Run,
    show::{Page, png},
    verilog::verilog,
    virtio::Device,
    widths::widths,
};
use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const HELP: &str = "circuits: hardware written in Murulang

  circuits verilog FILE.muru       write it as Verilog
  circuits run FILE.muru [TICKS]   simulate it with all inputs 0, and show the state after each tick
  circuits speed FILE.muru [TICKS] how many ticks it does in a second, with all inputs 0
  circuits boot PROGRAM [TICKS] [--disk IMAGE]... [--network] [--screen PORT] [--picture FILE.png]
                [--circuit FILE.muru | --compare FILE.muru]
                                   start a RISC-V program (ELF) on a computer, with the terminal as its serial port;
                                   ctrl-] ends it. IMAGE is a file with the contents of a disk. With --network, the program
                                   can connect to all that this computer can, which it reaches itself at 10.0.2.2.
                                   With --screen, the computer has a screen of 640 by 480 pixels, at http://localhost:PORT.
                                   What is typed there goes to the serial port. --picture gives it a screen too, and
                                   writes what that shows at the end to a file
  circuits start [--circuit FILE.muru | --compare FILE.muru] PROGRAM [ARGUMENTS]
                                   run a WebAssembly program on a computer without an operating system. It can read its
                                   input and write, but has no files
  With --circuit, these two simulate the circuit in FILE.muru, such as hardware/computer.muru. Without it they use a
  processor that does the same instructions, and is faster because it isn't simulated wire by wire. --compare runs both, and
  stops if they differ after an instruction.

  circuits draw FILE.muru [SECONDS] [--picture FILE.png | --screen PORT]
                                   draw a picture such as pictures/plasma.muru with the graphics processor. With --screen it
                                   moves, at http://localhost:PORT
  circuits list FILE.muru          write the operations that such a picture has, one in each line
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
    match what.as_str() {
        "boot" => return begin(&args[1..]),
        "draw" => return draw(&args[1..]),
        "list" => {
            let list = load(Path::new(file), compile)?;
            print!("{list}");
            return Ok(());
        }
        "start" => {
            let (machine, rest) = match file.as_str() {
                how @ ("--circuit" | "--compare") => (machine(how, args.get(2))?, &args[3..]),
                _ => (Machine::quick(Clock::Real(Instant::now())), &args[1..]),
            };
            let program = rest.first().ok_or(HELP)?;
            let wasm = std::fs::read(program).map_err(|e| format!("{program}: {e}"))?;
            std::process::exit(circuits::wasi::start(machine, wasm, rest)?);
        }
        _ => {}
    }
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
            let start = Instant::now();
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

/// The computer that this file describes
fn machine(how: &str, file: Option<&String>) -> Result<Machine, String> {
    let net = open(Path::new(file.ok_or(format!("{how} needs a file"))?))?;
    if how == "--compare" { Machine::both(&net) } else { Machine::new(&net) }
}

fn begin(args: &[String]) -> Result<(), String> {
    let (mut disks, mut network, mut circuit, mut rest) = (vec![], false, None, vec![]);
    let (mut screen, mut picture) = (None, None);
    let mut given = args.iter();
    while let Some(arg) = given.next() {
        match arg.as_str() {
            "--disk" => disks.push(given.next().ok_or("--disk needs a file")?),
            "--network" => network = true,
            "--screen" => screen = Some(port(given.next())?),
            "--picture" => picture = Some(given.next().ok_or("--picture needs a file")?),
            how @ ("--circuit" | "--compare") => circuit = Some(machine(how, given.next())?),
            a if a.starts_with("--") => return Err(HELP.into()),
            _ => rest.push(arg),
        }
    }
    let program = rest.first().ok_or(HELP)?;
    let most = rest.get(1).map_or(Ok(u64::MAX), |n| n.parse()).map_err(|_| "TICKS has to be a number")?;
    let mut machine = circuit.unwrap_or_else(|| Machine::quick(Clock::Real(Instant::now())));
    machine.load(&std::fs::read(program).map_err(|e| format!("{program}: {e}"))?)?;
    machine.plug(Device::random()?)?;
    if network {
        machine.plug(Device::card(Network::default()))?;
    }
    for disk in disks {
        machine.plug(Device::disk(Path::new(disk))?)?;
    }
    if screen.is_some() || picture.is_some() {
        machine.plug_screen()?;
    }
    let raw = stty(&["-icanon", "-echo", "-isig", "-icrnl"]);
    let result = boot(&mut machine, most, screen);
    if raw {
        stty(&["icanon", "echo", "isig", "icrnl"]);
    }
    result?;
    if let Some(file) = picture {
        let black = vec![0; WIDTH * HEIGHT * 4];
        write(file, machine.picture().unwrap_or(&black))?;
    }
    let off = machine.off;
    drop(machine);
    std::process::exit(off.unwrap_or(0) as i32);
}

fn port(given: Option<&String>) -> Result<u16, String> {
    given.and_then(|p| p.parse().ok()).ok_or("--screen needs the number of a port, such as 8000".into())
}

fn write(file: &str, picture: &[u8]) -> Result<(), String> {
    std::fs::write(file, png(picture)).map_err(|e| format!("{file}: {e}"))
}

/// Draws a picture that covers the screen.
fn draw(args: &[String]) -> Result<(), String> {
    const LIST: usize = 0x1000;
    const JOB: usize = 0x8000;
    const PICTURE: usize = 0x10_0000;
    let (mut screen, mut picture, mut rest) = (None, None, vec![]);
    let mut given = args.iter();
    while let Some(arg) = given.next() {
        match arg.as_str() {
            "--screen" => screen = Some(port(given.next())?),
            "--picture" => picture = Some(given.next().ok_or("--picture needs a file")?),
            _ => rest.push(arg),
        }
    }
    let list: List = load(Path::new(rest.first().ok_or(HELP)?), compile)?;
    let seconds = rest.get(1).map_or(Ok(0.0), |n| n.parse::<f32>()).map_err(|_| "SECONDS has to be a number")?;
    let mut machine = Machine::quick(Clock::Instructions);
    machine.ram()[LIST..][..list.bytes().len()].copy_from_slice(&list.bytes());
    let mut at = |seconds: f32| {
        let size = [WIDTH as u32, HEIGHT as u32];
        let job = [0, LIST as u32, 0, 0, size[0], size[1], PICTURE as u32, size[0] * 4, seconds.to_bits()];
        machine.ram()[JOB..][..36].copy_from_slice(&job.map(u32::to_le_bytes).concat());
        machine.draw(JOB as u32)?;
        Ok::<_, String>(machine.ram()[PICTURE..][..WIDTH * HEIGHT * 4].to_vec())
    };
    if let Some(port) = screen {
        let page = Page::open(port, std::sync::mpsc::channel().0)?;
        println!("http://localhost:{port}, until ctrl-c");
        let start = Instant::now();
        loop {
            let begun = Instant::now();
            page.show(Some(&at(seconds + start.elapsed().as_secs_f32())?));
            std::thread::sleep(Duration::from_millis(16).saturating_sub(begun.elapsed()));
        }
    }
    let begun = Instant::now();
    let pixels = at(seconds)?;
    println!("{} units, {:.1} ms with the time to compile them", list.units.len(), begun.elapsed().as_secs_f64() * 1e3);
    let begun = Instant::now();
    (0..20).try_for_each(|n| at(seconds + n as f32).map(|_| ()))?;
    println!("{:.1} ms for each picture after that", begun.elapsed().as_secs_f64() * 1e3 / 20.0);
    if let Some(file) = picture { write(file, &pixels) } else { Ok(()) }
}

/// Changes the terminal, if there is one, and says whether it did.
fn stty(settings: &[&str]) -> bool {
    let command = std::process::Command::new("stty").args(settings).stderr(std::process::Stdio::null()).status();
    std::io::stdin().is_terminal() && command.is_ok_and(|s| s.success())
}

fn boot(machine: &mut Machine, most: u64, screen: Option<u16>) -> Result<(), String> {
    // Leaves the simulator, as ctrl-C is for the program.
    const LEAVE: u8 = 0x1d;
    let (send, keys) = std::sync::mpsc::channel();
    let page = screen.map(|port| Page::open(port, send.clone())).transpose()?;
    if let Some(port) = screen {
        eprintln!("The screen is at http://localhost:{port}\r");
    }
    let mut shown = Instant::now();
    std::thread::spawn(move || {
        for byte in std::io::stdin().lock().bytes().map_while(Result::ok) {
            if send.send(byte).is_err() {
                return;
            }
        }
    });
    let start = Instant::now();
    let mut out = std::io::stdout();
    'on: while machine.off.is_none() && machine.ticks < most {
        let (before, begun) = (machine.ticks, Instant::now());
        machine.run(if machine.until_alarm().is_some() { 200_000 } else { 20_000 });
        out.write_all(&machine.sent).and_then(|()| out.flush()).map_err(|e| e.to_string())?;
        machine.sent.clear();
        if let Some(page) = page.as_ref().filter(|_| shown.elapsed() > Duration::from_millis(16)) {
            page.show(machine.picture());
            shown = Instant::now();
        }
        for key in keys.try_iter() {
            if key == LEAVE {
                break 'on;
            }
            machine.keys.push_back(key);
        }
        if !machine.asleep() {
            continue;
        }
        let waits = match machine.until_alarm() {
            // Something can come from the network meanwhile.
            Some(steps) => Duration::from_nanos(steps.min(20_000) * 100),
            // A tick of the circuit is 100 ns for the program. While it waits, its clock goes as fast as the real one. While
            // it works, its clock may run ahead, and that lead is never waited for.
            None => Duration::from_nanos((machine.ticks - before) * 100).saturating_sub(begun.elapsed()),
        };
        std::thread::sleep(waits);
    }
    let (time, (done, state)) = (start.elapsed().as_secs_f64(), machine.state());
    eprintln!(
        "\n{} ticks and {done} instructions in {time:.2} s: {:.1} million ticks in a second",
        machine.ticks,
        machine.ticks as f64 / time / 1e6
    );
    if let Some([instructions, steps, interrupts]) = machine.compared() {
        eprintln!("the same after {instructions} instructions, {steps} steps of programs and {interrupts} interrupts");
    }
    if machine.off.is_none() {
        for (name, value) in ["pc", "mepc", "mcause", "mtval"].iter().zip(state) {
            eprintln!("{name}: {value:#x}");
        }
    }
    Ok(())
}
