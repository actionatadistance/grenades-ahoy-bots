//! ANVIL's tank company.
//!  - GUNNERY: a round costs a reload and nothing else, so every loaded
//!    gun fires on the enemy hull it expects to hurt most — expected
//!    damage of the gun's scatter plus how far he may have moved since
//!    the company last saw him, worth more on a hull that's already
//!    battered. Point fire LEADS him by the motion the company has
//!    read off its own sightings; a hull this crew is tracking well and
//!    can see gets the engine's tracked lay instead.
//!  - MOVEMENT: a hull standing still is a hull the enemy's point fire
//!    hits. Every hull keeps moving, nearly END-ON to the nearest known
//!    enemy (the smallest silhouette he can see or fire on), zig-zagging
//!    in and out round the range its gunnery wins at (260m: at long range
//!    the scatter is the same for both sides and the side that keeps its
//!    distance gives the fewer good looks), turning every 10-20s — at
//!    cruising speed (closing in lost: 0-16 straight at him).
//!  - DISPERSION: hulls keep 62m from each other — a round aimed at one
//!    lands 10-25m off and its blast reaches 10.5m, so in a tight company
//!    every miss finds a neighbour (vs quartz 13-51 -> 47-17).

use std::collections::BTreeMap;

use bevy::prelude::*;

use super::knob;
use crate::core::brain::{Aim, HullCmd, TanksView};
use crate::core::config::{armor as acfg, tank as tcfg};
use crate::core::nav;
use crate::core::rng::Rng;
use crate::core::vehicles::wrap_angle;

/// Shell blast: damage at the center against armor (power x the
/// armor multiplier) and radius.
const BLAST_DMG: f32 = 240.0 * 1.5;
const BLAST_R: f32 = 10.5;
/// A sighting this old is not worth a round.
const FRESH: f32 = 2.0;
/// Rounds expected to do less than this are held (a shot flashes).
const MIN_DMG: f32 = 4.0;
/// The range the company fights at, and how hard it holds it. 260m
/// beat the old house brains; the new house front (flat out at the
/// nearest enemy) and the sparring partner beat it, and 180m won it back:
/// 16 seeds both ways vs the house 3-13 -> 13-3, 5-11 -> 6-10; vs quartz
/// 0-16 -> 2-14.
const RANGE_WANT: f32 = 180.0;
/// Seconds between a hull's movement decisions; between turn-backs.
const THINK: f32 = 0.5;
const WEAVE: (f32, f32) = (10.0, 20.0);

/// What the company has read about one enemy hull off its sightings.
struct Enemy {
    pos: Vec3,
    /// Time of the sighting `pos` is from.
    at: f32,
    vel: Vec3,
    /// How battered he looked (hp), last time a crew saw him.
    hp: f32,
    /// His heading then, and how fast it was turning (rad/s).
    yaw: f32,
    yaw_rate: f32,
    /// The last few seconds of sightings (time, where).
    hist: Vec<(f32, Vec3)>,
}

impl Enemy {
    /// Where he'll be `ahead` seconds after the sighting (`T_YAW_LEAD`): a
    /// hull goes where its nose points, at the speed his sightings show,
    /// still turning as he was for up to `T_TURN_T` s.
    fn forecast(&self, ahead: f32, turn_t: f32) -> Vec3 {
        let speed = Vec2::new(self.vel.x, self.vel.z).length();
        let (mut p, mut t) = (Vec3::ZERO, 0.0f32);
        let step = 0.1f32;
        while t < ahead {
            let dt = step.min(ahead - t);
            let h = self.yaw + self.yaw_rate * t.min(turn_t);
            p += Vec3::new(-h.sin(), 0.0, -h.cos()) * speed * dt;
            t += dt;
        }
        p
    }
}

struct Mem {
    think: f32,
    goal: Vec3,
    /// Which way across the line it runs (+1/-1) and when it turns back.
    side: f32,
    turn: f32,
    /// With `T_CROSS` under 90: closing (+1) or opening (-1) this leg.
    inout: f32,
    target: Option<Entity>,
}

