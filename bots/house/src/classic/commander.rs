//! The classic COMMANDER: turns mode state into explicit per-unit
//! ORDERS. Units execute their order plus local reflexes (dodging
//! grenades, punching glass, unsticking) in `executor`.
//!
//! This is the coordination brain: filling rocket mounts, manning the
//! defensive stations, spreading an assault envelope across bearings,
//! and calling the dive when a flag stands open all happen HERE, as an
//! assignment problem solved centrally — not as per-bot dice rolls that
//! merely correlate. Mode-specific logic is one small planner function
//! per mode; everything else is shared machinery.

use std::collections::BTreeMap;

use bevy::prelude::*;

use super::prefs as ai_prefs;
use super::{AttackFocus, Bot};
use crate::core::blocks::BlockStore;
use crate::core::brain::{InfantryCtx, InfantryView};
use crate::core::config::{assault as acfg, GameMode};
use crate::core::plugin::{AssaultState, ConquestState, Emplacements, KothState, Stations, ZombieState};
use crate::core::rng::Rng;

/// What a unit has been told to do. Executors treat these as goals, not
/// scripts — combat happens opportunistically along the way.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Order {
    /// Loiter near a point (pre-battle staging); fight only if pressed.
    Stage { at: Vec3 },
    /// Default: hunt and fight around an anchor.
    Skirmish { around: Vec3 },
    /// Advance on a position. `dive` = the objective is open, take it —
    /// no flinching inside the final approach.
    Push { to: Vec3, dive: bool },
    /// Take this post and fight FROM it (barricade, berm, parapet).
    Hold { at: Vec3 },
    /// Crew rocket mount `mount` (climb its route, stand at the seat).
    Man { mount: usize },
}

impl Default for Order {
    fn default() -> Self {
        Order::Skirmish { around: Vec3::ZERO }
    }
}

/// A unit available for assignment this planning pass.
struct Avail {
    entity: Entity,
    pos: Vec3,
    /// Current order, for assignment stability (don't churn posts).
    current: Order,
    /// Assault attacker's angle of attack (radians), rolled at spawn.
    angle: f32,
}

/// Replan the side's orders (every 0.8s; `timer` counts down to it).
#[allow(clippy::too_many_arguments)]
pub fn plan(
    timer: &mut f32,
    orders: &mut BTreeMap<Entity, Order>,
    bots: &BTreeMap<Entity, Bot>,
    focus: &mut AttackFocus,
    stations: &mut Stations,
    view: &InfantryView,
    ctx: &mut InfantryCtx,
) {
    let team = view.team;
    // The general-assault commitment burns down in real time — a called
    // assault is pressed home, not re-litigated every replan. (Blue's:
    // the attackers' commander is the one that calls it.)
    if team == 0 {
        focus.hold = (focus.hold - view.dt).max(0.0);
    }
    *timer -= view.dt;
    if *timer > 0.0 {
        return;
    }
    *timer = 0.8;
    // Snapshot everyone once for open-flag checks.
    let fighters: Vec<(u8, Vec3, bool)> = view.fighters.iter().map(|s| (s.team, s.pos, s.alive)).collect();
    let mut avail: Vec<Avail> = view
        .units
        .iter()
        .filter(|u| u.body.alive)
        .map(|u| Avail {
            entity: u.e,
            pos: u.pos,
            current: orders.get(&u.e).copied().unwrap_or_default(),
            angle: bots.get(&u.e).map_or(0.0, |b| b.attack_angle),
        })
        .collect();
    // A wave-wiped team still gets a planning pass in assault: the blue
    // commander must keep publishing AttackFocus (the tank consumes it —
    // an empty flag is still the tank's window even with no infantry
    // alive to escort it).
    if avail.is_empty() && !matches!(view.mode, GameMode::Assault) {
        return;
    }
    let new: Vec<(Entity, Order)> = match view.mode {
        GameMode::Assault => match view.assault.filter(|a| a.winner.is_none()) {
            Some(a) => plan_assault(team, a, &fighters, stations, focus, view.emplacements, view.blocks, &mut avail),
            None => vec![],
        },
        GameMode::Koth => match view.koth.filter(|k| k.winner.is_none()) {
            Some(k) => plan_koth(team, k, &mut avail, ctx.rng),
            None => vec![],
        },
        GameMode::Conquest => match view.conquest.filter(|c| c.winner.is_none()) {
            Some(c) => plan_conquest(team, c, &fighters, &mut avail),
            None => vec![],
        },
        GameMode::Deathmatch => plan_deathmatch(team, &fighters, &mut avail),
        // No infantry to command.
        GameMode::Tanks => vec![],
        GameMode::Zombie => match view.zombie.filter(|z| z.winner.is_none()) {
            // The horde takes no orders — it hunts (executor).
            Some(z) if team == 0 => plan_zombie(z, &mut avail),
            _ => vec![],
        },
    };
    for (e, order) in new {
        orders.insert(e, order);
    }
}

