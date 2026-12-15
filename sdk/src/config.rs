//! GENERATED — a copy of the engine's `config.rs` (every tuning constant
//! of the game), refreshed with each SDK release. Read, don't edit.

//! All gameplay tuning constants live here. The autonomous iteration loop
//! (see CLAUDE.md) should tweak these and re-run `cargo run --bin sim`.

pub const GRAVITY: f32 = 17.0;
pub const TERRAIN_CELLS: usize = 224; // world is 224x224 meters
pub const TERRAIN_CELL: f32 = 1.0;
/// Terrain can never be excavated more than this below its original
/// height — repeated bombardment saturates instead of digging caverns.
pub const MAX_EXCAVATION: f32 = 1.8;
/// ...nor piled higher than this above it (crater rims, rubble mounds).
pub const MAX_BUILDUP: f32 = 2.5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GameMode {
    Deathmatch,
    Koth,
    Conquest,
    Assault,
    /// Survivors (blue, grenades) escort themselves down a 15-node road;
    /// a melee-only horde (red) pours out of the houses along it.
    Zombie,
    /// Armor battle: two tank companies (no infantry) on a big rough
    /// field broken by forest. Last company with a hull left wins.
    Tanks,
}

pub mod fighter {
    pub const HP: f32 = 100.0;
    pub const RADIUS: f32 = 0.42;
    pub const EYE: f32 = 1.62;
    pub const WALK_SPEED: f32 = 6.0;
    pub const SPRINT_SPEED: f32 = 8.5;
    pub const BOT_SPEED: f32 = 5.4;
    pub const JUMP_VEL: f32 = 7.2;
    pub const ACCEL_GROUND: f32 = 40.0;
    pub const ACCEL_AIR: f32 = 8.0;
    pub const STEP_HEIGHT: f32 = 0.55;
    pub const RESPAWN_DELAY: f32 = 3.0;
    pub const REGEN_RATE: f32 = 3.0;
    pub const REGEN_DELAY: f32 = 6.0;
    /// A punch: damage, reach from the eye, and the bots' swing cadence.
    pub const MELEE_DAMAGE: f32 = 25.0;
    pub const MELEE_REACH: f32 = 1.9;
    pub const MELEE_COOLDOWN: f32 = 0.6;
    /// A side's PICTURE (what its brain is told of the enemy): an enemy
    /// is SEEN when any of its living men has a clear line eye to eye
    /// inside `SIGHT_RANGE`, HEARD inside `HEAR`, and remembered where
    /// last seen for `MEMORY` s. Each enemy is looked for every
    /// `LOOK_TICKS` ticks (staggered).
    pub const SIGHT_RANGE: f32 = 120.0;
    pub const HEAR: f32 = 8.0;
    pub const MEMORY: f32 = 8.0;
    pub const LOOK_TICKS: u64 = 15;
}

pub mod throw_cfg {
    pub const SPEED_MIN: f32 = 10.0;
    pub const SPEED_MAX: f32 = 34.0;
    pub const CHARGE_TIME: f32 = 1.1;
    pub const PLAYER_COOLDOWN: f32 = 0.55;
    pub const CLUSTER_COOLDOWN: f32 = 1.4;
    pub const BOT_SPEED: f32 = 30.0;
    pub const RESTITUTION: f32 = 0.42;
    pub const FRICTION: f32 = 0.72;
    pub const PROJ_RADIUS: f32 = 0.14;
    /// Grenades detonate early when passing this close to an enemy chest.
    pub const PROXIMITY_FUSE: f32 = 1.3;
}

