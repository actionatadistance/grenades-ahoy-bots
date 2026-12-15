//! ANVIL's THROWING ARM. The house soldier threw at his nearest enemy on
//! a think tick, rested a random 1.1-2.2s and cooked a flat throw to go
//! off 0.45s after it landed (a lob on the full fuse) — against the
//! sparring partner it threw a third as often and needed eight times the
//! throws per kill. This arm works from the engine's own rules:
//!  - on the tick the arm is ready, every fresh enemy in reach is a
//!    candidate; his position is forecast to the moment of the burst;
//!  - the flattest arc the arm can throw (`BOT_SPEED`) is tried first,
//!    stepped through the voxels as the engine flies it; a blocked one
//!    lofts higher, up to the full fuse;
//!  - it bursts ON ARRIVAL (the fuse is the flight time) — nobody gets
//!    the warning to run;
//!  - the pick is the throw with the most expected damage under the
//!    engine's miss (`AIM_ERR` x range, x`BLIND_ERR_MUL` when the spot
//!    can't be seen) plus how far off the forecast may be; never one
//!    whose burst would catch a mate or the thrower.

use std::sync::OnceLock;

use bevy::prelude::*;

use crate::core::blocks::BlockStore;
use crate::core::brain::{Seen, ThrowCmd};
use crate::core::config::{ai_cfg, fighter as fcfg, spec, throw_cfg, GrenadeType, GRAVITY};
use crate::core::systems::{los_clear, solve_throw_for_time, surface_below};
use crate::core::terrain::Terrain;

const FRAG: GrenadeType = GrenadeType::Frag;
/// The fastest throw the engine lets a bot make.
const ARM: f32 = throw_cfg::BOT_SPEED * 1.05;
/// The grenade leaves the hand this far ahead of the eye.
const HAND: f32 = 0.6;
/// Closer than this the burst would catch the thrower.
const NEAR: f32 = 7.5;

/// Expected damage to a man at the aim point from a frag that lands with
/// uniform scatter of half-width `e` (linear falloff over the radius).
fn expected(e: f32) -> f32 {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let s = spec(FRAG);
        (0..=80)
            .map(|i| {
                let e = i as f32 * 0.5;
                let n = 17;
                let mut sum = 0.0;
                for a in 0..n {
                    for b in 0..n {
                        let x = ((a as f32 + 0.5) / n as f32 * 2.0 - 1.0) * e;
                        let z = ((b as f32 + 0.5) / n as f32 * 2.0 - 1.0) * e;
                        // Chest height over a burst on the ground.
                        let d = Vec3::new(x, 0.6, z).length();
                        sum += s.power * (1.0 - d / s.radius).max(0.0);
                    }
                }
                sum / (n * n) as f32
            })
            .collect()
    });
    let i = (e / 0.5).clamp(0.0, 80.0);
    let (lo, f) = (i.floor() as usize, i.fract());
    t[lo] * (1.0 - f) + t[(lo + 1).min(80)] * f
}

/// The chance a burst thrown with the same spread reaches the chest at
/// all (inside the blast radius) — what restarts the engine's regen
/// clock, however little it does.
fn touches(e: f32) -> f32 {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let s = spec(FRAG);
        (0..=80)
            .map(|i| {
                let e = i as f32 * 0.5;
                let n = 17;
                let mut hit = 0;
                for a in 0..n {
                    for b in 0..n {
                        let x = ((a as f32 + 0.5) / n as f32 * 2.0 - 1.0) * e;
                        let z = ((b as f32 + 0.5) / n as f32 * 2.0 - 1.0) * e;
                        hit += (Vec3::new(x, 0.6, z).length() < s.radius) as u32;
                    }
                }
                hit as f32 / (n * n) as f32
            })
            .collect()
    });
    let i = (e / 0.5).clamp(0.0, 80.0);
    let (lo, f) = (i.floor() as usize, i.fract());
    t[lo] * (1.0 - f) + t[(lo + 1).min(80)] * f
}