/// Pull the available unit nearest to `p` (stability bonus: a unit
/// already doing `prefer` counts as closer). Removes it from the pool.
fn take_nearest(avail: &mut Vec<Avail>, p: Vec3, prefer: impl Fn(&Order) -> bool) -> Option<Avail> {
    let idx = avail
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let da = (a.pos.x - p.x).powi(2) + (a.pos.z - p.z).powi(2)
                - if prefer(&a.current) { 400.0 } else { 0.0 };
            let db = (b.pos.x - p.x).powi(2) + (b.pos.z - p.z).powi(2)
                - if prefer(&b.current) { 400.0 } else { 0.0 };
            da.total_cmp(&db)
        })
        .map(|(i, _)| i)?;
    Some(avail.swap_remove(idx))
}

fn count_near(fighters: &[(u8, Vec3, bool)], team: u8, p: Vec3, r: f32) -> usize {
    fighters
        .iter()
        .filter(|(t, fp, alive)| *alive && *t == team && ((fp.x - p.x).powi(2) + (fp.z - p.z).powi(2)) < r * r)
        .count()
}

#[allow(clippy::too_many_arguments)]
fn plan_assault(
    team: u8,
    a: &AssaultState,
    fighters: &[(u8, Vec3, bool)],
    stations: &mut Stations,
    focus: &mut AttackFocus,
    emplacements: &Emplacements,
    blocks: &BlockStore,
    avail: &mut Vec<Avail>,
) -> Vec<(Entity, Order)> {
    let mut orders = Vec::new();
    let front = a.front.min(a.flags.len() - 1);
    let fp = a.flags[front].0;
    let prev = a.flags[front.saturating_sub(1)].0;
    let toward = Vec3::new(prev.x - fp.x, 0.0, prev.z - fp.z).normalize_or_zero();
    let perp = Vec3::new(-toward.z, 0.0, toward.x);

    if team == 0 {
        // Setup: FORM UP — two ranks abreast just forward of home,
        // facing the front. An army massing for the push, not brownian
        // motion around the flag. Slots keyed to entity order so they
        // stay stable across replans.
        if a.setup_left > 0.0 {
            let home = a.flags[0].0;
            let next = a.flags[1.min(a.flags.len() - 1)].0;
            let tfwd = Vec3::new(next.x - home.x, 0.0, next.z - home.z).normalize_or_zero();
            let pf = Vec3::new(-tfwd.z, 0.0, tfwd.x);
            avail.sort_by_key(|u| u.entity.index());
            let n = avail.len();
            for (i, u) in avail.drain(..).enumerate() {
                let rank = (i % 2) as f32;
                let lane = i as f32 - (n as f32 - 1.0) * 0.5;
                let slot = home + tfwd * (10.0 - rank * 4.0) + pf * lane * 3.2;
                orders.push((u.entity, Order::Stage { at: slot }));
            }
            return orders;
        }
        // Conversion logic: fire superiority near the flag means the
        // suppression is WON — call the general assault and take it.
        let blue_near = count_near(fighters, 0, fp, 35.0);
        let red_near = count_near(fighters, 1, fp, 35.0);
        // Superiority, an empty flag, or the thin seconds right after a
        // defensive wave has been wiped: all of them are the window.
        // Superiority is EITHER ratio: hard 2:1, or the softer 1.5:1
        // plus three bodies — the second path lets a siege against a
        // thick garrison convert once attrition tilts it (2:1 alone is
        // unreachable there, and a siege that can never convert just
        // trades with the respawns forever). Both are ratios on
        // purpose: a flat margin ("5 more than them") reads as instant
        // superiority at large team sizes and hurls the whole army at
        // an intact line on the opening bell.
        let superiority =
            blue_near >= red_near * 2 + 2 || blue_near >= red_near * 3 / 2 + 3;
        // "Broken" means broken: nobody left close enough to contest a
        // dive (grenade range of the flag), AND we actually have bodies
        // forward to exploit it — or the garrison is wiped outright.
        // (An 8m bare-flag check was true from t=0 of every battle:
        // defenders hold STATIONS 10-25m out, that's what stations
        // are. It latched a permanent general assault at the opening
        // bell and sent everyone — tank included — charging an intact
        // line.)
        let contesters = count_near(fighters, 1, fp, 20.0);
        focus.line_broken = (contesters == 0 && blue_near >= 3) || red_near <= 2;
        if superiority || focus.line_broken {
            focus.hold = 12.0;
        }
        focus.general_assault = focus.hold > 0.0;
        // TWO-LEG BANZAI PATH — the heart of assault mode. Not "send them
        // to an arc and squeeze it"; that was hesitant and funneled.
        // Instead every man runs a free two-leg path: strike OUT at his
        // own random angle of attack to the halfway mark, then TURN and
        // charge the enemy base. The outward leg fans the wave; the turn
        // converges it — a banzai from spread positions, no arc to hold
        // and no radius to constrict.
        //
        // The staging waypoint W sits partway out from the flag, fanned
        // off the axis by the man's angle; past it (inside that distance)
        // he commits and dives. It's HALF the spawn-to-flag distance but
        // CAPPED — on the big maps the flags are ~180m apart, so an
        // uncapped "halfway" parks two-thirds of the force on a ring back
        // at their own base and they mill there instead of advancing.
        // The cap keeps the staging ring up near the front line.
        let half = (((prev.x - fp.x).powi(2) + (prev.z - fp.z).powi(2)).sqrt() * 0.5).min(45.0);
        // ENCIRCLE, DON'T DOGPILE. Past the turn, only a small capture
        // squad dives the flag itself — the nearest men, more of them
        // once superiority is won. Everyone else closes onto an inner
        // ring at his OWN bearing and fights from it: the objective is
        // enveloped from every side instead of 20 men converging on one
        // 3m touch circle where a single rocket kills half of them.
        let inside: Vec<usize> = (0..avail.len())
            .filter(|&i| {
                let p = avail[i].pos;
                ((p.x - fp.x).powi(2) + (p.z - fp.z).powi(2)).sqrt() <= half
            })
            .collect();
        let squad = if focus.general_assault {
            (inside.len() / 3).max(acfg::DIVE_SQUAD)
        } else {
            acfg::DIVE_SQUAD
        };
        let mut by_dist = inside.clone();
        by_dist.sort_by(|&a, &b| {
            let da = (avail[a].pos - fp).xz().length_squared();
            let db = (avail[b].pos - fp).xz().length_squared();
            da.total_cmp(&db)
        });
        let divers: Vec<Entity> = by_dist.iter().take(squad).map(|&i| avail[i].entity).collect();
        // Ring slots are EVENLY spaced across the arc, handed out in
        // order of each man's current bearing (so nobody crosses the
        // ring to reach his slot). Random per-man angles leave gaps and
        // knots; even slots are what make it a line. The radius grows
        // with headcount to keep ~RING_SPACING between men, and once it
        // hits RING_MAX alternate men step back into a second rank.
        let bearing = |p: Vec3| {
            let rel = Vec3::new(p.x - fp.x, 0.0, p.z - fp.z);
            (toward.x * rel.z - toward.z * rel.x).atan2(toward.x * rel.x + toward.z * rel.z)
        };
        let mut ring: Vec<(f32, Entity)> = inside
            .iter()
            .filter(|&&i| !divers.contains(&avail[i].entity))
            .map(|&i| (bearing(avail[i].pos), avail[i].entity))
            .collect();
        ring.sort_by(|a, b| a.0.total_cmp(&b.0));
        let arc = acfg::RING_ARC.to_radians();
        let n = ring.len().max(1) as f32;
        let want_r = n * acfg::RING_SPACING / (2.0 * arc);
        let ring_r = want_r.clamp(acfg::RING_RADIUS, acfg::RING_MAX);
        let two_ranks = want_r > acfg::RING_MAX;
        let slot = |k: usize| -> Vec3 {
            let b = -arc + (k as f32 + 0.5) * (2.0 * arc / n);
            let (s, c) = b.sin_cos();
            // Inverse of `bearing`: perp is +90° in its (cross, dot) frame.
            let dir = toward * c + perp * s;
            let r = if two_ranks && k % 2 == 1 { ring_r + acfg::RING_SPACING } else { ring_r };
            fp + dir * r
        };
        for u in avail.drain(..) {
            let (s, c) = u.angle.sin_cos();
            let dir = Vec3::new(toward.x * c - toward.z * s, 0.0, toward.x * s + toward.z * c);
            let cur = ((u.pos.x - fp.x).powi(2) + (u.pos.z - fp.z).powi(2)).sqrt();
            let (to, dive) = if cur > half {
                // Outward leg: head for the fanned halfway staging point
                // via the field (spreads, dodges, throws on the move).
                (fp + dir * half, false)
            } else if divers.contains(&u.entity) {
                // The capture squad: committed, straight onto the flag.
                (fp, true)
            } else {
                // The ring: my evenly spaced slot around the flag.
                let k = ring.iter().position(|(_, e)| *e == u.entity).unwrap_or(0);
                (slot(k), false)
            };
            orders.push((u.entity, Order::Push { to, dive }));
        }
    } else {
        // RED: mounts first, then the station line, then a mobile reserve.
        // Spread the gunners ACROSS buildings before doubling up: each
        // building's two mounts sit at consecutive indices, so man the
        // even ones (one gun per building) in the first pass and the odd
        // ones in the second. Every building opens fire — wider arcs —
        // even when there aren't enough crews to work all eight guns.
        for pass in [0usize, 1] {
            for (mi, emp) in emplacements.0.iter().enumerate() {
                if mi % 2 != pass || !emp.alive || emp.occupant.is_some() {
                    continue;
                }
                let d2 = (emp.pos.x - fp.x).powi(2) + (emp.pos.z - fp.z).powi(2);
                if d2 > 40.0 * 40.0 {
                    continue;
                }
                if let Some(u) = take_nearest(avail, emp.pos, |o| matches!(o, Order::Man { mount } if *mount == mi)) {
                    orders.push((u.entity, Order::Man { mount: mi }));
                }
            }
        }
        // Keep the gunner seated: whoever occupies a FRONT mount keeps that
        // order. Gunners on a fort already lost are released to fall back
        // — left seated, they shelled the attackers' muster point (which
        // IS the captured flag) for the rest of their lives.
        for (mi, emp) in emplacements.0.iter().enumerate() {
            if (emp.pos.x - fp.x).powi(2) + (emp.pos.z - fp.z).powi(2) > 40.0 * 40.0 {
                continue;
            }
            if let Some(occ) = emp.occupant {
                if let Some(i) = avail.iter().position(|u| u.entity == occ) {
                    let u = avail.swap_remove(i);
                    orders.push((u.entity, Order::Man { mount: mi }));
                }
            }
        }
        // Stations at the front base.
        for si in 0..stations.0.len() {
            if stations.0[si].base != front {
                stations.0[si].holder = None;
                continue;
            }
            let sp = stations.0[si].pos;
            // Keep a live holder in place.
            if let Some(h) = stations.0[si].holder {
                if let Some(i) = avail.iter().position(|u| u.entity == h) {
                    let u = avail.swap_remove(i);
                    orders.push((u.entity, Order::Hold { at: sp }));
                    continue;
                }
                stations.0[si].holder = None;
            }
            if let Some(u) = take_nearest(avail, sp, |o| matches!(o, Order::Hold { .. })) {
                stations.0[si].holder = Some(u.entity);
                orders.push((u.entity, Order::Hold { at: sp }));
            }
        }
        // RESERVE POSTS: evenly spaced across the fort frontage in two
        // staggered ranks inside the hold band, each claimed by the
        // nearest free defender (incumbents keep theirs). The reserve
        // used to "skirmish" around an anchor re-rolled every replan —
        // in practice pure combat movement, so every man converged on
        // the same cover against the same nearest attacker and half the
        // defense stood in grenade-sized knots.
        let prefs = ai_prefs::prefs(GameMode::Assault, 1);
        let n = avail.len();
        let lanes = n.div_ceil(2).max(1);
        let step = 2.0 * prefs.hold_spread / lanes as f32;
        let mut slots: Vec<Vec3> = (0..n)
            .map(|k| -> Option<Vec3> {
                let (rank, lane) = (k % 2, k / 2);
                let lat = -prefs.hold_spread + (lane as f32 + 0.5 + 0.5 * rank as f32) * step;
                let depth = if rank == 0 {
                    prefs.hold_min + 0.35 * (prefs.hold_max - prefs.hold_min)
                } else {
                    prefs.hold_max
                };
                let mut p = fp + toward * depth + perp * lat.min(prefs.hold_spread);
                // Under open sky: a post inside a fort building's hollow
                // ground floor passes a body-height solid check, and the
                // reserve then jammed into it through one door. Slide
                // outward along the axis until clear; drop it if never.
                for _ in 0..4 {
                    let (ix, iz) = (p.x.floor() as i32, p.z.floor() as i32);
                    if !(0..12).any(|dy| blocks.has(ix, fp.y.floor() as i32 + dy, iz)) {
                        return Some(p);
                    }
                    p += toward * 2.5;
                }
                None
            })
            .flatten()
            .collect();
        // Fill the slots nearest the enemy approach first.
        slots.sort_by(|a, b| (*b - fp).dot(toward).total_cmp(&(*a - fp).dot(toward)));
        for slot in slots {
            if let Some(u) = take_nearest(avail, slot, |o| matches!(o, Order::Hold { at } if (*at - slot).length_squared() < 9.0)) {
                orders.push((u.entity, Order::Hold { at: slot }));
            }
        }
        // Anyone left (every post in a wall): skirmish the band.
        for u in avail.drain(..) {
            orders.push((u.entity, Order::Skirmish { around: fp + toward * prefs.hold_max }));
        }
    }
    orders
}

