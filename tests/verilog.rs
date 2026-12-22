//! Gives the same random inputs to the simulator and to the Verilog, which Icarus Verilog runs, and compares every
//! output of every tick. Without `iverilog`, this fails.

use circuits::{net::Net, open, run::Run, value::mask, verilog::verilog};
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

fn compare(net: &Net, ticks: usize) {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut run = Run::new(net);
    let (mut drive, mut expected) = (String::new(), String::new());
    let port = |name: &str| name.replace('.', "_");
    for _ in 0..ticks {
        let inputs: Vec<u64> = net.inputs.iter().map(|i| random.next() & mask(i.width)).collect();
        for (i, v) in net.inputs.iter().zip(&inputs) {
            drive += &format!("{} = {}'h{v:x}; ", port(&i.name), i.width);
        }
        drive += "#1 show; clk = 1; #1 clk = 0;\n";
        let out: Vec<_> = run.tick(&inputs).iter().map(|v| format!("{v:x}")).collect();
        expected += &(out.join(" ") + "\n");
    }
    let regs: String = net.inputs.iter().map(|i| format!("reg [{}:0] {} = 0;\n", i.width - 1, port(&i.name))).collect();
    let wires: String = net.outputs.iter().map(|o| format!("wire [63:0] {}_w;\n", port(&o.name))).collect();
    let mut ports: Vec<_> = net.inputs.iter().map(|i| format!(".{0}({0})", port(&i.name))).collect();
    ports.extend(net.outputs.iter().map(|o| format!(".{0}({0}_w[{1}:0])", port(&o.name), o.width - 1)));
    let high: String = net
        .outputs
        .iter()
        .filter(|o| o.width < 64)
        .map(|o| format!("assign {}_w[63:{}] = 0;\n", port(&o.name), o.width))
        .collect();
    let show: Vec<_> = net.outputs.iter().map(|o| format!("{}_w", port(&o.name))).collect();
    let bench = format!(
        "module bench;\nreg clk = 0;\n{regs}{wires}{high}{} it(.clk(clk), .reset(1'b0), {});\n\
         task show; $display(\"{}\", {}); endtask\ninitial begin\n{drive}end\nendmodule\n",
        net.name,
        ports.join(", "),
        vec!["%0h"; show.len()].join(" "),
        show.join(", ")
    );
    let folder = std::env::temp_dir().join(format!("circuits-{}-{}", net.name, std::process::id()));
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
        let net = open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        compare(&net, 5000);
        circuits += 1;
    }
    assert!(circuits > 0);
}