pub struct Arm<'a> {
    pub terrain: &'a Terrain,
    pub blocks: &'a BlockStore,
    pub dt: f32,
    /// How much of his motion to carry into the forecast.
    pub lead: f32,
    /// Throws expected to do less than this are held.
    pub min_value: f32,
    /// A sighting older than this isn't thrown at.
    pub max_age: f32,
    /// The farthest landing it aims (the engine's only reach is the arm's
    /// speed cap — rulings 4 overruled).
    pub reach: f32,
    /// The point the fight is about (a hill's flag, the front flag) and
    /// how much more a man near it is worth (x1+w at the flag, nothing
    /// past 25m): the man who'll touch it first or keep it is the one to
    /// knock down.
    pub objective: Option<(Vec3, f32)>,
    /// SIEGE FIRE (`ARM_SIEGE`): the flag of a hill HE holds, and how much
    /// more a man of his on it is worth (x1+w). He's always weighed
    /// (past the nearest six) and any throw that can touch him goes (no
    /// `min_value`): behind the fort's wall 30-45m out a lob's miss is
    /// 2.2 x 25% of the range, worth ~2hp — under the floor, so the man
    /// the hill turns on was never thrown at. On the KOTH trace 6% of
    /// our bursts against a held hill fell within 7m of its flag where
    /// the sparring partner's fell 18% (twice the hits on our sentry a
    /// minute); a graze still stops his heal. (Off: at w 2 the bursts
    /// within 7m of his flag went 5 -> 9-15% and the hits on his sentry
    /// 17 -> 35 a minute — as many as his attack lands on ours — but
    /// KOTH vs quartz hold fell 5325 -> 3498 over 64 games, 2349 at w 5:
    /// with none of ours within a dash of the flag a dead sentry is a
    /// gap nobody steps into, and the screen we stopped throwing at
    /// killed the attack.)
    pub siege: Option<(Vec3, f32)>,
    /// Only a thrower this near the flag sieges it (`ARM_SIEGE_R` m): the
    /// men far out keep throwing at his screen, which was the cost above,
    /// while the ones within a dash or two work the man on it. (Off: vs
    /// quartz, 64 games a set, our take rate per minute of his hold 0.62
    /// -> 0.71 at 20m and 30m on seeds 26000, 0.55 -> 0.56 / 0.52 at 20m
    /// / 25m on 27000, and the hold no better.)
    pub siege_r: f32,
    /// What each enemy has left (`infantry::est`), and how much more a
    /// throw that could finish him is worth (x1+`finish` when it does
    /// all he has left). (TDM vs quartz 3b64c20, 16 seeds both ways, base
    /// 0-32 (kills 0.72): 1 6-26 (0.80), 3 1-31 (0.73).)
    pub est: Option<&'a std::collections::BTreeMap<Entity, (f32, f32)>>,
    pub finish: f32,
    /// Height over his feet the arc ends at (0.3: the ground; 0.9: the
    /// chest, where a near pass trips the proximity fuse).
    pub height: f32,
    /// How much of a dodger's run during the flight (top speed after a
    /// 0.2s look) counts against the throw.
    pub dodge: f32,
    /// HERDING (`ARM_HERD`): our grenades already flying at each man
    /// (target, burst point, burst time) and the clock. A dodger runs
    /// straight away from the burst he sees coming (on the sparring
    /// partner's men, cos 0.76 at 7 m/s), so a second throw at him leads
    /// that run — and is worth `herd` more, the kill being the second or
    /// third hit.
    pub pending: &'a [(Entity, Vec3, f32)],
    pub clock: f32,
    pub herd: f32,
    /// DENY THE HEAL (`ARM_DENY`): the engine heals a man 6s after his
    /// last hurt, and any hurt starts the 6s again — the sparring partner
    /// healed 71% of what it took (anvil 49%). A man our picture has
    /// hurt (`est`) and left alone 3s or more is worth `deny` more, and
    /// any throw that can touch him goes (no `min_value`). (Off: TDM vs
    /// quartz 3b64c20, whose wounded stay out at 47m till 65hp, 16 seeds
    /// both ways, base kills 0.72: 1 0.60, 3 0.38 — every round went
    /// after a man walking away.)
    pub deny: f32,
    /// The picture's estimate of each enemy (hp, when last hurt), read
    /// for `deny` whether or not `finish` is on.
    pub deny_est: Option<&'a std::collections::BTreeMap<Entity, (f32, f32)>>,
    /// THE HEAL A GRAZE COSTS HIM (`ARM_TOUCH`): any burst that reaches
    /// a man restarts his 6s regen clock, so a throw at one our picture
    /// has hurt is also worth the regen it would cost him (the time since
    /// his last hurt, up to 6s, at the engine's rate; never more than he's
    /// missing) times the chance it reaches him at all. (Off: TDM vs
    /// quartz 3b64c20, base kills 0.72: 1 0.64, 3 0.53.)
    pub touch: f32,
    /// GUN CREWS (`ARM_GUNNER`, 5): the men seated at rocket mounts, and
    /// how much more one of them is worth (x1+w) — in assault 29% of the
    /// attack's dead fell to the defense's rockets, 0.9 a rocket. Attack
    /// vs quartz's defense over 40 seeds: 30 -> 32 games won (304 -> 308
    /// of 320 flags); 8: 33 (307), with one seed collapsing to 1 flag.
    pub gunners: &'a [Entity],
    pub gunner_w: f32,
    /// COUNTER-PURSUIT (`ARM_PROTECT`): where our wounded men are, and how
    /// much more an enemy running one of them down is worth (x1+w) — one
    /// within `protect_r` closing on him at 1 m/s or more. Against
    /// quartz's 6b25c62 a quarter of our wounded died before they healed
    /// (a fifth against its 2f0b341), 40% of our dead were getting away
    /// from the nearest enemy, and 71% of the grenades that finished them
    /// came from men closing in on them. (Off: TDM vs its 3b64c20, 16
    /// seeds both ways, base 0-32 (kills 0.72): w 2 4-26-2 (0.76), 5
    /// 2-29-1 (0.71), 10 3-29 (0.72); within 35m 1-31 (0.59); for men
    /// under 75hp 0-32 (0.65).)
    pub wounded: &'a [Vec3],
    pub protect: f32,
    pub protect_r: f32,
}