fn plan_koth(
    team: u8,
    k: &KothState,
    avail: &mut Vec<Avail>,
    rng: &mut Rng,
) -> Vec<(Entity, Order)> {
    let mut orders = Vec::new();
    let fp = k.flag_pos;
    if k.owner == Some(team) {
        // Owners ring the hill and hold.
        let n = avail.len();
        let mut i = 0usize;
        while let Some(u) = take_nearest(avail, fp, |o| matches!(o, Order::Hold { .. })) {
            let ang = i as f32 / n.max(1) as f32 * std::f32::consts::TAU;
            let at = fp + Vec3::new(ang.cos(), 0.0, ang.sin()) * rng.range(7.0, 14.0);
            orders.push((u.entity, Order::Hold { at }));
            i += 1;
        }
    } else {
        // Contenders: a dive squad ALWAYS goes for the flag, everyone
        // else presses (the assault rule). Diving only when <=1 holder
        // stood within 8m meant never — the owners' ring sits 7-14m
        // out — so the first team to touch the hill held it all match.
        let dive_n = acfg::DIVE_SQUAD;
        for i in 0.. {
            let Some(u) = take_nearest(avail, fp, |o| matches!(o, Order::Push { .. })) else { break };
            let dive = i < dive_n;
            let jitter = Vec3::new(rng.range(-9.0, 9.0), 0.0, rng.range(-9.0, 9.0));
            orders.push((u.entity, Order::Push { to: if dive { fp } else { fp + jitter }, dive }));
        }
    }
    orders
}

