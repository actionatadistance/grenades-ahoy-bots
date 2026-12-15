//! # ga-bot — write a GRENADES AHOY bot
//!
//! A bot commands one whole side. Every tick it gets a VIEW of what its
//! side can know (its own units, the match's public state, and only the
//! enemies its own units have seen), may ask the [`World`] about the
//! ground (heights, blocks, lines of sight, paths), and returns ORDERS for
//! its units. The engine owns perception, the rules and the physics.
//!
//! ```ignore
//! use ga_bot::*;
//!
//! #[derive(Default)]
//! pub struct MyBot;
//!
//! impl Bot for MyBot {
//!     fn name(&self) -> &'static str { "mybot" }
//!     fn tanks(&mut self, view: &TanksView, world: &World, rng: &mut Rng) -> Vec<(UnitId, HullCmd)> { ... }
//!     fn infantry(&mut self, view: &InfantryView, world: &World, rng: &mut Rng) -> InfantryOrders { ... }
//! }
//!
//! ga_bot::export!(MyBot);
//! ```
//!
//! The same crate builds two ways:
//! - `cargo build --release --target wasm32-unknown-unknown` makes a
//!   `.wasm` the released `sim`, `tourney` and `game` load
//!   (`BRAIN_BLUE=wasm:target/wasm32-unknown-unknown/release/mybot.wasm`)
//!   — test locally against the league's bots;
//! - submitted as SOURCE to the league, the judge compiles it straight into
//!   the engine (no wasm involved).

pub use glam::{Vec2, Vec3};

pub mod config;
pub mod rng;
pub mod wire;

#[cfg(target_arch = "wasm32")]
#[doc(hidden)]
pub mod guest;

pub use config::{GameMode, GrenadeType};
pub use rng::Rng;

use wire::{wire_enum, wire_struct, Wire};

/// A unit (a soldier or a hull) — the same id every tick while it lives
/// (a soldier keeps his through respawns).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnitId(pub u64);

impl Wire for UnitId {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out)
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        u64::take(inp).map(UnitId)
    }
}

/// One side's commander. Implement the modes you play; a mode you don't
/// leaves your units without orders (they idle).
pub trait Bot {
    fn name(&self) -> &'static str;
    /// Tanks mode: one order per hull of the company.
    fn tanks(&mut self, _view: &TanksView, _world: &World, _rng: &mut Rng) -> Vec<(UnitId, HullCmd)> {
        Vec::new()
    }
    /// The infantry modes (tdm, koth, conquest, assault, zombie): one
    /// order per living soldier (or zombie), and per hull the side has
    /// there (the attackers' assault gun).
    fn infantry(&mut self, _view: &InfantryView, _world: &World, _rng: &mut Rng) -> InfantryOrders {
        InfantryOrders::default()
    }
}

// ---------------------------------------------------------------- world

/// What a block is made of (it decides how hard it is to break: glass
/// shatters at a glance, beams hardly at all).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Material {
    Brick,
    Plaster,
    Wood,
    Stone,
    Roof,
    Glass,
    Beam,
    Panel,
    Asphalt,
}
wire_enum!(Material { Brick, Plaster, Wood, Stone, Roof, Glass, Beam, Panel, Asphalt });

/// Questions about the ground the engine answers (it implements this; a
/// bot only uses it through [`World`]).
pub trait Queries {
    fn height_at(&self, x: f32, z: f32) -> f32;
    fn normal_at(&self, x: f32, z: f32) -> Vec3;
    fn block(&self, ix: i32, iy: i32, iz: i32) -> Option<Material>;
    fn los_clear(&self, from: Vec3, to: Vec3) -> bool;
    fn sight_clear(&self, from: Vec3, to: Vec3) -> bool;
    fn surface_below(&self, x: f32, z: f32, y: f32) -> f32;
    fn find_path(&self, from: Vec3, to: Vec3) -> Option<Vec<Vec3>>;
}