/// Why a ready arm held (diagnostics, `ARM_TRACE`).
#[derive(Clone, Copy, Debug)]
pub enum Held {
    /// Nobody fresh in reach (7.5m to `reach`).
    NoneInReach,
    /// No arc to anyone the arm can throw clear.
    NoArc,
    /// Every option expected to do too little.
    TooLittle,
    /// The burst would catch a mate (or the thrower).
    Mates,
}

pub struct Throw {
    pub cmd: ThrowCmd,
    pub target: Entity,
    pub value: f32,
    /// Where it's meant to go off.
    pub aim: Vec3,
}

impl Arm<'_> {
    /// Where a man will be `t` seconds after the burst is timed from, on
    /// the level he stands on.
    fn forecast(&self, s: &Seen, t: f32, lead: f32) -> Vec3 {
        let v = Vec3::new(s.vel.x, 0.0, s.vel.z).clamp_length_max(9.0);
        let mut p = s.pos + v * (s.age + t) * lead;
        if self.herd > 0.0 {
            // Running from the soonest of ours bursting near him.
            if let Some((_, b, at)) = self.pending.iter().filter(|(e, _, at)| *e == s.e && *at > self.clock).min_by(|a, b| a.2.total_cmp(&b.2)) {
                let away = Vec3::new(s.pos.x - b.x, 0.0, s.pos.z - b.z).normalize_or_zero();
                p += away * fcfg::BOT_SPEED * 1.35 * (at - self.clock).min(t).max(0.0) * 0.8;
            }
        }
        let floor = surface_below(self.terrain, self.blocks, p.x, p.z, s.pos.y + 0.8);
        Vec3::new(p.x, floor.max(s.pos.y - 3.0), p.z)
    }

    /// Fly the throw as the engine will (velocity, then position, each
    /// tick); true if nothing stops it short of `aim`.
    fn clear(&self, start: Vec3, mut vel: Vec3, t: f32, aim: Vec3) -> bool {
        let mut p = start;
        let steps = (t / self.dt) as usize;
        for _ in 0..steps.saturating_sub(4) {
            vel.y -= GRAVITY * self.dt;
            p += vel * self.dt;
            if self.blocks.solid_at(p) || p.y < self.terrain.height_at(p.x, p.z) + throw_cfg::PROJ_RADIUS {
                return p.distance(aim) < 2.5;
            }
        }
        true
    }

    /// The best throw for the man `me` at `pos` (moving `vel`) at any of
    /// `foes`, catching none of `mates` (himself among them).
    pub fn best(&self, me: Entity, pos: Vec3, vel: Vec3, foes: &[Seen], mates: &[Seen]) -> Result<Throw, Held> {
        let origin = pos + Vec3::Y * fcfg::EYE;
        let s = spec(FRAG);
        let mut near: Vec<&Seen> = foes
            .iter()
            .filter(|f| f.alive && f.age < self.max_age)
            .filter(|f| (NEAR..self.reach + 2.5).contains(&Vec2::new(f.pos.x - pos.x, f.pos.z - pos.z).length()))
            .collect();
        near.sort_by(|a, b| a.pos.distance_squared(pos).total_cmp(&b.pos.distance_squared(pos)));
        let on_hill = |f: &Seen| {
            self.siege.is_some_and(|(o, _)| Vec2::new(f.pos.x - o.x, f.pos.z - o.z).length() < 4.0 && Vec2::new(pos.x - o.x, pos.z - o.z).length() < self.siege_r)
        };
        let hill: Vec<&Seen> = near.iter().skip(6).filter(|f| on_hill(f)).copied().collect();
        near.truncate(6);
        near.extend(hill);
        if near.is_empty() {
            return Err(Held::NoneInReach);
        }
        let mut held = Held::NoArc;
        let mut best: Option<Throw> = None;
        for foe in near {
            let Some((t, arm, aim)) = self.arc(origin, vel, foe) else { continue };
            if Vec2::new(aim.x - origin.x, aim.z - origin.z).length() > self.reach {
                continue;
            }
            // The engine's miss on the spot, and how far off the forecast
            // may be (he can stop or turn).
            let range = Vec2::new(aim.x - origin.x, aim.z - origin.z).length();
            let blind = !los_clear(self.terrain, self.blocks, origin, aim + Vec3::Y * 0.5);
            let miss = range * ai_cfg::AIM_ERR * if blind { ai_cfg::BLIND_ERR_MUL } else { 1.0 };
            let speed = Vec2::new(foe.vel.x, foe.vel.z).length().min(9.0);
            let drift = 0.4 + speed * (foe.age + t) * (1.0 - self.lead).max(0.3) * 0.5;
            let run = self.dodge * fcfg::BOT_SPEED * 1.35 * (t - 0.2).max(0.0);
            let spread = miss.hypot(drift) + run;
            let denied = self.deny_est.and_then(|m| m.get(&foe.e)).map_or(0.0, |e| {
                (fcfg::REGEN_RATE * (self.clock - e.1 + t).clamp(0.0, fcfg::REGEN_DELAY)).min(fcfg::HP - e.0).max(0.0)
            });
            let raw = expected(spread) + self.touch * touches(spread) * denied;
            let hurt = self.deny > 0.0
                && self.deny_est.and_then(|m| m.get(&foe.e)).is_some_and(|e| e.0 < fcfg::HP - 10.0 && self.clock - e.1 > 3.0);
            let sieged = on_hill(foe);
            if raw < self.min_value && !(hurt && raw > 0.3) && !(sieged && raw > 0.3) {
                if matches!(held, Held::NoArc) {
                    held = Held::TooLittle;
                }
                continue;
            }
            let herded = self.herd > 0.0 && self.pending.iter().any(|(e, _, at)| *e == foe.e && *at > self.clock);
            let pursuing = self.protect > 0.0
                && self.wounded.iter().any(|w| {
                    let d = Vec2::new(w.x - foe.pos.x, w.z - foe.pos.z);
                    let l = d.length();
                    l < self.protect_r && l > 0.5 && Vec2::new(foe.vel.x, foe.vel.z).dot(d / l) > 1.0
                });
            let left = self.est.and_then(|m| m.get(&foe.e)).map_or(fcfg::HP, |e| e.0);
            let value = raw
                * self.objective.map_or(1.0, |(o, w)| 1.0 + w * (1.0 - Vec2::new(foe.pos.x - o.x, foe.pos.z - o.z).length() / 25.0).max(0.0))
                * (1.0 + self.finish * (raw / left.max(1.0)).min(1.0))
                * if herded { 1.0 + self.herd } else { 1.0 }
                * if hurt { 1.0 + self.deny } else { 1.0 }
                * if self.gunner_w > 0.0 && self.gunners.contains(&foe.e) { 1.0 + self.gunner_w } else { 1.0 }
                * if sieged { 1.0 + self.siege.map_or(0.0, |s| s.1) } else { 1.0 }
                * if pursuing { 1.0 + self.protect } else { 1.0 };
            if best.as_ref().is_some_and(|b| b.value >= value) {
                continue;
            }
            // Nobody of ours in the burst, now or where he'll be then.
            let unsafe_burst = mates.iter().filter(|m| m.alive).any(|m| {
                let then = if m.e == me { pos + vel * t } else { m.pos + m.vel * t };
                let reach = s.radius + if m.e == me { 0.5 } else { 1.0 };
                then.distance(aim) < reach || m.pos.distance(aim) < reach
            });
            if unsafe_burst {
                held = Held::Mates;
                continue;
            }
            let speed = arm.length();
            best = Some(Throw {
                cmd: ThrowCmd { origin, dir: arm / speed, speed, gtype: FRAG, fuse: (t - self.dt * 0.5).max(0.1), recover: ai_cfg::CD_MIN },
                target: foe.e,
                value,
                aim,
            });
        }
        best.ok_or(held)
    }

    /// The flattest clear arc onto where `foe` will be: (flight time, the
    /// arm's velocity, the burst point).
    fn arc(&self, origin: Vec3, vel: Vec3, foe: &Seen) -> Option<(f32, Vec3, Vec3)> {
        let fuse = spec(FRAG).fuse;
        // The quickest flight the arm can manage there.
        let mut t = 0.2;
        loop {
            let aim = self.forecast(foe, t, self.lead) + Vec3::Y * self.height;
            if (solve_throw_for_time(origin, aim, t) - vel * 0.35).length() <= ARM {
                break;
            }
            t += 0.03;
            if t > fuse {
                return None;
            }
        }
        while t <= fuse - 0.02 {
            let aim = self.forecast(foe, t, self.lead) + Vec3::Y * self.height;
            // Solved from the hand, which is ahead of the eye.
            let mut total = solve_throw_for_time(origin, aim, t);
            let start = origin + total.normalize_or_zero() * HAND;
            total = solve_throw_for_time(start, aim, t);
            let arm = total - vel * 0.35;
            if arm.length() > ARM {
                return None;
            }
            if self.clear(start, total, t, aim) {
                return Some((t, arm, aim));
            }
            t += 0.15;
        }
        None
    }
}