fn plan_conquest(
    team: u8,
    c: &ConquestState,
    fighters: &[(u8, Vec3, bool)],
    avail: &mut Vec<Avail>,
) -> Vec<(Entity, Order)> {
    let mut orders = Vec::new();
    let targets: Vec<Vec3> = c.points.iter().filter(|p| p.owner != Some(team)).map(|p| p.pos).collect();
    if targets.is_empty() {
        // Everything is ours: garrison the points.
        let posts: Vec<Vec3> = c.points.iter().map(|p| p.pos).collect();
        let mut i = 0usize;
        while let Some(u) = take_nearest(avail, posts[i % posts.len()], |o| matches!(o, Order::Hold { .. })) {
            orders.push((u.entity, Order::Hold { at: posts[i % posts.len()] }));
            i += 1;
        }
        return orders;
    }
    // Spread the force across contested points, nearest units first.
    // The first two sent at each point always dive for it (as in
    // assault/KOTH); the rest only when it's lightly held. Gating every
    // dive on "<=1 defender near" meant a held point was never touched,
    // so the first team to take ground snowballed to elimination.
    let mut i = 0usize;
    while !avail.is_empty() {
        let t = targets[i % targets.len()];
        if let Some(u) = take_nearest(avail, t, |o| matches!(o, Order::Push { .. })) {
            let dive = i / targets.len() < 2 || count_near(fighters, 1 - team, t, 8.0) <= 1;
            orders.push((u.entity, Order::Push { to: t, dive }));
        }
        i += 1;
    }
    orders
}