/// The ground as it stands this tick: terrain (cratered), blocks (what's
/// left of the buildings), trees (tanks mode).
///
/// The grid: block cell `(ix, iy, iz)` fills `[ix, ix+1) x [iy, iy+1) x
/// [iz, iz+1)` metres; the world is centred on the origin; yaw 0 faces -z.
pub struct World<'a> {
    q: &'a dyn Queries,
}

impl<'a> World<'a> {
    pub fn new(q: &'a dyn Queries) -> Self {
        Self { q }
    }
    /// Ground height at (x, z).
    pub fn height_at(&self, x: f32, z: f32) -> f32 {
        self.q.height_at(x, z)
    }
    /// The ground's unit normal at (x, z).
    pub fn normal_at(&self, x: f32, z: f32) -> Vec3 {
        self.q.normal_at(x, z)
    }
    /// The block in a cell, if there is one.
    pub fn block(&self, ix: i32, iy: i32, iz: i32) -> Option<Material> {
        self.q.block(ix, iy, iz)
    }
    pub fn has(&self, ix: i32, iy: i32, iz: i32) -> bool {
        self.block(ix, iy, iz).is_some()
    }
    /// Is the point inside a block?
    pub fn solid_at(&self, p: Vec3) -> bool {
        self.has(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32)
    }
    /// No ground or block on the segment (what a man's eye or a grenade's
    /// straight line needs).
    pub fn los_clear(&self, from: Vec3, to: Vec3) -> bool {
        self.q.los_clear(from, to)
    }
    /// `los_clear`, and no tree crown, hulk or smoke on it either (a tank
    /// crew's line of sight; the same as `los_clear` off the tanks field).
    pub fn sight_clear(&self, from: Vec3, to: Vec3) -> bool {
        self.q.sight_clear(from, to)
    }
    /// What something aimed at (x, z) lands on from height `y`: the highest
    /// block top at or below `y`, else the ground.
    pub fn surface_below(&self, x: f32, z: f32, y: f32) -> f32 {
        self.q.surface_below(x, z, y)
    }
    /// A walking route round walls (A* over 1 m columns, string-pulled into
    /// a few waypoints), or `None` if there is no way.
    pub fn find_path(&self, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
        self.q.find_path(from, to)
    }
}

/// The launch velocity that carries a grenade from `from` to `to` in
/// exactly `t` seconds (with the fuse at `t`, it bursts on arrival).
pub fn solve_throw_for_time(from: Vec3, to: Vec3, t: f32) -> Vec3 {
    use config::GRAVITY;
    Vec3::new((to.x - from.x) / t, (to.y - from.y) / t + GRAVITY * t * 0.5, (to.z - from.z) / t)
}

/// The direction to throw at `speed` to reach `to` (the lobbed arc if
/// `high`), or `None` if it's out of reach.
pub fn solve_throw_dir(from: Vec3, to: Vec3, speed: f32, high: bool) -> Option<Vec3> {
    use config::GRAVITY;
    let (dx, dz) = (to.x - from.x, to.z - from.z);
    let d = (dx * dx + dz * dz).sqrt();
    if d < 0.01 {
        return None;
    }
    let dy = to.y - from.y;
    let s2 = speed * speed;
    let disc = s2 * s2 - GRAVITY * (GRAVITY * d * d + 2.0 * dy * s2);
    if disc < 0.0 {
        return None;
    }
    let root = disc.sqrt();
    let tan = if high { (s2 + root) / (GRAVITY * d) } else { (s2 - root) / (GRAVITY * d) };
    let th = tan.atan();
    Some(Vec3::new(dx / d * th.cos(), th.sin(), dz / d * th.cos()))
}

/// An angle wrapped into -pi..pi.
pub fn wrap_angle(mut a: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    while a > PI {
        a -= TAU;
    }
    while a < -PI {
        a += TAU;
    }
    a
}

// ---------------------------------------------------------------- tanks