/// Bot CAPABILITIES — fair, physical, shared by both sides. Per-side
/// STRATEGY (spacing, engagement bands, lob usage, objective shaping)
/// lives in `ai_prefs` and is what the adversarial tuning agents edit.
pub mod ai_cfg {
    pub const SIGHT: f32 = 85.0;
    pub const THROW_MIN: f32 = 6.0;
    pub const THROW_MAX: f32 = 44.0;
    /// A throw held for mates in the blast turns into a charge (fists)
    /// when the enemy is this close.
    pub const CLOSE_QUARTERS: f32 = 12.0;
    pub const CD_MIN: f32 = 1.1;
    pub const CD_MAX: f32 = 2.2;
    // Meters of scatter per meter of distance. 0.20 -> 0.25 when throws
    // stopped failing on their fuse (thrower velocity + surface-snapped
    // aim): the same grenades started landing, and conquest captures
    // fell ~27% from the jump in lethality.
    pub const AIM_ERR: f32 = 0.25;
    pub const FEAR_RADIUS: f32 = 5.5;
    pub const FEAR_FUSE: f32 = 1.1; // only flee grenades this close to popping
    /// Aim error multiplier when throwing blind (no line of sight).
    pub const BLIND_ERR_MUL: f32 = 2.2;
    pub const THINK_MIN: f32 = 0.18;
    pub const THINK_MAX: f32 = 0.4;
    /// Soft off-ramp for wedged bots: this long without gaining ground or
    /// engaging an enemy and the bot drops a grenade at its own feet —
    /// fleeing the sizzle unsticks it, or the blast clears the obstruction.
    pub const FUTILITY_FUSE: f32 = 20.0;
    /// Seconds without getting a metre closer to the move target before a
    /// bot starts punching out the blocks between it and the target.
    pub const DIG_AFTER: f32 = 6.0;
    /// Moving this far from the last anchor counts as progress.
    pub const FUTILITY_PROGRESS: f32 = 2.0;
}

pub mod conquest {
    /// Point-seconds to win (each held point scores 1/s).
    pub const SCORE_TO_WIN: f32 = 1200.0;
    /// Every held point revives one dead teammate this often.
    pub const REVIVE_PERIOD: f32 = 5.0;
    pub const TOUCH_RADIUS: f32 = 3.0;
}

pub mod assault {
    /// Grace period before the attack may advance: defenders man their
    /// stations and mounts unmolested — also a clean isolated test of
    /// the defensive AI defaults.
    pub const SETUP_TIME: f32 = 25.0;
    /// Defender reinforcement waves at the front flag. Was 10s while the
    /// defense stood in knots that single blasts erased; once it spread
    /// out (reserve posts, summed separation) it held ~35% longer, and
    /// 16s restores the old capture pace (8-seed check: 35 -> 23 -> 33).
    pub const WAVE_PERIOD: f32 = 16.0;
    /// Attacker reinforcement waves at the last captured flag. Dead
    /// attackers muster and arrive TOGETHER — a trickle of lone
    /// respawners walking into a fortified line dies piecemeal; a wave
    /// arrives as an assault pulse with the mass (and courage) to
    /// press it. Deliberately longer than the defender period so the
    /// pulses drift in and out of phase with the defense's. Set to 0 to
    /// disable batching: attackers respawn INSTANTLY (on their short
    /// respawn delay) at the last captured flag, as they originally did.
    pub const BLUE_WAVE_PERIOD: f32 = 0.0;
    /// Defenders win if the attackers haven't taken every flag by then.
    pub const TIME_LIMIT: f32 = 480.0;
    pub const TOUCH_RADIUS: f32 = 3.0;
    /// Assault mode's core shape: the attackers fan onto a 120° concave
    /// arc this far out from the front flag (firing-line standoff), and
    /// the potential field presses the whole arc inward. Wider = the
    /// concave forms farther back and safer but converges slower.
    pub const ARC_RADIUS: f32 = 32.0;
    /// Attackers inside the staging radius who are NOT on the capture
    /// squad close onto a ring this far from the flag (at their own
    /// bearing) and fight from it — envelopment instead of a dogpile.
    pub const RING_RADIUS: f32 = 13.0;
    /// ...grown as needed to keep this spacing between ring slots...
    pub const RING_SPACING: f32 = 6.0;
    /// ...up to this radius (then a second rank forms behind it)...
    pub const RING_MAX: f32 = 22.0;
    /// ...spread over ± this many degrees off the approach axis.
    pub const RING_ARC: f32 = 100.0;
    /// Capture squad size: the nearest attackers dive the flag itself.
    /// Grows to a third of the inner body once superiority is won.
    pub const DIVE_SQUAD: usize = 3;
    /// Attackers muster on a line across the approach axis, each at the
    /// lateral offset of his angle of attack (sin(angle) * this), so the
    /// wave's lanes run parallel instead of fanning from one point.
    pub const MUSTER_HALF_WIDTH: f32 = 24.0;
}