fn plan_deathmatch(team: u8, fighters: &[(u8, Vec3, bool)], avail: &mut Vec<Avail>) -> Vec<(Entity, Order)> {
    // Skirmish around the enemy centroid.
    let mut c = Vec3::ZERO;
    let mut n = 0;
    for (t, p, alive) in fighters {
        if *alive && *t != team {
            c += *p;
            n += 1;
        }
    }
    let around = if n > 0 { c / n as f32 } else { Vec3::ZERO };
    avail.drain(..).map(|u| (u.entity, Order::Skirmish { around })).collect()
}

/// Zombie mode survivors: the squad packs into an even disc inside the
/// target node's gather radius (sunflower slots — a ring can't hold a
/// big squad), slots and men both sorted by bearing so nobody crosses
/// the squad. Moving out it's a dive (path beats combat positioning —
/// the node is only secured when ALL of them stand on it); once
/// secured, they hold their slots and fight from them until the squad
/// moves on.
fn plan_zombie(z: &ZombieState, avail: &mut [Avail]) -> Vec<(Entity, Order)> {
    let node = z.nodes[z.target];
    let bearing = |p: Vec3| (p.z - node.z).atan2(p.x - node.x);
    avail.sort_by(|a, b| bearing(a.pos).total_cmp(&bearing(b.pos)));
    let n = avail.len().max(1);
    // ~5 m² a man, kept off the rim of the gather radius.
    let r = (1.3 * (n as f32).sqrt()).min(crate::core::config::zombie::GATHER_RADIUS - 1.5);
    let mut slots: Vec<Vec3> = (0..n)
        .map(|i| {
            let (rad, ang) = (r * ((i as f32 + 0.5) / n as f32).sqrt(), i as f32 * 2.39996);
            node + Vec3::new(ang.cos() * rad, 0.0, ang.sin() * rad)
        })
        .collect();
    slots.sort_by(|a, b| bearing(*a).total_cmp(&bearing(*b)));
    avail
        .iter()
        .zip(slots)
        .map(|(a, slot)| {
            let order = if z.advance_in.is_some() { Order::Hold { at: slot } } else { Order::Push { to: slot, dive: true } };
            (a.entity, order)
        })
        .collect()
}