/// What a tanks-mode bot knows this tick.
#[derive(Clone, Debug, Default)]
pub struct TanksView {
    pub team: u8,
    pub dt: f32,
    pub time: f32,
    /// Half the field's width (it runs -half..half in x and z).
    pub half: f32,
    /// Public match state: forming-up grounds, hulls left, the clock,
    /// seconds since anyone was lost (`quiet`).
    pub homes: [Vec3; 2],
    pub alive: [u32; 2],
    pub quiet: f32,
    pub time_left: f32,
    /// The company's picture: every enemy hull any of its crews has seen
    /// (or seen fire), where and how long ago.
    pub contacts: Vec<Spot>,
    /// The company, by id.
    pub hulls: Vec<OwnHull>,
}
wire_struct!(TanksView { team, dt, time, half, homes, alive, quiet, time_left, contacts, hulls });

impl TanksView {
    /// How hard the company might press, 0..1: the stalemate clock plus
    /// its edge in numbers (the house brains use it).
    pub fn pressure(&self) -> f32 {
        let t = self.team as usize;
        let odds = self.alive[t] as f32 / self.alive[1 - t].max(1) as f32 - 1.0;
        (self.quiet / config::armor::STALEMATE + odds).clamp(0.0, 1.0)
    }
}

/// An enemy hull in the company's picture.
#[derive(Clone, Copy, Debug, Default)]
pub struct Spot {
    pub id: UnitId,
    pub pos: Vec3,
    pub yaw: f32,
    /// Seconds since it was seen.
    pub age: f32,
}
wire_struct!(Spot { id, pos, yaw, age });

/// One of the company's own hulls.
#[derive(Clone, Debug, Default)]
pub struct OwnHull {
    pub id: UnitId,
    pub name: String,
    pub pos: Vec3,
    pub yaw: f32,
    pub hp: f32,
    /// Seconds until the gun is loaded (<= 0: loaded).
    pub cooldown: f32,
    /// Where the turret points (world yaw).
    pub turret: f32,
    pub platoon: usize,
    pub slot: usize,
    /// The hull its crew is tracking (your last order), how well it has
    /// read his motion (s; `config::armor::TRACK_TIME` = full lead) and how
    /// much of him the last look showed (mrad^2).
    pub track: Option<UnitId>,
    pub tracked: f32,
    pub seen_area: f32,
    /// The crew looked this tick: `in_view` is fresh.
    pub looked: bool,
    /// What its last look showed, and every enemy this crew has ever seen.
    pub in_view: Vec<InView>,
    pub saw: Vec<UnitId>,
}
wire_struct!(OwnHull { id, name, pos, yaw, hp, cooldown, turret, platoon, slot, track, tracked, seen_area, looked, in_view, saw });

/// One enemy hull in a crew's sight.
#[derive(Clone, Copy, Debug, Default)]
pub struct InView {
    pub id: UnitId,
    pub pos: Vec3,
    pub yaw: f32,
    /// How battered he looks (his hp).
    pub hp: f32,
    pub dist: f32,
    /// Visible area (mrad^2); under `config::armor::SEE` he was only
    /// marked by his gun's flash.
    pub area: f32,
}
wire_struct!(InView { id, pos, yaw, hp, dist, area });

/// What the gun does.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Aim {
    /// Lay on the tracked hull (the part that shows, led by as much of his
    /// motion as the crew has read).
    Tracked,
    /// Lay on a point.
    Point(Vec3),
    /// Leave the turret where it is.
    #[default]
    Hold,
}

impl Wire for Aim {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Aim::Tracked => out.push(0),
            Aim::Point(p) => {
                out.push(1);
                p.put(out)
            }
            Aim::Hold => out.push(2),
        }
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        match u8::take(inp)? {
            0 => Some(Aim::Tracked),
            1 => Some(Aim::Point(Vec3::take(inp)?)),
            2 => Some(Aim::Hold),
            _ => None,
        }
    }
}

/// One hull's orders.
#[derive(Clone, Copy, Debug)]
pub struct HullCmd {
    /// Ground to drive to.
    pub goal: Vec3,
    /// Drive at cruising speed (1.6x, when the goal is 30 m+ off).
    pub cruise: bool,
    /// The enemy hull to keep the sight on (looked at every scan, his
    /// motion read for lead).
    pub track: Option<UnitId>,
    pub aim: Aim,
    /// Fire when loaded and laid. In tanks mode the engine refuses a round
    /// at a tracked hull with less than `config::armor::FIRE` of him
    /// showing, and at a point where no enemy in the picture could be.
    pub fire: bool,
    /// How close to the goal counts as there.
    pub standoff: f32,
    /// Area fire at a fixed, known point (infantry modes: the engine lofts
    /// it over whatever's in the way).
    pub bombard: bool,
}
wire_struct!(HullCmd { goal, cruise, track, aim, fire, standoff, bombard });