#[derive(Default)]
pub struct Company {
    /// `T_TRACE`: loaded-gun time by state (idle, held, slewing, laid).
    gun_time: [f64; 4],
    traced: f32,
    time: f32,
    enemies: BTreeMap<Entity, Enemy>,
    hulls: BTreeMap<Entity, Mem>,
    /// Expected armor damage by the half-width of the scatter square.
    dmg_table: Vec<f32>,
}

impl Company {
    /// Expected damage of a round aimed at a hull with uniform scatter of
    /// half-width `e` metres.
    fn expected(&mut self, e: f32) -> f32 {
        if self.dmg_table.is_empty() {
            self.dmg_table = (0..=96)
                .map(|i| {
                    let e = i as f32 * 0.5;
                    let n = 15;
                    let mut sum = 0.0;
                    for a in 0..n {
                        for b in 0..n {
                            let x = (a as f32 + 0.5) / n as f32 * 2.0 - 1.0;
                            let z = (b as f32 + 0.5) / n as f32 * 2.0 - 1.0;
                            let r = (Vec2::new(x, z) * e).length();
                            sum += BLAST_DMG * (1.0 - r / BLAST_R).max(0.0).powi(2);
                        }
                    }
                    sum / (n * n) as f32
                })
                .collect();
        }
        let i = (e / 0.5).clamp(0.0, 96.0);
        let (lo, f) = (i.floor() as usize, i.fract());
        let hi = (lo + 1).min(96);
        self.dmg_table[lo] * (1.0 - f) + self.dmg_table[hi] * f
    }

    /// Read the company's picture: new sightings give the enemy's motion.
    fn observe(&mut self, view: &TanksView) {
        let now = self.time;
        self.enemies.retain(|e, _| view.contacts.iter().any(|s| s.entity == *e));
        for s in view.contacts {
            let at = now - s.age;
            match self.enemies.get_mut(&s.entity) {
                Some(en) if at > en.at + 0.05 => {
                    let gap = at - en.at;
                    let v = (s.pos - en.pos) / gap;
                    let v = Vec3::new(v.x, 0.0, v.z);
                    en.hist.push((at, s.pos));
                    en.hist.retain(|(t, _)| *t >= at - 4.0);
                    // COURSE MADE GOOD (`T_VEL` 1): his velocity is where he
                    // got to over the last `T_VEL_W` s of sightings, not his
                    // heading. On the hull tracks against quartz 2f0b341
                    // (0.5s samples, 32 games) his heading barely predicts
                    // where he is 4.5s on (21.0m off, where he was 21.8m);
                    // half his last second's course 17.7m. Our rounds' aim
                    // error at 200-325m was the whole of his motion in the
                    // flight (23.5m vs 22.7m moved) to its 0.82 of ours.
                    // (Off: off the company's sightings it led worse than
                    // the heading — 32 games at 25000, base 9 wins: 1s at
                    // 0.5 of the lead 7, 2s 2, 1s at 0.75 10.)
                    let course = knob(view.team, "T_VEL", 0.0) > 0.0;
                    if course {
                        let w = knob(view.team, "T_VEL_W", 1.0);
                        let from = en.hist.iter().rev().find(|(t, _)| *t <= at - w).or(en.hist.first()).copied();
                        en.vel = match from {
                            Some((t0, p0)) if at - t0 >= 0.4 => {
                                let c = (s.pos - p0) / (at - t0);
                                let c = Vec3::new(c.x, 0.0, c.z);
                                if c.length() < tcfg::SPEED * 2.0 { c } else { Vec3::ZERO }
                            }
                            _ => Vec3::ZERO,
                        };
                    } else if gap < 3.0 && v.length() < tcfg::SPEED * 2.0 {
                        let k = (gap / 1.0).min(1.0) * 0.7;
                        // HEADING (`T_HEADING`): a hull goes where its nose
                        // points, so the way he's going is his heading now;
                        // only his (signed) speed comes off the fixes — the
                        // averaged fixes lagged every turn by a second or
                        // two (LEAD_TRACE: our aim error 24.6m where his
                        // true velocity would have missed by 21.6; with it
                        // 22.0, and 17.9 -> 12.7 inside 150m). Vs quartz
                        // 3-13 -> 5-11, 2-14 -> 3-13; vs the house 11-4 ->
                        // 14-2, 10-6 -> 12-4 (16 seeds both ways each).
                        if knob(view.team, "T_HEADING", 1.0) > 0.0 {
                            let fwd = Vec3::new(-s.yaw.sin(), 0.0, -s.yaw.cos());
                            let speed = v.dot(fwd);
                            let was = en.vel.dot(fwd);
                            en.vel = fwd * (was + (speed - was) * k);
                        } else {
                            en.vel = en.vel.lerp(v, k);
                        }
                        let w = (wrap_angle(s.yaw - en.yaw) / gap).clamp(-tcfg::TURN, tcfg::TURN);
                        en.yaw_rate = en.yaw_rate + (w - en.yaw_rate) * k;
                    } else {
                        en.vel = Vec3::ZERO;
                        en.yaw_rate = 0.0;
                    }
                    en.pos = s.pos;
                    en.at = at;
                    en.yaw = s.yaw;
                }
                Some(_) => {}
                None => {
                    self.enemies.insert(s.entity, Enemy { pos: s.pos, at, vel: Vec3::ZERO, hp: tcfg::HP, yaw: s.yaw, yaw_rate: 0.0, hist: vec![(at, s.pos)] });
                }
            }
        }
        for h in &view.hulls {
            for v in &h.in_view {
                if let Some(en) = self.enemies.get_mut(&v.e) {
                    en.hp = v.hp;
                }
            }
        }
    }

