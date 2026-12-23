//! Gives the same random inputs to the simulator and to the Verilog, which Icarus Verilog runs, and compares every
//! output of every tick. Without `iverilog`, this fails.

use circuits::machine::{Machine, RAM};
use circuits::{
    graphics::compile::compile, load, net::Net, open, quick::Clock, run::Run, value::mask, verilog::verilog,
};
use std::path::Path;
use std::process::Command;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        let v = self.0.wrapping_mul(0x2545_f491_4f6c_dd1d);
        // Small numbers, and those around the ends of the ranges, find more mistakes than others.
        match v >> 61 {
            0 => (v >> 8) & 0xff,
            1 => (v >> 8 & 3).wrapping_sub(2),
            2 => (1 << 31) + (v >> 8 & 3) - 2,
            3 => (1 << 63) + (v >> 8 & 3) - 2,
            _ => v,
        }
    }
}

/// `next` gives the inputs of a tick, from the outputs of the one before, and nothing at the end.
fn compare(net: &Net, next: &mut dyn FnMut(&[u64]) -> Option<Vec<u64>>) {
    let mut run = Run::new(net);
    let (mut drive, mut expected) = (String::new(), String::new());
    let mut out = vec![0; net.outputs.len()];
    while let Some(inputs) = next(&out) {
        for (n, (i, v)) in net.inputs.iter().zip(&inputs).enumerate() {
            drive += &format!("i{n} = {}'h{v:x}; ", i.width);
        }
        drive += "#1 show; clk = 1; #1 clk = 0;\n";
        out = run.tick(&inputs);
        expected += &(out.iter().map(|v| format!("{v:x}")).collect::<Vec<_>>().join(" ") + "\n");
    }
    // The ports are connected in order, as Verilog doesn't allow every name.
    let mut regs = String::new();
    let mut ports = vec!["clk".to_string(), "1'b0".into()];
    let mut show = vec![];
    for (n, i) in net.inputs.iter().enumerate() {
        regs += &format!("reg [{}:0] i{n} = 0;\n", i.width - 1);
        ports.push(format!("i{n}"));
    }
    for (n, o) in net.outputs.iter().enumerate() {
        regs += &format!("wire [{}:0] o{n};\n", o.width - 1);
        ports.push(format!("o{n}"));
        show.push(format!("o{n}"));
    }
    let bench = format!(
        "module bench;\nreg clk = 0;\n{regs}{} it({});\n\
         task show; $display(\"{}\", {}); endtask\ninitial begin\n{drive}end\nendmodule\n",
        net.name,
        ports.join(", "),
        vec!["%0h"; show.len()].join(" "),
        show.join(", ")
    );
    let folder = std::env::temp_dir().join(format!("circuits-{}-{}-{}", net.name, expected.len(), std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("bench.v"), bench).unwrap();
    std::fs::write(folder.join("circuit.v"), verilog(net)).unwrap();
    let make =
        Command::new("iverilog").args(["-g2005", "-o", "bench", "bench.v", "circuit.v"]).current_dir(&folder).output();
    let make = make.expect("iverilog has to be installed");
    assert!(make.status.success(), "{}", String::from_utf8_lossy(&make.stderr));
    let out = Command::new("vvp").args(["-n", "bench"]).current_dir(&folder).output().unwrap();
    let out = String::from_utf8(out.stdout).unwrap();
    for (tick, (a, b)) in expected.lines().zip(out.lines()).enumerate() {
        assert_eq!(a, b, "{} at tick {tick}: simulator on the left, Verilog on the right", net.name);
    }
    assert_eq!(expected.lines().count(), out.lines().count());
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn every_circuit_is_the_same_in_verilog() {
    let mut circuits = 0;
    for file in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("hardware")).unwrap() {
        let path = file.unwrap().path();
        if path.is_dir() {
            continue;
        }
        let net = open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        // Icarus Verilog would need gigabytes for the memory of the computer. Its processor is a circuit of its own.
        if circuits::widths::widths(&net).address.iter().any(|bits| *bits > 20) {
            continue;
        }
        let (mut random, mut ticks) = (Random(0x9e37_79b9_7f4a_7c15), 0);
        compare(&net, &mut |_| {
            ticks += 1;
            (ticks <= 5000).then(|| net.inputs.iter().map(|i| random.next() & mask(i.width)).collect())
        });
        circuits += 1;
    }
    assert!(circuits > 0);
}

/// The graphics processor draws two triangles, one behind the other.
#[test]
fn a_picture_is_the_same_in_verilog() {
    const FROM: usize = 0x8000_0000;
    const LIST: usize = 0x1000;
    const JOBS: usize = 0x2000;
    const PICTURE: u32 = 0x3000;
    const DEPTHS: u32 = 0x4000;
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    let net = open(&folder.join("hardware/graphics.muru")).unwrap_or_else(|e| panic!("{e}"));
    let list = load(&folder.join("pictures/triangle.muru"), compile).unwrap_or_else(|e| panic!("{e}")).bytes();
    let mut ram = vec![0u8; 0x8000];
    ram[LIST..LIST + list.len()].copy_from_slice(&list);
    ram[DEPTHS as usize..][..0x1000].copy_from_slice(&[9f32.to_le_bytes(); 0x400].concat());
    let line = 20 * 4;
    for (n, depth) in [3f32, 2.0].into_iter().enumerate() {
        let next = if n == 0 { JOBS as u32 + 0x100 } else { 0 };
        let corner = |x: f32, y: f32| [x, y, depth, x * 12.0, y * 15.0, 100.0].map(f32::to_bits);
        let corners = [corner(1.0 + n as f32 * 4.0, 1.0), corner(18.5, 3.0), corner(9.0, 11.0)].concat();
        let job = [next, LIST as u32, 0, 0, 20, 12, PICTURE, line, DEPTHS].into_iter().chain(corners);
        let bytes: Vec<u8> = job.flat_map(u32::to_le_bytes).collect();
        ram[JOBS + n * 0x100..][..bytes.len()].copy_from_slice(&bytes);
    }

    let input = |n: &str| net.inputs.iter().position(|i| i.name == n).unwrap();
    let output = |n: &str| net.outputs.iter().position(|o| o.name == n).unwrap();
    let mut inputs = vec![0; net.inputs.len()];
    let (mut tick, mut waited) = (0, false);
    compare(&net, &mut |out| {
        tick += 1;
        inputs[input("set.place")] = 16;
        inputs[input("answer.ready")] = 0;
        if let Some((place, value)) = [(0, FROM), (8, ram.len()), (16, JOBS)].get(tick - 1) {
            [("set.on", 1), ("set.place", *place), ("set.data", *value as u64)]
                .iter()
                .for_each(|(n, v)| inputs[input(n)] = *v);
            return Some(inputs.clone());
        }
        inputs[input("set.on")] = 0;
        if tick > 5 && out[output("tell")] == 0 {
            return None;
        }
        // The memory answers in the tick after the one with the request.
        waited = tick > 4 && out[output("ask.on")] == 1 && !waited;
        if waited {
            let word = &mut ram[out[output("ask.address")] as usize - FROM..][..8];
            inputs[input("answer.data")] = u64::from_le_bytes(word.try_into().unwrap());
            if out[output("ask.write")] == 1 {
                let (data, mask) = (out[output("ask.data")].to_le_bytes(), out[output("ask.mask")]);
                (0..8).filter(|i| mask >> i & 1 == 1).for_each(|i| word[i] = data[i]);
            }
            inputs[input("answer.ready")] = 1;
        }
        Some(inputs.clone())
    });
    let drawn = ram[PICTURE as usize..][..line as usize * 12].chunks(4).filter(|p| **p != [0; 4]).count();
    println!("{tick} ticks, {drawn} pixels");
    assert!((60..200).contains(&drawn), "{drawn} pixels");
}

/// Some of the official tests for RISC-V processors, on the Verilog of the processor. `tests/riscv.rs` runs all of them on the simulator.
#[test]
fn programs_are_the_same_in_verilog() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    let net = open(&folder.join("hardware/processor.muru")).unwrap_or_else(|e| panic!("{e}"));
    let input = |n: &str| net.inputs.iter().position(|i| i.name == n).unwrap();
    let output = |n: &str| net.outputs.iter().position(|o| o.name == n).unwrap();
    let [on, write, address, data, mask] = ["bus.on", "bus.write", "bus.address", "bus.data", "bus.mask"].map(output);
    for (name, end) in
        [("rv64ui-ld_st", 0x2000), ("rv64um-div", 0x1000), ("rv64ua-amoadd_d", 0x1000), ("rv64uc-rvc", 0x3000)]
    {
        let mut machine = Machine::quick(Clock::Instructions);
        machine.load(&std::fs::read(folder.join("tests/riscv").join(name)).unwrap()).unwrap();
        let mut ram = machine.part(0..0x1_0000).to_vec();
        // What the processor asks depends only on its state, so this one is always a tick ahead to see it.
        let mut ahead = Run::new(&net);
        let (mut ticks, mut result) = (0, 0);
        compare(&net, &mut |_| {
            ticks += 1;
            if result != 0 || ticks > 50_000 {
                return None;
            }
            let mut inputs = vec![0; net.inputs.len()];
            let before = (ahead.state.clone(), ahead.memories.clone());
            let out = ahead.tick(&inputs);
            (ahead.state, ahead.memories) = before;
            if out[on] == 1 {
                let at = (out[address] - RAM) as usize & !7;
                let word = &mut ram[at..at + 8];
                inputs[input("answer.ready")] = 1;
                inputs[input("answer.data")] = u64::from_le_bytes(word.try_into().unwrap());
                if out[write] == 1 {
                    let bytes = out[data].to_le_bytes();
                    (0..8).filter(|i| out[mask] >> i & 1 == 1).for_each(|i| word[i] = bytes[i]);
                }
                result = u32::from_le_bytes(ram[end..end + 4].try_into().unwrap());
            }
            ahead.tick(&inputs);
            Some(inputs)
        });
        println!("{name}: {ticks} ticks");
        assert_eq!(result, 1, "{name}");
    }
}