impl Default for HullCmd {
    fn default() -> Self {
        Self { goal: Vec3::ZERO, cruise: true, track: None, aim: Aim::Hold, fire: false, standoff: 2.5, bombard: false }
    }
}

// ------------------------------------------------------------- infantry

/// What an infantry bot knows this tick.
#[derive(Clone, Debug, Default)]
pub struct InfantryView {
    pub team: u8,
    pub dt: f32,
    pub mode: GameMode,
    /// The side's own soldiers (not a human player, not the turning), by
    /// id, living and dead.
    pub units: Vec<Unit>,
    /// The side's own men as they are, and the enemies in its PICTURE
    /// where they were last seen (`age` s ago; heard ones too).
    pub fighters: Vec<Seen>,
    /// Live grenades: where, and fuse left.
    pub grenades: Vec<(Vec3, f32)>,
    /// The side's own hulls (the assault gun), and every enemy hull any of
    /// its men can see.
    pub hulls: Vec<TankBody>,
    pub enemy_hulls: Vec<Vec3>,
    /// The map's fixtures: house spawns (zombie lairs), roof routes (each a
    /// climb: stair foot .. roof), rocket mounts and defensive posts.
    pub spawns: Vec<Vec3>,
    pub perches: Vec<Vec<Vec3>>,
    pub emplacements: Vec<Emplacement>,
    pub stations: Vec<Station>,
    /// The mode's public state (whichever is running).
    pub koth: Option<KothState>,
    pub conquest: Option<ConquestState>,
    pub assault: Option<AssaultState>,
    pub zombie: Option<ZombieState>,
}
wire_struct!(InfantryView { team, dt, mode, units, fighters, grenades, hulls, enemy_hulls, spawns, perches, emplacements, stations, koth, conquest, assault, zombie });

/// One of the side's own soldiers.
#[derive(Clone, Debug, Default)]
pub struct Unit {
    pub id: UnitId,
    pub body: Body,
    pub pos: Vec3,
    pub zombie: bool,
}
wire_struct!(Unit { id, body, pos, zombie });

/// A soldier's body as the engine has it.
#[derive(Clone, Debug, Default)]
pub struct Body {
    pub name: String,
    pub team: u8,
    pub vel: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub hp: f32,
    pub max_hp: f32,
    pub alive: bool,
    pub respawn_timer: f32,
    /// Seconds until his throwing arm is ready (<= 0: ready).
    pub cooldown: f32,
    pub since_damage: f32,
    pub kills: u32,
    pub deaths: u32,
    pub thrown: u32,
    pub melee_cd: f32,
    /// The assault muster slot's angle (the engine's; you may use it).
    pub muster_angle: f32,
}
wire_struct!(Body { name, team, vel, yaw, pitch, on_ground, hp, max_hp, alive, respawn_timer, cooldown, since_damage, kills, deaths, thrown, melee_cd, muster_angle });

/// A fighter on the field (an enemy: as last seen).
#[derive(Clone, Copy, Debug, Default)]
pub struct Seen {
    pub id: UnitId,
    pub team: u8,
    pub pos: Vec3,
    pub vel: Vec3,
    pub alive: bool,
    /// Seconds since he was last seen (0 for the side's own).
    pub age: f32,
}
wire_struct!(Seen { id, team, pos, vel, alive, age });

/// One of the side's hulls in an infantry mode.
#[derive(Clone, Copy, Debug, Default)]
pub struct TankBody {
    pub id: UnitId,
    pub pos: Vec3,
    pub yaw: f32,
    pub hp: f32,
    pub turret: f32,
    /// Seconds until loaded (<= 0: loaded).
    pub cooldown: f32,
    /// Seconds it's been unable to advance, and its tilt.
    pub blocked: f32,
    pub pitch: f32,
    pub roll: f32,
}
wire_struct!(TankBody { id, pos, yaw, hp, turret, cooldown, blocked, pitch, roll });

