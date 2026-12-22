//! Runs what `hot.rs` and `kernel.rs` make, and keeps it. The memory of the computer is in the memory of these modules.

use super::hot::{Form, Part, Target, Units, part, said};
use super::{INDIRECT, INDIRECT_ITEMS, JUMP_ITEMS, JUMPS, RAM_AT, SLOT_ITEMS, SLOTS, Shared};
use crate::graphics::{compile::List, fast};
use crate::machine::{RAM, RAM_SIZE};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use wasmtime::{
    Config, Func, Instance, Memory, MemoryType, Module, Ref, RefType, Store, StoreLimits, StoreLimitsBuilder, Table,
    TableType, TypedFunc,
};

/// How often the program has to come to a place before it gets a part. Making one takes as long as some 100,000 steps.
pub const HOT: u32 = 500;
/// So much of the host's own stack can be used, and that much of it by parts that call each other
const STACK: usize = 1 << 20;
const ROOM: i32 = (STACK - (64 << 10)) as i32;
/// How many places are known at the same time
const PLACES: usize = 1 << 13;

type Entry = TypedFunc<(i32, i32), i32>;

/// The code that a part was made from, and its module if that is good
type Ready = (Form, Vec<(u32, Vec<u16>)>, Option<Module>);

/// Threads that compile modules while the program goes on
struct Workers {
    send: Sender<(Form, Part)>,
    ready: Receiver<Ready>,
    /// What they haven't given back yet
    waiting: HashSet<Form>,
}

const THREADS: usize = 4;

impl Workers {
    fn new(engine: &wasmtime::Engine) -> Workers {
        let (send, jobs) = channel::<(Form, Part)>();
        let (give, ready) = channel();
        let jobs = Arc::new(Mutex::new(jobs));
        for _ in 0..THREADS {
            let (engine, jobs, give) = (engine.clone(), jobs.clone(), give.clone());
            // They end when `send` is gone.
            std::thread::spawn(move || {
                loop {
                    let job = jobs.lock().expect("nothing fails with it").recv();
                    let Ok((form, part)) = job else { return };
                    if give.send((form, part.from, compile(&engine, &part.wasm))).is_err() {
                        return;
                    }
                }
            });
        }
        Workers { send, ready, waiting: HashSet::new() }
    }
}

fn compile(engine: &wasmtime::Engine, wasm: &[u8]) -> Option<Module> {
    let module = Module::new(engine, wasm);
    // Prepared code that makes no sense can become a module that isn't valid.
    debug_assert!(module.is_ok(), "{:?}", module.err());
    module.ok()
}

/// What was made from some code. It is good as long as the code is still there.
struct Made {
    from: Vec<(u32, Vec<u16>)>,
    /// Nothing if it can't be made
    what: Option<What>,
}

#[derive(Clone)]
enum What {
    Entry(Entry),
    /// Its number in the table
    Function(u32),
    /// Both
    Kernel(Kernel, u32),
}

type Kernel = TypedFunc<(), i32>;

/// A place in the code of a program
struct Place {
    at: u32,
    height: u32,
    count: u32,
    /// In which turn `entry` was found
    turn: u64,
    entry: Option<Entry>,
}

/// A place in the kernel
#[derive(Clone)]
struct KernelPlace {
    pc: u64,
    count: u32,
    turn: u64,
    part: Option<Kernel>,
}

pub enum Ran {
    /// There is no part for this place.
    Not,
    /// It ran, and the state is somewhere else.
    On,
    /// The same, but the next step can't be done by a part.
    Step,
    /// `enter` says this.
    Leave(u64),
}

pub struct Engine {
    store: Store<StoreLimits>,
    engine: wasmtime::Engine,
    memory: Memory,
    table: Table,
    /// The memory of the modules, which never moves
    base: *mut u8,
    places: Vec<Place>,
    made: HashMap<Form, Vec<Made>>,
    slots: HashMap<Target, u32>,
    targets: Vec<Target>,
    /// How many functions are in the table
    functions: u32,
    /// Changes when the code may be another one
    turn: u64,
    /// The same for the kernel
    kernel: Vec<KernelPlace>,
    kernel_turn: u64,
    /// `HOT`, or less for tests
    hot: u32,
    /// Nothing if each part has to be there at once, so that everything happens again in the same way
    workers: Option<Workers>,
    /// The lists of the graphics processor, and what does them
    lists: HashMap<List, usize>,
    pictures: Vec<TypedFunc<fast::Parameters, ()>>,
}

