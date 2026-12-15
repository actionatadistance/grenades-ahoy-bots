//! The `.wasm` side of a bot (what `export!` wires up): the bot lives
//! here between calls; views arrive as bytes the engine wrote into
//! `ga_alloc`'s buffer, orders leave as bytes in this module's out
//! buffer, and world queries go out through the `ga` imports.

use std::cell::RefCell;

use crate::wire::{decode, encode};
use crate::{Bot, InfantryView, Material, Queries, Query, Rng, TanksView, Vec3, World};

#[link(wasm_import_module = "ga")]
extern "C" {
    fn height_at(x: f32, z: f32) -> f32;
    /// -1 for no block, else the material's index.
    fn block(ix: i32, iy: i32, iz: i32) -> i32;
    /// Ask an encoded `Query`; the answer is written to `out` if it fits
    /// in `cap` bytes. Returns the answer's length either way.
    fn query(ptr: *const u8, len: u32, out: *mut u8, cap: u32) -> u32;
}

struct State {
    bot: Option<Box<dyn Bot>>,
    rng: Rng,
    input: Vec<u8>,
    output: Vec<u8>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State { bot: None, rng: Rng::new(1), input: Vec::new(), output: Vec::new() });
}

pub fn alloc(n: u32) -> u32 {
    STATE.with_borrow_mut(|s| {
        s.input.clear();
        s.input.resize(n as usize, 0);
        s.input.as_mut_ptr() as u32
    })
}

pub fn init<B: Bot + Default + 'static>(seed: u32) {
    STATE.with_borrow_mut(|s| {
        s.bot = Some(Box::new(B::default()));
        s.rng = Rng::new(seed);
    })
}

fn out(s: &mut State, bytes: Vec<u8>) -> u64 {
    s.output = bytes;
    ((s.output.as_ptr() as u64) << 32) | s.output.len() as u64
}

pub fn name() -> u64 {
    STATE.with_borrow_mut(|s| {
        let n = s.bot.as_ref().map_or("wasm", |b| b.name()).as_bytes().to_vec();
        out(s, n)
    })
}

pub fn tanks(ptr: u32, len: u32) -> u64 {
    STATE.with_borrow_mut(|s| {
        debug_assert_eq!(ptr as usize, s.input.as_ptr() as usize);
        let view: TanksView = decode(&s.input[..len as usize]).expect("tanks view");
        let world = World::new(&Host);
        let State { bot, rng, .. } = s;
        let orders = bot.as_mut().map(|b| b.tanks(&view, &world, rng)).unwrap_or_default();
        out(s, encode(&orders))
    })
}

pub fn infantry(ptr: u32, len: u32) -> u64 {
    STATE.with_borrow_mut(|s| {
        debug_assert_eq!(ptr as usize, s.input.as_ptr() as usize);
        let view: InfantryView = decode(&s.input[..len as usize]).expect("infantry view");
        let world = World::new(&Host);
        let State { bot, rng, .. } = s;
        let orders = bot.as_mut().map(|b| b.infantry(&view, &world, rng)).unwrap_or_default();
        out(s, encode(&orders))
    })
}

/// The engine, through the imports.
struct Host;

impl Host {
    fn ask<T: crate::wire::Wire>(&self, q: Query) -> T {
        let q = encode(&q);
        let mut buf = vec![0u8; 256];
        loop {
            let n = unsafe { query(q.as_ptr(), q.len() as u32, buf.as_mut_ptr(), buf.len() as u32) } as usize;
            if n <= buf.len() {
                return decode(&buf[..n]).expect("query answer");
            }
            buf.resize(n, 0);
        }
    }
}

impl Queries for Host {
    fn height_at(&self, x: f32, z: f32) -> f32 {
        unsafe { height_at(x, z) }
    }
    fn normal_at(&self, x: f32, z: f32) -> Vec3 {
        self.ask(Query::Normal(x, z))
    }
    fn block(&self, ix: i32, iy: i32, iz: i32) -> Option<Material> {
        let m = unsafe { block(ix, iy, iz) };
        (m >= 0).then(|| decode(&[m as u8])).flatten()
    }
    fn los_clear(&self, from: Vec3, to: Vec3) -> bool {
        self.ask(Query::Los(from, to))
    }
    fn sight_clear(&self, from: Vec3, to: Vec3) -> bool {
        self.ask(Query::Sight(from, to))
    }
    fn surface_below(&self, x: f32, z: f32, y: f32) -> f32 {
        self.ask(Query::Surface(x, z, y))
    }
    fn find_path(&self, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
        self.ask(Query::Path(from, to))
    }
}