/// A rocket mount: where, the climb to it, which way it faces, who's on it.
#[derive(Clone, Debug, Default)]
pub struct Emplacement {
    pub pos: Vec3,
    pub route: Vec<Vec3>,
    pub face: Vec3,
    pub aim: Vec3,
    pub occupant: Option<UnitId>,
    pub cooldown: f32,
    pub alive: bool,
}
wire_struct!(Emplacement { pos, route, face, aim, occupant, cooldown, alive });

/// A defensive post (assault).
#[derive(Clone, Copy, Debug, Default)]
pub struct Station {
    pub base: usize,
    pub pos: Vec3,
}
wire_struct!(Station { base, pos });

#[derive(Clone, Debug, Default)]
pub struct KothState {
    pub flag_pos: Vec3,
    pub owner: Option<u8>,
    pub hold: [f32; 2],
    pub winner: Option<u8>,
    pub captures: u32,
    pub wave_timer: f32,
}
wire_struct!(KothState { flag_pos, owner, hold, winner, captures, wave_timer });

#[derive(Clone, Copy, Debug, Default)]
pub struct CapPoint {
    pub pos: Vec3,
    pub owner: Option<u8>,
    /// Counts down to the next revive this point grants its owner.
    pub revive_timer: f32,
}
wire_struct!(CapPoint { pos, owner, revive_timer });

#[derive(Clone, Debug, Default)]
pub struct ConquestState {
    pub points: Vec<CapPoint>,
    pub score: [f32; 2],
    pub winner: Option<u8>,
    pub captures: u32,
}
wire_struct!(ConquestState { points, score, winner, captures });

#[derive(Clone, Debug, Default)]
pub struct AssaultState {
    /// Each flag and whether it has fallen; `front` is the one in play.
    pub flags: Vec<(Vec3, bool)>,
    pub front: usize,
    pub setup_left: f32,
    pub wave_timer: f32,
    pub blue_wave: f32,
    pub time_left: f32,
    pub winner: Option<u8>,
    pub captures: u32,
}
wire_struct!(AssaultState { flags, front, setup_left, wave_timer, blue_wave, time_left, winner, captures });

#[derive(Clone, Debug, Default)]
pub struct ZombieState {
    pub nodes: Vec<Vec3>,
    pub target: usize,
    pub advance_in: Option<f32>,
    pub mustered: bool,
    pub winner: Option<u8>,
    pub secured: u32,
    pub bites: u64,
    pub turned: u32,
    pub squad: usize,
}
wire_struct!(ZombieState { nodes, target, advance_in, mustered, winner, secured, bites, turned, squad });

/// An infantry bot's orders.
#[derive(Clone, Debug, Default)]
pub struct InfantryOrders {
    pub fighters: Vec<(UnitId, FighterCmd)>,
    pub hulls: Vec<(UnitId, HullCmd)>,
}
wire_struct!(InfantryOrders { fighters, hulls });

/// A throw, as the engine will make it: only if the man is alive and his
/// arm is ready, from within reach of him; `recover` is extra time before
/// he's ready again.
#[derive(Clone, Copy, Debug)]
pub struct ThrowCmd {
    pub origin: Vec3,
    pub dir: Vec3,
    pub speed: f32,
    pub gtype: GrenadeType,
    pub fuse: f32,
    pub recover: f32,
}
wire_struct!(ThrowCmd { origin, dir, speed, gtype, fuse, recover });