/// Mounted rocket launchers: one per defended assault base, manned by
/// defender bots. Direct-fire low-arc rockets with a huge blast — the
/// counter is attacking dispersed, from more than one bearing.
pub mod emplacement {
    pub const COOLDOWN: f32 = 4.0;
    pub const SPEED: f32 = 42.0;
    /// Rockets fly flat: gravity is scaled down by this factor.
    pub const GRAVITY_FACTOR: f32 = 0.25;
    /// Dead zone: shots this close would clip the tower's own parapet,
    /// and a minimum range gives close assault its counterplay — get
    /// under the gun.
    pub const RANGE_MIN: f32 = 26.0;
    pub const RANGE_MAX: f32 = 85.0;
    /// Muzzle height above the mount: the launcher sits on a pedestal so
    /// it fires over the crenellations.
    pub const MUZZLE: f32 = 2.6;
    /// Meters of scatter per meter of distance (steadier than a thrown arm).
    pub const AIM_ERR: f32 = 0.05;
}

pub mod zombie {
    /// Nodes on the survivors' road (node 0 is the start).
    pub const NODES: usize = 15;
    /// A node is secured when EVERY living survivor is this close to it
    /// (wide enough for a big squad to stand in without shoving).
    pub const GATHER_RADIUS: f32 = 8.0;
    /// ...and the squad moves out for the next node this long after.
    pub const ADVANCE_DELAY: f32 = 5.0;
    /// Zombie run speed as a multiple of a soldier's.
    pub const SPEED_MUL: f32 = 1.6;
    /// Bite reach (horizontal, from body centre to body centre).
    pub const BITE_RANGE: f32 = 1.5;
    pub const BITE_DAMAGE: f32 = 34.0;
    /// Zombies are fragile (one good frag drops one) — the threat is
    /// numbers and speed, not toughness.
    pub const HP: f32 = 50.0;
    pub const BITE_COOLDOWN: f32 = 0.9;
    /// Zombies shamble toward the living until a survivor is this close,
    /// then run him down — the squad fights house by house down the
    /// road instead of the whole horde converging from 100m off.
    pub const AGGRO: f32 = 40.0;
    /// Beyond AGGRO a zombie still shambles toward the nearest survivor
    /// at this multiple of a soldier's speed — nobody hangs out in a
    /// house waiting for the squad to come knocking.
    pub const SHAMBLE_MUL: f32 = 0.45;
    /// Share of the horde that climbs onto a roof on the squad's way
    /// and lies in wait instead of shambling at it, at most `ROOF_CAP`
    /// to a roof...
    pub const CLIMBERS: f32 = 0.5;
    pub const ROOF_CAP: usize = 3;
    /// ...holding still up there until a survivor is this close, then
    /// leaping off onto him (`LEAP_UP` m/s up, at most `LEAP_MAX` out).
    pub const AMBUSH: f32 = 24.0;
    pub const LEAP_UP: f32 = 4.0;
    pub const LEAP_MAX: f32 = 11.0;
    /// House zombies at the start, per survivor. The horde grows from
    /// there by eating: a soldier bitten to death TURNS. Touchy: with
    /// the 1s respawn, close-quarters fists, and everyone shambling in
    /// (none idle in the houses), 0.4 loses 2 of 16 seeds, 0.5 about
    /// half, 0.7 all of them.
    pub const HORDE_PER_HUMAN: f32 = 0.5;
    /// A soldier bitten to death gets back up as a zombie this long after.
    pub const TURN_DELAY: f32 = 3.0;
    /// A dead HOUSE zombie climbs back out of a house this long after
    /// (the turned stay down — the dead squad doesn't come back twice).
    pub const RESPAWN: f32 = 1.0;
    /// Zombies never spawn in a house closer than this to a survivor.
    pub const SPAWN_MIN: f32 = 25.0;
}