    pub fn orders(&mut self, view: &TanksView, rng: &mut Rng) -> Vec<(Entity, HullCmd)> {
        self.time = view.time;
        self.observe(view);
        let team = view.team as usize;
        let half = view.half;
        self.hulls.retain(|e, _| view.hulls.iter().any(|h| h.e == *e));
        for (i, h) in view.hulls.iter().enumerate() {
            let side = if i % 2 == 0 { 1.0 } else { -1.0 };
            let turn = rng.range(knob(view.team, "T_WEAVE0", WEAVE.0), knob(view.team, "T_WEAVE1", WEAVE.1));
            self.hulls.entry(h.e).or_insert(Mem { think: i as f32 * 0.025, goal: h.pos, side, turn, inout: side, target: None });
        }
        // GUNNERY, in two passes: what each gun could do, then who takes
        // what — FOCUS: a hull mates have pledged rounds to is worth more
        // (kill him and his gun is gone) until it's covered with
        // `T_OVERKILL` to spare, then worth little.
        let fresh = knob(view.team, "T_FRESH", FRESH);
        let options: Vec<Vec<(Entity, Vec3, f32, f32)>> = view
            .hulls
            .iter()
            .map(|h| {
                let pos = h.pos;
                let muzzle = pos + Vec3::Y * tcfg::TURRET;
                let current = self.hulls[&h.e].target;
                let mut opts = Vec::new();
                // Any sighting in the company's picture may be fired on (a
                // mate's call is enough — the engine's rule).
                let yaw_lead = knob(view.team, "T_YAW_LEAD", 0.0) > 0.0;
                let turn_t = knob(view.team, "T_TURN_T", 1.5);
                for s in view.contacts.iter().filter(|s| s.age < fresh) {
                    let Some(en) = self.enemies.get(&s.entity) else { continue };
                    let (vel, hp) = (en.vel, en.hp);
                    let d = muzzle.distance(s.pos);
                    if d < tcfg::RANGE_MIN + 3.0 {
                        continue;
                    }
                    let bearing = (-(s.pos.x - pos.x)).atan2(-(s.pos.z - pos.z));
                    let slew = wrap_angle(bearing - h.turret).abs() / tcfg::TRAVERSE;
                    let flight = d / tcfg::SHOT_SPEED;
                    let ahead = s.age + flight + (slew - h.cooldown.max(0.0)).max(0.0);
                    // The engine fires a point round only within 15m plus
                    // how far a hull can drive since the sighting.
                    let allowed = 13.0 + tcfg::SPEED * 1.6 * (s.age + flight) * 0.9;
                    // Three quarters of the extrapolated motion (`T_LEAD_SHARE`):
                    // at 150-350m the full lead missed by more than aiming
                    // where he was (22.0m vs 20.4m, 27.8 vs 25.9) — hulls
                    // turn under a 4-5s flight. 0.75: aim error 18.4m; vs
                    // quartz 5-10-1 -> 8-8, 3-13 -> 5-11, vs the house
                    // unchanged 14-2, 12-4 (16 seeds both ways each). Half
                    // the lead aimed closer still (17.0m) and lost 2-14.
                    // (Vs quartz 2f0b341, 32 games at 25000, base 9 wins:
                    // 0.25 1, 0.5 7, 1.0 7 — real damage a round 6.59 /
                    // 7.02 / 7.00 (0.75) / 6.99, though half the lead
                    // landed nearer him beyond 200m.)
                    let share = knob(view.team, "T_LEAD_SHARE", 0.75);
                    let lead = (if yaw_lead { en.forecast(ahead, turn_t) } else { vel * ahead } * share).clamp_length_max(allowed);
                    let aim = s.pos + lead;
                    if view.hulls.iter().any(|m| m.e != h.e && m.pos.distance(aim) < 11.0) {
                        continue;
                    }
                    // How far off the lead may be: he can turn or stop.
                    let drift = 0.6 + 1.1 * ahead;
                    let dmg = self.expected((d * tcfg::AIM_ERR).hypot(drift));
                    let value = dmg * (1.0 + 1.5 * (dmg / hp.max(60.0)).min(1.0));
                    let mut score = value - 6.0 * (slew - h.cooldown.max(0.0)).max(0.0);
                    if current == Some(s.entity) {
                        score *= 1.3;
                    }
                    opts.push((s.entity, aim, dmg, score));
                }
                opts
            })
            .collect();
        let focus = knob(view.team, "T_FOCUS", 0.0);
        let overkill = knob(view.team, "T_OVERKILL", f32::INFINITY);
        let mut pledged: BTreeMap<Entity, f32> = BTreeMap::new();
        let mut order_of: Vec<usize> = (0..view.hulls.len()).collect();
        order_of.sort_by(|a, b| view.hulls[*a].cooldown.total_cmp(&view.hulls[*b].cooldown));
        let mut picks: Vec<Option<(Entity, Vec3, f32)>> = vec![None; view.hulls.len()];
        for i in order_of {
            let mut best: Option<(f32, Entity, Vec3, f32)> = None;
            for &(e, aim, dmg, score) in &options[i] {
                let hp = self.enemies.get(&e).map_or(tcfg::HP, |en| en.hp).max(1.0);
                let p = pledged.get(&e).copied().unwrap_or(0.0);
                let score = if p >= hp * overkill { score * 0.3 } else { score * (1.0 + focus * (p / hp).min(1.0)) };
                if best.is_none_or(|b| score > b.0) {
                    best = Some((score, e, aim, dmg));
                }
            }
            if let Some((_, e, aim, dmg)) = best {
                *pledged.entry(e).or_insert(0.0) += dmg;
                picks[i] = Some((e, aim, dmg));
            }
        }
        if knob(view.team, "T_TRACE", 0.0) > 0.0 && self.time - self.traced >= knob(view.team, "T_TRACE_EVERY", 60.0) {
            self.traced = self.time;
            let g = self.gun_time;
            let sum = g.iter().sum::<f64>().max(1e-6);
            eprintln!(
                "TGUN t={:.0} team={} hulls={} contacts={} (age<2 {} <5 {} <10 {}) loaded-time {:.0}s: idle {:.0}% held {:.0}% slewing {:.0}% laid {:.0}%",
                self.time,
                view.team,
                view.hulls.len(),
                view.contacts.len(),
                view.contacts.iter().filter(|c| c.age < 2.0).count(),
                view.contacts.iter().filter(|c| c.age < 5.0).count(),
                view.contacts.iter().filter(|c| c.age < 10.0).count(),
                sum,
                100.0 * g[0] / sum,
                100.0 * g[1] / sum,
                100.0 * g[2] / sum,
                100.0 * g[3] / sum
            );
            self.gun_time = [0.0; 4];
        }
        let mut orders = Vec::new();
        for (idx, h) in view.hulls.iter().enumerate() {
            let pos = h.pos;
            let mates: Vec<Vec3> = view.hulls.iter().filter(|o| o.e != h.e).map(|o| o.pos).collect();
            let mem = self.hulls.get_mut(&h.e).expect("added above");
            mem.target = picks[idx].map(|b| b.0);
            let (aim, fire) = match picks[idx] {
                Some((e, p, dmg)) => {
                    // (`T_TRACKED` 0: never the engine's tracked lay — on the
                    // round trace against quartz it missed by more than our
                    // point lead at 150-350m: 21.0m vs 18.2, 30.8 vs 24.8.
                    // Vs 2f0b341 it still missed by more, 19.9m vs 14.1
                    // inside 175m, but going without lost: 9-23 -> 8-24
                    // (25000), 13-19 -> 5-27 (26000).)
                    let tracked = knob(view.team, "T_TRACKED", 1.0) > 0.0 && h.track == Some(e) && h.seen_area >= acfg::FIRE && h.tracked >= 1.2;
                    let fire = dmg >= knob(view.team, "T_MIN_DMG", MIN_DMG);
                    if h.cooldown <= 0.0 {
                        let want = (-(p.x - pos.x)).atan2(-(p.z - pos.z));
                        let on = wrap_angle(want - h.turret).abs() <= tcfg::ON_TARGET + tcfg::TRAVERSE * view.dt + 0.02;
                        self.gun_time[if !fire { 1 } else if on { 3 } else { 2 }] += view.dt as f64;
                    }
                    (if tracked { Aim::Tracked } else { Aim::Point(p) }, fire)
                }
                None => {
                    if h.cooldown <= 0.0 {
                        self.gun_time[0] += view.dt as f64;
                    }
                    let near = view.contacts.iter().map(|s| s.pos).min_by(|a, b| a.distance_squared(pos).total_cmp(&b.distance_squared(pos)));
                    (Aim::Point(near.unwrap_or(view.homes[1 - team])), false)
                }
            };

            // MOVE: across the line to the nearest known enemy.
            mem.think -= view.dt;
            mem.turn -= view.dt;
            if mem.turn <= 0.0 {
                mem.side = -mem.side;
                mem.inout = -mem.inout;
                mem.turn = rng.range(knob(view.team, "T_WEAVE0", WEAVE.0), knob(view.team, "T_WEAVE1", WEAVE.1));
            }
            // ONE FIGHT (`T_COMMON`): every hull takes its line from the
            // enemy nearest the company's middle, not its own nearest — on
            // the traces against quartz's 2f0b341 the opening was even (37
            // hulls lost a side over 8 games in the first 150s) and the
            // middle game lost: each hull worked its own nearest enemy, the
            // company spread 90 -> 160m from its middle while its drew in
            // to ~70m, and every local fight had more of its guns in it.
            // (Off: vs quartz 2f0b341, 16 seeds both ways, 9-23 -> 4-28
            // (seeds 25000), 13-19 -> 10-22 (26000).)
            let reference = if knob(view.team, "T_COMMON", 0.0) > 0.0 {
                let mid = view.hulls.iter().fold(Vec3::ZERO, |a, o| a + o.pos) / view.hulls.len().max(1) as f32;
                mid
            } else {
                pos
            };
            let nearest = view
                .contacts
                .iter()
                .map(|s| s.pos)
                .min_by(|a, b| a.distance_squared(reference).total_cmp(&b.distance_squared(reference)));
            if mem.think <= 0.0 {
                mem.think = THINK;
                let mut dir = match nearest {
                    Some(n) => {
                        let to = Vec2::new(n.x - pos.x, n.z - pos.z);
                        let d = to.length().max(1.0);
                        let to = to / d;
                        // ASPECT (`T_CROSS`, degrees off the line to him): 90
                        // crosses his line, the full side to him; nearly
                        // end-on, in and out by turns, shows him a third of
                        // the silhouette — fewer looks reach SEE or FIRE.
                        // Self-play vs crossing: 8 deg 23-1, 15 deg 20-3-1,
                        // 0 deg (straight at him and back) 16-7-1.
                        let a = knob(view.team, "T_CROSS", 10.0).to_radians();
                        let across = Vec2::new(-to.y, to.x) * mem.side * a.sin() + to * a.cos() * mem.inout;
                        // HURT (`T_HURT` hp): a battered hull keeps its gun and
                        // its point for the enemy — under 200hp (one round
                        // does 360) it backs off to `T_HURT_RANGE` instead of
                        // holding the company's range (a knocked-out hull is
                        // the enemy's score). Vs quartz 8-8 -> 8-8, 3-13 ->
                        // 5-11; vs the house 12-4 -> 14-2, 12-4 -> 13-3.
                        // (Vs quartz 2f0b341, 16 seeds both ways at 25000 /
                        // 26000, base 9-23 / 13-19: no hurt retreat 4-28 /
                        // 8-24, range 260 11-21 / 6-26, under 120hp 8-23-1
                        // / 9-22-1.)
                        let want = if h.hp < knob(view.team, "T_HURT", 200.0) { knob(view.team, "T_HURT_RANGE", 380.0) } else { knob(view.team, "T_RANGE", RANGE_WANT) };
                        // Never closer than that, but no closing in from
                        // farther out either (`T_CLOSE`): the sparring
                        // partner crept up at ~2 m/s and shot our company as
                        // it drove into its sights (2-3 hulls lost to its
                        // 0-1 in the first exchange). Holding wherever
                        // contact finds him: vs quartz 2-14 -> 3-13 and
                        // 1-15 -> 3-13, vs the house 6-10 -> 8-8 and
                        // 6-10 -> 10-6 (16 seeds both ways each).
                        // (Vs quartz 2f0b341, which drives to mid-field and
                        // forms up there while ours holds at its own edge
                        // from the first contact at ~285m: closing in loses
                        // more — 16 seeds both ways at 25000 / 26000, base
                        // 9-23 / 13-19, `T_CLOSE` 0.5 8-24 / 2-30, 1 6-26 /
                        // 7-24-1; `T_LANES` 0 10-22 / 6-25-1; closing only
                        // to `T_RANGE` 280 3-29 / 6-26, 330 4-28 / 2-29-1.)
                        // (`T_RANGE` 180: contact on some maps comes at
                        // ~110m and the company backs off while the house
                        // pushes, but nearer holds lost to quartz: 24-8 ->
                        // 19-13 at 150, 15-17 at 120 (seeds 25000); vs
                        // spiral 30-2 -> 31-1 / 29-3 (20000).)
                        let radial = ((d - want) / 40.0).clamp(-1.0, 1.0);
                        let radial = if radial > 0.0 { radial * knob(view.team, "T_CLOSE", 0.0) } else { radial };
                        across + to * radial * 1.2
                    }
                    None => {
                        let far = view.homes[1 - team].z;
                        if knob(view.team, "T_LANES", 1.0) > 0.0 {
                            // Nothing known: the company advances in lanes
                            // across its frontage, end to end and back.
                            let lanes = view.hulls.len().max(1) as f32;
                            let span = half - 40.0;
                            let x = -span + 2.0 * span * (idx as f32 + 0.5) / lanes;
                            Vec2::new((x - pos.x) / 30.0, (far - pos.z).signum()).normalize_or_zero()
                        } else {
                            // ...or as one body, straight up the field.
                            Vec2::new(0.0, (far - pos.z).signum())
                        }
                    }
                };
                // COHESION (`T_COHESION`): a hull out past `T_COH_R` of the
                // company's middle is pulled back toward it — on tape a
                // company strung across the field's width was rolled up
                // a piece at a time by one massed against part of it.
                let coh = knob(view.team, "T_COHESION", 0.0);
                if coh > 0.0 {
                    let centre = view.hulls.iter().fold(Vec3::ZERO, |a, o| a + o.pos) / view.hulls.len().max(1) as f32;
                    let to_c = Vec2::new(centre.x - pos.x, centre.z - pos.z);
                    let r = knob(view.team, "T_COH_R", 50.0);
                    let out = ((to_c.length() - r) / r).clamp(0.0, 1.5);
                    dir += to_c.normalize_or_zero() * coh * out;
                }
                // EDGES (`T_EDGE`): holding range must not back a hull into
                // the field's edge, where it's pinned and hunted down. On
                // tape against the new house brain and the sparring partner
                // the company gave ground to its own edge and corners and
                // was finished there; with cruising, edges on won 22-2 and
                // 15-9 over 12 fresh seeds both ways (cruising alone 16-8,
                // 9-15).
                let edge_w = knob(view.team, "T_EDGE", 1.0);
                if edge_w > 0.0 {
                    let margin = |c: f32| ((70.0 - (half - c.abs())) / 70.0).clamp(0.0, 1.0) * -c.signum();
                    dir += Vec2::new(margin(pos.x), margin(pos.z)) * edge_w;
                }
                // DISPERSION (`T_SPACING` m, `T_SPACING_W`): a round scatters
                // 10-25m at these ranges and a blast reaches 10.5m, so a miss
                // on one hull lands on the next one inside ~25m. Against
                // quartz our nearest-mate median was 27m (43% inside 25m)
                // to its 43m (4%): its rounds hit ours 50% more often for
                // less damage a hit, one round in twenty on two hulls,
                // though ours landed nearer what they were laid on. Mates
                // pushed off out to 55m (the engine's `SPACING` 25 before):
                // vs quartz 7-25 -> 24-8 and 6-26 -> 23-9, vs the house
                // 22-10 -> 32-0 (16 seeds both ways each); 40m 17-15, 70m
                // 22-10, 90m 15-17. With the 50 deg wiggle, three more sets
                // and the two judge maps 55m lost both ways (13600, 14000):
                // 55m 73-27, 62m 79-21, 70m 76-24.
                let spacing = knob(view.team, "T_SPACING", 62.0);
                let spacing_w = knob(view.team, "T_SPACING_W", 1.5);
                for m in &mates {
                    let off = Vec2::new(pos.x - m.x, pos.z - m.z);
                    let l = off.length();
                    if l > 0.01 && l < spacing {
                        dir += off / l * (spacing - l) / spacing * spacing_w;
                    }
                }
                let mut dir = dir.normalize_or_zero();
                // HULL-DOWN: of the headings near that one, the one that ends
                // where the nearest threats see least of the hull (only the
                // turret over a crest is under their spotting threshold at
                // range) — but not masked from all of them with a round
                // loaded and nothing to lay it on.
                // (Off: vs quartz 2f0b341, 16 seeds both ways at 25000 /
                // 26000, base 9-23 / 13-19: 1 8-24 / 9-23, 2 6-26 / 14-18.
                // Cohesion 0.5 beyond 120m 7-25 / 10-22, 1 beyond 150m 8-23-1
                // / 5-27; `T_SPACING_W` 0.75 6-26 / 4-28. Over 8 games the
                // first two minutes were even, 24.7k damage taken a side.)
                let hulldown = knob(view.team, "T_HULLDOWN", 0.0);
                if hulldown > 0.0 && nearest.is_some() {
                    let mut threats: Vec<Vec3> = view.contacts.iter().filter(|s| s.age < 15.0).map(|s| s.pos).collect();
                    threats.sort_by(|a, b| a.distance_squared(pos).total_cmp(&b.distance_squared(pos)));
                    threats.truncate(2);
                    let loaded = h.cooldown < 1.5;
                    let (t, b, f) = (view.terrain, view.blocks, view.forest);
                    let cost = |a: f32| -> f32 {
                        let v = Vec2::from_angle(a).rotate(dir);
                        let c = Vec3::new(pos.x + v.x * 35.0, 0.0, pos.z + v.y * 35.0);
                        let c = Vec3::new(c.x, t.height_at(c.x, c.z), c.z);
                        let (mut seen, mut view_any) = (0.0, false);
                        for e in &threats {
                            let from = *e + Vec3::Y * tcfg::TURRET;
                            if crate::core::forest::sight_clear(t, b, f, from, c + Vec3::Y * 1.0) {
                                seen += 1.0;
                                view_any = true;
                            } else if crate::core::forest::sight_clear(t, b, f, from, c + Vec3::Y * tcfg::TURRET) {
                                seen += 0.35;
                                view_any = true;
                            }
                        }
                        a.abs() + hulldown * (seen + if loaded && !view_any { 0.6 } else { 0.0 })
                    };
                    let best = [0.0f32, 0.5, -0.5, 1.0, -1.0].into_iter().min_by(|x, y| cost(*x).total_cmp(&cost(*y))).unwrap_or(0.0);
                    dir = Vec2::from_angle(best).rotate(dir);
                }
                // WIGGLE (`T_WIGGLE` degrees, `T_WIGGLE_P` s): the nose
                // swings either side of the course — a gunner reading a
                // turn off the heading reads one that isn't coming. The
                // sparring partner's gun had learned to read turns (its
                // rounds did 11.3 a shot at the weave, 9.9 at the wiggle);
                // 16 seeds: vs quartz 0-16 -> 2-14 (hulls 0.32 -> 0.48),
                // vs the house 13-3 -> 13-3 (1.64 -> 2.24). 50 deg once the
                // hulls spread out (a naive lead still missed ours by 18m
                // to quartz's 22m): vs quartz 67-29 -> 79-17 over three
                // 32-game sets (65 deg 47-17 on two), vs the house 32-0 ->
                // 30-2.
                let wig = knob(view.team, "T_WIGGLE", 50.0).to_radians();
                if wig > 0.0 && nearest.is_some() {
                    let period = knob(view.team, "T_WIGGLE_P", 8.0);
                    let phase = (h.e.index() % 13) as f32 * 0.48;
                    dir = Vec2::from_angle(wig * (std::f32::consts::TAU * self.time / period + phase).sin()).rotate(dir);
                }
                let edge = half - 20.0;
                let mut goal = Vec3::new(pos.x + dir.x * 35.0, 0.0, pos.z + dir.y * 35.0);
                if goal.x.abs() > edge || goal.z.abs() > edge {
                    // Running off the field: turn back.
                    mem.side = -mem.side;
                    goal.x = goal.x.clamp(-edge, edge);
                    goal.z = goal.z.clamp(-edge, edge);
                }
                if !nav::tank_drivable(view.terrain, view.blocks, goal.x.floor() as i32, goal.z.floor() as i32, 2) {
                    mem.side = -mem.side;
                }
                mem.goal = goal;
            }
            // CRUISE (1.6x with the goal 30m+ off) is the brain's call in a
            // fight too (ruling 6 overruled), and the new house brain took
            // it: at walking pace the weave held its distance and lost 2-14
            // to it and to the sparring partner; cruising, 16-0 and 6-10
            // (16 seeds both ways).
            // (`T_SCOUT_WALK`: before any contact, walk — the sparring
            // partner crept up at ~2 m/s and caught ours cruising into view.)
            let scouting = nearest.is_none();
            let mut cruise = (scouting && knob(view.team, "T_SCOUT_WALK", 0.0) <= 0.0) || (!scouting && knob(view.team, "T_CRUISE", 1.0) > 0.0);
            // THROTTLE (`T_THROTTLE` s): in contact, cruise and walk by
            // turns at irregular intervals — a shell flies ~5s at 250m,
            // and a hull that changes speed is ten metres off any
            // straight-line lead.
            let throttle = knob(view.team, "T_THROTTLE", 0.0);
            if throttle > 0.0 && nearest.is_some() {
                let leg = (self.time / throttle + (h.e.index() % 7) as f32 * 0.37).floor() as u64;
                let mut x = leg.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (h.e.to_bits().wrapping_mul(0xBF58_476D_1CE4_E5B9));
                x ^= x >> 29;
                cruise = x % 2 == 0;
            }
            // LOOKS (`T_TRACK_SEEN`): a crew looks at the hull it tracks every
            // scan and at a third of the rest; tracking the gun's pick — often
            // a hull only a mate can see — spends the look on nothing. With
            // it on, a crew whose gun isn't laid on a tracked hull tracks the
            // enemy it saw best on its last look.
            let mut track = mem.target;
            if knob(view.team, "T_TRACK_SEEN", 0.0) > 0.0 && !matches!(aim, Aim::Tracked) {
                if let Some(v) = h.in_view.iter().filter(|v| v.area >= acfg::SEE).max_by(|a, b| a.area.total_cmp(&b.area)) {
                    track = Some(v.e);
                }
            }
            orders.push((h.e, HullCmd { goal: mem.goal, cruise, track, aim, fire, ..Default::default() }));
        }
        orders
    }
}
