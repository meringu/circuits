//! Runs a circuit as the WebAssembly that `wasm` makes, compiled to machine code by Wasmtime.

use crate::net::Net;
use crate::value;
use crate::wasm::{Places, wasm};
use wasmtime::{Engine, Instance, Memory, Module, Store, TypedFunc};

pub struct Fast {
    store: Store<()>,
    run: TypedFunc<i64, i64>,
    memory: Memory,
    pub places: Places,
    widths: Vec<u32>,
    outputs: usize,
}

impl Fast {
    pub fn new(net: &Net) -> Result<Fast, String> {
        let (code, places) = wasm(net);
        let make = || -> wasmtime::Result<_> {
            let engine = Engine::default();
            let mut store = Store::new(&engine, ());
            let instance = Instance::new(&mut store, &Module::new(&engine, &code)?, &[])?;
            let run = instance.get_typed_func(&mut store, "run")?;
            let memory = instance.get_memory(&mut store, "memory").expect("it is exported");
            Ok((store, run, memory))
        };
        let (store, run, memory) = make().map_err(|e| format!("{e:?}"))?;
        let widths = net.inputs.iter().map(|i| i.width).collect();
        let mut fast = Fast { store, run, memory, places, widths, outputs: net.outputs.len() };
        for (i, r) in net.state.iter().enumerate() {
            let at = fast.places.state + i * 8;
            fast.put(at, r.start);
        }
        Ok(fast)
    }

    pub fn put(&mut self, at: usize, value: u64) {
        self.bytes()[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    pub fn get(&mut self, at: usize) -> u64 {
        u64::from_le_bytes(self.bytes()[at..at + 8].try_into().unwrap())
    }

    /// All of the module's memory; `places` says what is where.
    pub fn bytes(&mut self) -> &mut [u8] {
        self.memory.data_mut(&mut self.store)
    }

    pub fn input(&mut self, index: usize, value: u64) {
        self.put(index * 8, value & value::mask(self.widths[index]));
    }

    /// An output during the last tick
    pub fn output(&mut self, index: usize) -> u64 {
        assert!(index < self.outputs);
        let at = self.places.outputs + index * 8;
        self.get(at)
    }

    /// Does up to `ticks`, and gives how many it did: fewer if the output `pause` was 1.
    pub fn run(&mut self, ticks: u64) -> u64 {
        self.run.call(&mut self.store, ticks as i64).expect("a circuit has nothing that can fail") as u64
    }
}