pub mod koth {
    /// Accumulated flag-hold time needed to win (seconds).
    pub const HOLD_TO_WIN: f32 = 300.0;
    /// Defenders respawn together at the flag in waves this far apart —
    /// attackers get windows between waves.
    pub const WAVE_PERIOD: f32 = 8.0;
    /// Respawn delay for everyone else (spawns at their map edge).
    pub const EDGE_RESPAWN_DELAY: f32 = 0.25;
    pub const TOUCH_RADIUS: f32 = 3.0;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum GrenadeType {
    Frag,
    Cluster,
    Child,
    /// Emplacement-fired: low arc, detonates on contact, huge blast.
    Rocket,
    /// Tank cannon round: long-range semi-direct, inaccurate, massive.
    Shell,
}

/// The attackers' tank: an AI-driven siege unit that spawns at the blue
/// home base, drives on the front flag, and shells whatever blocks it.
pub mod tank {
    pub const HP: f32 = 550.0;
    pub const SPEED: f32 = 4.2;
    /// Turn rate (rad/s) — tanks steer, they don't strafe.
    pub const TURN: f32 = 1.1;
    /// A destroyed tank is replaced this long after it dies.
    pub const RESPAWN: f32 = 120.0;
    /// Reload. Was 7.5 — the tank spent most of a fight with a loaded
    /// gun and nothing to show for it.
    pub const COOLDOWN: f32 = 5.0;
    pub const SHOT_SPEED: f32 = 46.0;
    /// Shells fly flat-ish: gravity scaled by this factor.
    pub const GRAVITY_FACTOR: f32 = 0.35;
    pub const RANGE_MIN: f32 = 22.0;
    pub const RANGE_MAX: f32 = 100.0;
    /// Meters of (horizontal) scatter per meter of distance. Was 0.14
    /// (±12m at 85m) — the diagnostic round (`TANK_DIAG`) showed scatter
    /// as the largest miss term once the flight solve was fixed.
    pub const AIM_ERR: f32 = 0.06;
    /// Turret height above the hull origin.
    pub const TURRET: f32 = 2.3;
    /// Blocked this long -> shell the obstruction point-blank (breach).
    pub const BREACH_AFTER: f32 = 1.6;
    /// Turret traverse (rad/s). A close crossing target outruns it,
    /// so the gun prefers deep, slow-bearing targets.
    pub const TRAVERSE: f32 = 0.75;
    /// The gun fires once the turret is within this of the solution.
    pub const ON_TARGET: f32 = 0.04;
    /// Targets closer than this cost extra (they cross too fast).
    pub const PREFERRED_MIN: f32 = 50.0;
    /// Tallest ledge the tracks climb, measured from the hull's ground.
    /// Generous on purpose: at 1.25 the tank sat pinned whenever it was
    /// down in a crater facing rubble on the rim (blocks 1.3-2.2m above
    /// the hull were ~90% of its stops).
    pub const STEP: f32 = 2.2;
    /// Hull clearance: a block lower than this above the deck is a wall.
    pub const CLEARANCE: f32 = 3.2;
    pub const ACCEL: f32 = 3.0;
    /// Track geometry for the suspension samples (half-width, half-length).
    pub const HALF_W: f32 = 1.0;
    pub const HALF_L: f32 = 1.9;
    /// Burned-out hulls kept on the field (core obstacles and render
    /// wrecks alike); past this the oldest is cleared.
    pub const MAX_HULKS: usize = 48;
}

/// Tanks mode: the company battle (`armor.rs`). The hulls themselves
/// use `tank` — same gun, same tracks.
pub mod armor {
    /// Reload in a company fight: the assault gun's.
    pub const RELOAD: f32 = super::tank::COOLDOWN;
    /// Hulls per side when the command line doesn't say.
    pub const COMPANY: usize = 20;
    /// No respawns: a match is over when a company is gone, or at this
    /// limit (more hulls left wins).
    pub const TIME_LIMIT: f32 = 900.0;
    /// Seconds between a hull's movement decisions (staggered).
    pub const THINK: f32 = 1.0;
    /// Seconds between looks through the sight (staggered): the target
    /// every look, the rest of the field a fifth at a time.
    pub const SCAN: f32 = 0.5;
    /// No range cap: a hull is seen as far as enough of him shows. This
    /// is the farthest that can ever happen — the biggest silhouette a
    /// hull shows (~9 m^2) at `SEE` — so looks past it are skipped.
    pub const SIGHT_LIMIT: f32 = 670.0;
    /// PRESSURE: seconds of no losses on either side for a company to be
    /// fully committed (fighting close, accepting exposure); a kill
    /// anywhere resets it. Numbers add to it (own/enemy - 1).
    pub const STALEMATE: f32 = 75.0;
    /// Hulls keep at least this far from each other.
    pub const SPACING: f32 = 25.0;
    /// Range band a hull wants to fight from (nearest known enemy).
    pub const BAND_MIN: f32 = 70.0;
    pub const BAND_MAX: f32 = 140.0;
    /// A spotted enemy is remembered (last seen position) this long.
    pub const MEMORY: f32 = 25.0;
    /// SIGHT is a render through the crew's optics (`optics::look`):
    /// the visible area of an enemy hull, mrad^2. A full hull side-on
    /// is ~700 at 100m, ~150 at 220m; a turret over a crest at 150m ~50.
    /// SEE: enough of him shows to pick him out (and lay on him).
    pub const SEE: f32 = 20.0;
    /// FIRE: enough shows to put a round on — a sliver isn't a target.
    pub const FIRE: f32 = 35.0;
    /// TRACKING builds while he shows (at full rate from `TRACK_AREA`
    /// up); the gun leads him by as much of his motion as it has had
    /// `TRACK_TIME` to read. A corner glimpsed for a moment gets no lead.
    pub const TRACK_AREA: f32 = 120.0;
    pub const TRACK_TIME: f32 = 2.0;
    /// A gun that fired in the last `FLASH` seconds: its flash shows to
    /// any crew with a line to the muzzle (on the picture, not a target).
    pub const FLASH: f32 = 4.0;
    /// A gunner stays on his target through a loss of sight this long
    /// (a crest, a tree, a mate crossing the line) before taking another.
    pub const HOLD: f32 = 2.0;
}

pub struct GrenadeSpec {
    pub radius: f32,
    /// Damage vs fighters at the blast center.
    pub power: f32,
    /// Damage vs building blocks (kept high so demolition stays fun).
    pub demolition: f32,
    pub fuse: f32,
    pub crater_radius: f32,
    pub crater_depth: f32,
}

pub const CLUSTER_CHILDREN: u32 = 6;

static FRAG: GrenadeSpec = GrenadeSpec {
    radius: 6.8,
    power: 60.0,
    demolition: 85.0,
    fuse: 2.2,
    // Terrain crater cut by a third (was 3.4): grenades chew the ground
    // less, so the field doesn't flatten so fast. Blast/kill radius and
    // block demolition are unchanged; rockets/shells untouched.
    crater_radius: 2.3,
    crater_depth: 0.6,
};
static CLUSTER: GrenadeSpec = GrenadeSpec {
    radius: 5.0,
    power: 40.0,
    demolition: 60.0,
    fuse: 2.0,
    crater_radius: 1.6,
    crater_depth: 0.4,
};
static CHILD: GrenadeSpec = GrenadeSpec {
    radius: 3.6,
    power: 26.0,
    demolition: 40.0,
    fuse: 0.9,
    crater_radius: 1.3,
    crater_depth: 0.3,
};
// Kill radius ~4.6m (power still >= 100 there), lethal falloff to 9m.
static ROCKET: GrenadeSpec = GrenadeSpec {
    radius: 9.0,
    power: 210.0,
    demolition: 160.0,
    fuse: 6.0, // failsafe; rockets detonate on contact
    crater_radius: 5.5,
    crater_depth: 1.5,
};
// Tank round: bigger than the rocket in every way — the counterweight
// is its scatter and the tank being a huge, slow, priority target.
static SHELL: GrenadeSpec = GrenadeSpec {
    radius: 10.5,
    power: 240.0,
    demolition: 260.0,
    fuse: 6.0, // failsafe; shells detonate on contact
    // A scrape, not a pit: at 6.5m x 1.7m every round dug a hull-sized
    // hole and a tank battle's few hundred rounds left a trench network
    // that hid whoever sat still. Structure damage is `demolition`
    // (unchanged) — the assault tank still breaches like it did.
    crater_radius: 2.5,
    crater_depth: 0.5,
};

pub fn spec(t: GrenadeType) -> &'static GrenadeSpec {
    match t {
        GrenadeType::Frag => &FRAG,
        GrenadeType::Cluster => &CLUSTER,
        GrenadeType::Child => &CHILD,
        GrenadeType::Rocket => &ROCKET,
        GrenadeType::Shell => &SHELL,
    }
}
