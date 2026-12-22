//! Every circuit in `hardware`, as WebAssembly and in the slow simulator, with the same random inputs.

use circuits::{fast::Fast, open, run::Run, value::mask};
use std::path::Path;

#[test]
fn every_circuit_is_the_same_as_webassembly() {
    for file in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("hardware")).unwrap() {
        let path = file.unwrap().path();
        if path.is_dir() {
            continue;
        }
        let net = open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let (mut slow, mut fast) = (Run::new(&net), Fast::new(&net).unwrap());
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for round in 0..3000 {
            let mut inputs = Vec::new();
            for (i, input) in net.inputs.iter().enumerate() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let v = if seed >> 62 == 0 { seed & 0xff } else { seed } & mask(input.width);
                fast.input(i, v);
                inputs.push(v);
            }
            // Several ticks with the same inputs, as `run` does them in one go
            let ticks = 1 + round % 3;
            let done = fast.run(ticks);
            let mut out = vec![];
            (0..done).for_each(|_| out = slow.tick(&inputs));
            let got: Vec<u64> = (0..out.len()).map(|i| fast.output(i)).collect();
            assert_eq!(out, got, "outputs of {} in round {round}", net.name);
            let state: Vec<u64> = (0..net.state.len())
                .map(|i| {
                    let at = fast.places.state + i * 8;
                    fast.get(at)
                })
                .collect();
            assert_eq!(slow.state, state, "state of {} in round {round}", net.name);
        }
    }
}