/// So many lists are kept.
const LISTS: usize = 1000;

impl Engine {
    pub fn new(hot: u32, threads: bool) -> Engine {
        let mut config = Config::new();
        config.max_wasm_stack(STACK);
        // The circuit has only one NaN.
        config.cranelift_nan_canonicalization(true);
        // Nobody looks at where in a module an error was, and leaving that out saves time.
        config.generate_address_map(false).native_unwind_info(false).wasm_backtrace_max_frames(None);
        let engine = wasmtime::Engine::new(&config).expect("these settings are possible");
        let limits = StoreLimitsBuilder::new().instances(usize::MAX).build();
        let mut store = Store::new(&engine, limits);
        store.limiter(|limits| limits);
        let pages = ((RAM_AT as u64 + RAM_SIZE) >> 16) as u32;
        let memory = Memory::new(&mut store, MemoryType::new(pages, Some(pages)).expect("it is small enough"))
            .expect("there is enough memory");
        let ty = TableType::new(RefType::FUNCREF, 1 << 12, None).expect("it is small enough");
        let table = Table::new(&mut store, ty, Ref::Func(None)).expect("there is enough memory");
        let base = memory.data_ptr(&store);
        let nowhere = || Place { at: u32::MAX, height: 0, count: 0, turn: 0, entry: None };
        Engine {
            store,
            memory,
            table,
            base,
            places: (0..PLACES).map(|_| nowhere()).collect(),
            made: HashMap::new(),
            slots: HashMap::new(),
            targets: vec![],
            functions: 1,
            turn: 1,
            kernel: vec![KernelPlace { pc: u64::MAX, count: 0, turn: 0, part: None }; PLACES],
            kernel_turn: 1,
            hot,
            workers: threads.then(|| Workers::new(&engine)),
            engine,
            lists: HashMap::new(),
            pictures: vec![],
        }
    }

    /// The number of the module for a list
    pub fn picture(&mut self, list: List) -> usize {
        if let Some(n) = self.lists.get(&list) {
            return *n;
        }
        if self.pictures.len() == LISTS {
            (self.lists, self.pictures) = (HashMap::new(), vec![]);
        }
        let made = Module::new(&self.engine, fast::wasm(&list)).and_then(|module| {
            let instance = Instance::new(&mut self.store, &module, &[self.memory.into()])?;
            instance.get_typed_func(&mut self.store, "draw")
        });
        self.pictures.push(made.unwrap_or_else(|e| panic!("every list has a module: {e:?}")));
        self.lists.insert(list, self.pictures.len() - 1);
        self.pictures.len() - 1
    }

    /// Lets a module draw. The first parameter counts from the memory of the computer.
    pub fn draw(&mut self, module: usize, (shift, p, q, r, s, t, u, v, w): fast::Parameters) {
        let shift = shift.wrapping_add(RAM_AT as i32);
        let drawn = self.pictures[module].call(&mut self.store, (shift, p, q, r, s, t, u, v, w));
        drawn.unwrap_or_else(|e| panic!("a list can't fail: {e:?}"));
    }

    // SAFETY, for all four: the memory has its largest size from the start, so `base` stays right as long as `store`
    // is there, and only what borrows `self` uses it. `Shared` has only numbers, and the memory starts with zeros.

    pub fn look(&self) -> &Shared {
        unsafe { &*self.base.cast() }
    }

    pub fn shared(&mut self) -> &mut Shared {
        unsafe { &mut *self.base.cast() }
    }