/// One soldier's orders for this tick.
#[derive(Clone, Copy, Debug, Default)]
pub struct FighterCmd {
    /// Where he walks and how fast (capped by the engine), where he looks.
    pub wish_dir: Vec3,
    pub wish_speed: f32,
    pub yaw: f32,
    pub pitch: f32,
    /// Hop (only off the ground); a zombie's leap off a height.
    pub jump: bool,
    pub leap: Option<Vec3>,
    pub throw: Option<ThrowCmd>,
    /// A punch: from, direction (the engine's melee cooldown applies).
    pub melee: Option<(Vec3, Vec3)>,
    /// Pose hints for the render: squared up with an enemy; a throw being
    /// lined up.
    pub engaged: bool,
    pub winding_up: bool,
    /// Seated at a rocket mount: fire it at this point (lead included; the
    /// engine adds the launcher's scatter and waits out its reload).
    pub mount_fire: Option<Vec3>,
}
wire_struct!(FighterCmd { wish_dir, wish_speed, yaw, pitch, jump, leap, throw, melee, engaged, winding_up, mount_fire });

wire_enum!(GameMode { Deathmatch, Koth, Conquest, Assault, Zombie, Tanks });
wire_enum!(GrenadeType { Frag, Cluster, Child, Rocket, Shell });

impl Default for GameMode {
    fn default() -> Self {
        GameMode::Deathmatch
    }
}

/// Make the crate a `.wasm` bot: `ga_bot::export!(MyBot);` (`MyBot:
/// Bot + Default`). Does nothing in a native build — the judge compiles
/// the same crate into the engine.
#[macro_export]
macro_rules! export {
    ($t:ty) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            #[no_mangle]
            pub extern "C" fn ga_alloc(n: u32) -> u32 {
                $crate::guest::alloc(n)
            }
            #[no_mangle]
            pub extern "C" fn ga_init(seed: u32) {
                $crate::guest::init::<$t>(seed)
            }
            #[no_mangle]
            pub extern "C" fn ga_name() -> u64 {
                $crate::guest::name()
            }
            #[no_mangle]
            pub extern "C" fn ga_tanks(ptr: u32, len: u32) -> u64 {
                $crate::guest::tanks(ptr, len)
            }
            #[no_mangle]
            pub extern "C" fn ga_infantry(ptr: u32, len: u32) -> u64 {
                $crate::guest::infantry(ptr, len)
            }
        };
    };
}

/// What a `.wasm` bot asks the engine besides the two direct calls
/// (height, block) — the wire format of [`Queries`]. Engine side only.
#[doc(hidden)]
pub enum Query {
    Normal(f32, f32),
    Los(Vec3, Vec3),
    Sight(Vec3, Vec3),
    Surface(f32, f32, f32),
    Path(Vec3, Vec3),
}

impl Wire for Query {
    fn put(&self, out: &mut Vec<u8>) {
        match *self {
            Query::Normal(x, z) => (0u8, (x, z)).put(out),
            Query::Los(a, b) => (1u8, (a, b)).put(out),
            Query::Sight(a, b) => (2u8, (a, b)).put(out),
            Query::Surface(x, z, y) => (3u8, (x, z, y)).put(out),
            Query::Path(a, b) => (4u8, (a, b)).put(out),
        }
    }
    fn take(inp: &mut &[u8]) -> Option<Self> {
        Some(match u8::take(inp)? {
            0 => {
                let (x, z) = Wire::take(inp)?;
                Query::Normal(x, z)
            }
            1 => {
                let (a, b) = Wire::take(inp)?;
                Query::Los(a, b)
            }
            2 => {
                let (a, b) = Wire::take(inp)?;
                Query::Sight(a, b)
            }
            3 => {
                let (x, z, y) = Wire::take(inp)?;
                Query::Surface(x, z, y)
            }
            4 => {
                let (a, b) = Wire::take(inp)?;
                Query::Path(a, b)
            }
            _ => return None,
        })
    }
}

impl Query {
    /// The engine's answer, encoded.
    #[doc(hidden)]
    pub fn answer(&self, q: &dyn Queries) -> Vec<u8> {
        match *self {
            Query::Normal(x, z) => wire::encode(&q.normal_at(x, z)),
            Query::Los(a, b) => wire::encode(&q.los_clear(a, b)),
            Query::Sight(a, b) => wire::encode(&q.sight_clear(a, b)),
            Query::Surface(x, z, y) => wire::encode(&q.surface_below(x, z, y)),
            Query::Path(a, b) => wire::encode(&q.find_path(a, b)),
        }
    }
}