    pub fn ram(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.base.add(RAM_AT), RAM_SIZE as usize) }
    }

    fn before_ram(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.base, RAM_AT) }
    }

    /// The code may be another one now.
    pub fn forget(&mut self) {
        self.turn += 1;
        let slots = SLOTS..SLOTS + self.targets.len() * 4;
        self.before_ram()[slots].fill(0);
        self.before_ram()[INDIRECT..INDIRECT + INDIRECT_ITEMS * 8].fill(0);
    }

    pub fn forget_kernel(&mut self) {
        self.kernel_turn += 1;
        self.before_ram()[JUMPS..JUMPS + JUMP_ITEMS * 16].fill(0);
    }

    /// Whether all that the program uses is in the memory of the computer. The parts don't look at that.
    pub fn usable(&self) -> bool {
        let s = &self.look().state;
        let inside = |at: u64, size: u64| at >= RAM && at - RAM <= RAM_SIZE && size <= RAM_SIZE - (at - RAM);
        // There are 1024 items more in a stack than its length says, and at most a million globals.
        inside(s.memory, s.size)
            && inside(s.stack, (s.most + 1024) * 8)
            && (s.entries == 0 || inside(s.table, s.entries * 8))
            && inside(s.globals, 0)
            && s.globals + (8 << 20) <= RAM + RAM_SIZE
            && inside(s.code, 8)
            && (s.most as i32) >= 0
            && s.fp <= s.sp
            && s.sp < s.most + 1024
    }

    /// Runs the part for this place, if it has one or should get one now.
    pub fn run(&mut self) -> Ran {
        self.collect();
        let s = &self.look().state;
        let (at, fp, height) = (s.at as u32, s.fp as i32, (s.sp - s.fp) as u32);
        let turn = self.turn;
        let place = &mut self.places[at as usize % PLACES];
        if place.at != at || place.height != height {
            *place = Place { at, height, count: 0, turn: 0, entry: None };
        }
        if place.turn != turn {
            place.count += 1;
            if place.count < self.hot {
                return Ran::Not;
            }
            let Some(what) = self.find(Form::Entry(at, height)) else {
                // It takes a while.
                self.places[at as usize % PLACES].count = self.hot / 2;
                return Ran::Not;
            };
            let place = &mut self.places[at as usize % PLACES];
            place.turn = turn;
            place.entry = what.map(|w| if let What::Entry(e) = w { e } else { unreachable!("it is the same form") });
        }
        let Some(entry) = self.places[at as usize % PLACES].entry.clone() else { return Ran::Not };
        let says = entry.call(&mut self.store, (fp, ROOM)).unwrap_or_else(|e| panic!("a part at {at:#x}: {e:?}"));
        match says {
            said::END => Ran::On,
            said::LEAVE => Ran::Leave(self.look().why),
            said::ON if self.look().state.at == at as u64 => Ran::Step,
            said::ON => Ran::On,
            said::MISSING => {
                let slot = self.look().want as usize;
                if let Some(Some(What::Function(n))) = self.find(Form::Function(self.targets[slot])) {
                    self.before_ram()[SLOTS + slot * 4..][..4].copy_from_slice(&n.to_le_bytes());
                }
                Ran::Step
            }
            _ => {
                let (item, shape) = (self.look().want, self.look().shape as u32);
                let (at, link) = (item as u32, (item >> 48) as u32);
                let target = Target { at, params: shape & 0xffff, results: shape >> 16, link };
                if let Some(Some(What::Function(n))) = self.find(Form::Function(target)) {
                    let place = INDIRECT + at as usize % INDIRECT_ITEMS * 8;
                    self.before_ram()[place..][..8].copy_from_slice(&(at as u64 | (n as u64) << 32).to_le_bytes());
                }
                Ran::Step
            }
        }
    }

    /// Runs the part of the kernel for this place, if it has one or should get one now.
    pub fn run_kernel(&mut self) -> Ran {
        self.collect();
        let pc = self.look().state.pc;
        let (n, turn) = ((pc >> 1) as usize % PLACES, self.kernel_turn);
        if self.kernel[n].pc != pc {
            self.kernel[n] = KernelPlace { pc, count: 0, turn: 0, part: None };
        }
        if self.kernel[n].turn != turn {
            self.kernel[n].count += 1;
            if self.kernel[n].count < self.hot {
                return Ran::Not;
            }
            let Some(what) = self.find(Form::Kernel(pc)) else {
                self.kernel[n].count = self.hot / 2;
                return Ran::Not;
            };
            self.kernel[n].turn = turn;
            self.kernel[n].part = None;
            if let Some(What::Kernel(part, number)) = what {
                self.kernel[n].part = Some(part);
                let item = JUMPS + (pc >> 1) as usize % JUMP_ITEMS * 16;
                self.before_ram()[item..][..8].copy_from_slice(&pc.to_le_bytes());
                self.before_ram()[item + 8..][..4].copy_from_slice(&number.to_le_bytes());
            }
        }
        let Some(part) = &self.kernel[n].part else { return Ran::Not };
        match part.call(&mut self.store, ()).unwrap_or_else(|e| panic!("a part at {pc:#x}: {e:?}")) {
            said::STEP => Ran::Step,
            _ => Ran::On,
        }
    }

    /// Takes what the other threads have compiled.
    fn collect(&mut self) {
        while let Some(workers) = self.workers.as_mut().filter(|w| !w.waiting.is_empty()) {
            let Ok((form, from, module)) = workers.ready.try_recv() else { return };
            workers.waiting.remove(&form);
            let what = module.and_then(|m| self.start(&m, form));
            self.made.entry(form).or_default().push(Made { from, what });
        }
    }

    /// The part for this code, which is made if it isn't there yet. Nothing if that takes a while, and nothing inside if there
    /// can't be one.
    fn find(&mut self, form: Form) -> Option<Option<What>> {
        let kernel = matches!(form, Form::Kernel(_));
        let start = if kernel { 0 } else { (self.look().state.code - RAM) as usize };
        // SAFETY: as above, and nothing writes to the memory while `units` is used.
        let units =
            Units { ram: unsafe { std::slice::from_raw_parts(self.base.add(RAM_AT), RAM_SIZE as usize) }, start };
        let same = |m: &&Made| {
            m.from.iter().all(|(at, all)| all.iter().enumerate().all(|(i, u)| units.get(at + i as u32) == Some(*u)))
        };
        if let Some(made) = self.made.get(&form).and_then(|all| all.iter().find(same)) {
            return Some(made.what.clone());
        }
        if self.workers.as_ref().is_some_and(|w| w.waiting.contains(&form)) {
            return None;
        }
        let mut slots = |t: Target| {
            *self.slots.entry(t).or_insert_with(|| {
                self.targets.push(t);
                self.targets.len() as u32 - 1
            })
        };
        let part = part(&units, form, &mut slots).filter(|_| self.targets.len() <= SLOT_ITEMS);
        let made = match (part, &mut self.workers) {
            (Some(part), Some(workers)) => {
                workers.waiting.insert(form);
                let _ = workers.send.send((form, part));
                return None;
            }
            (Some(part), None) => {
                let what = compile(&self.engine, &part.wasm).and_then(|m| self.start(&m, form));
                Made { from: part.from, what }
            }
            (None, _) => {
                // It is about the code at its start, which could be another one later.
                let at = match form {
                    Form::Function(Target { at, .. }) | Form::Entry(at, _) => at,
                    Form::Kernel(pc) => (pc.wrapping_sub(RAM) / 2) as u32,
                };
                let first = (at..at.saturating_add(4)).filter_map(|at| units.get(at)).collect();
                Made { from: vec![(at, first)], what: None }
            }
        };
        let what = made.what.clone();
        self.made.entry(form).or_default().push(made);
        Some(what)
    }

    fn start(&mut self, module: &Module, form: Form) -> Option<What> {
        let instance = Instance::new(&mut self.store, module, &[self.memory.into(), self.table.into()]).ok()?;
        let function: Func = instance.get_func(&mut self.store, "part")?;
        if let Form::Entry(..) = form {
            return Some(What::Entry(function.typed(&self.store).ok()?));
        }
        let n = self.functions;
        if n as u64 == self.table.size(&self.store) {
            self.table.grow(&mut self.store, n as u64, Ref::Func(None)).ok()?;
        }
        self.table.set(&mut self.store, n as u64, Ref::Func(Some(function))).ok()?;
        self.functions += 1;
        Some(match form {
            Form::Kernel(_) => What::Kernel(function.typed(&self.store).ok()?, n),
            _ => What::Function(n),
        })
    }
}
