//! Allocate the squad from the current score, objectives and sightings.
//! Destinations are kept until the next assignment, while individuals can
//! react to new contacts on the way.

use bevy::prelude::*;
use std::collections::BTreeMap;

use super::foot::Scene;
use super::{flat, left};
use crate::core::brain::{Aim, HullCmd, Unit};
use crate::core::config::{emplacement, tank, GameMode};
use crate::core::plugin::ConquestState;

#[derive(Copy, Clone, Default)]
pub enum Job {
    #[default]
    Roam,
    Take(Vec3),
    Guard(Vec3),
    Crew(usize),
    Gather(Vec3),
    Pursue,
}

type Jobs = BTreeMap<Entity, Job>;

pub fn assign(s: &Scene, jobs: &mut Jobs) {
    let v = s.v;
    let mut men: Vec<_> = v.units.iter().filter(|u| u.body.alive).collect();
    let n = men.len();
    if n == 0 {
        return;
    }
    let mut next = Jobs::new();
    if let Some(z) = v.zombie {
        // Once gathered, the current node no longer needs guarding. Use
        // the changeover time to cross the exposed part of the next leg.
        let i = (z.target + usize::from(z.advance_in.is_some())).min(z.nodes.len() - 1);
        let goal = z.nodes[i];
        let line = flat(goal - z.nodes[i.saturating_sub(1)]).normalize_or(Vec3::X);
        men.sort_by(|a, b| a.pos.dot(left(line)).total_cmp(&b.pos.dot(left(line))));
        for (k, u) in men.iter().enumerate() {
            let job = if u.zombie {
                Job::Pursue
            } else {
                let dx = 4.0 * ((k as f32 + 0.5) / n as f32 - 0.5);
                Job::Gather(goal + left(line) * dx)
            };
            next.insert(u.e, job);
        }
    } else if let Some(c) = v.conquest {
        conquest(s, c, &men, jobs, &mut next);
    } else if let Some(hill) = v.koth {
        let p = hill.flag_pos;
        let ours = hill.owner == Some(v.team);
        let axis = if v.team == 0 { Vec3::X } else { Vec3::NEG_X };
        men.sort_by(|a, b| a.pos.distance_squared(p).total_cmp(&b.pos.distance_squared(p)));
        // First touch is disproportionately valuable. Once it's ours,
        // challenge each incoming wave well before it reaches the hill.
        let runners = if ours { n.div_ceil(9) } else { n.div_ceil(2) };
        for u in men.drain(..runners) {
            next.insert(u.e, Job::Take(p));
        }
        let count = men.len();
        men.sort_by(|a, b| a.pos.z.total_cmp(&b.pos.z));
        for (j, u) in men.iter().enumerate() {
            let offset = ((j as f32 + 0.5) / count as f32 - 0.5) * 48.0;
            let depth = if ours { 29.0 + (j % 2) as f32 * 13.0 } else { 11.0 };
            next.insert(u.e, Job::Guard(p + axis * depth + Vec3::Z * offset));
        }
    } else if let Some(a) = v.assault {
        let f = a.front.min(a.flags.len() - 1);
        let p = a.flags[f].0;
        let axis = flat(p - a.flags[f.saturating_sub(1)].0).normalize_or(Vec3::X);
        let side = left(axis);
        if v.team == 1 && n >= 4 {
            // Avoid changing a crew mid-climb. The route belongs to the
            // emplacement, not to the unit which happens to be closest.
            for (index, emp) in v
                .emplacements
                .0
                .iter()
                .enumerate()
                .filter(|(_, e)| e.alive && e.pos.distance(p) < 38.0)
                .take(n / 4)
            {
                let cost = |u: &Unit| {
                    if emp.occupant == Some(u.e) {
                        return -1000.0;
                    }
                    let assigned = matches!(jobs.get(&u.e), Some(Job::Crew(i)) if *i==index);
                    u.pos.distance(emp.route.first().copied().unwrap_or(emp.pos))
                        - if assigned { 50.0 } else { 0.0 }
                };
                if let Some((idx, _)) = men
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| cost(a).total_cmp(&cost(b)))
                {
                    next.insert(men.remove(idx).e, Job::Crew(index));
                }
            }
        }
        men.sort_by(|a, b| a.pos.distance_squared(p).total_cmp(&b.pos.distance_squared(p)));
        let runners = if v.team == 0 {
            men.len().div_ceil(3)
        } else {
            men.len().div_ceil(16)
        };
        for u in men.drain(..runners) {
            next.insert(u.e, Job::Take(p));
        }
        men.sort_by(|a, b| a.pos.dot(side).total_cmp(&b.pos.dot(side)));
        let count = men.len();
        for (i, u) in men.iter().enumerate() {
            let lane = (i as f32 + 0.5) / count as f32 - 0.5;
            let (at, width) = if v.team == 1 {
                (-(12.0 + 15.0 * (i % 3) as f32), 74.0)
            } else {
                // Enter on both sides of the road. Once through the fort
                // the other half of the squad can already be moving on.
                (if i % 2 == 0 { 12.0 } else { -7.0 }, 54.0)
            };
            next.insert(u.e, Job::Guard(p + side * (width * lane) + axis * at));
        }
    } else if v.mode == GameMode::Deathmatch {
        for u in men {
            next.insert(u.e, Job::Roam);
        }
    }
    *jobs = next;
}

/// A point earns both score and revives. Buy the first visit cheaply,
/// then price each extra visit according to the contest there. Give a
/// unit already on the way a travel credit so it finishes the trip.
fn conquest(s: &Scene, c: &ConquestState, men: &[&Unit], old: &Jobs, next: &mut Jobs) {
    let mut visits = vec![0usize; c.points.len()];
    let team = s.v.team;
    let mut bids = Vec::new();
    for (j, p) in c.points.iter().enumerate() {
        let pressure: f32 = s
            .foes
            .iter()
            .map(|e| (1.25 - e.pos.distance(p.pos) / 54.0).clamp(0.0, 1.0) * (1.0 - e.age / 9.0))
            .sum();
        let ours = p.owner == Some(team);
        let priority = if ours {
            -18.0
        } else if p.owner.is_none() {
            32.0
        } else {
            19.0
        };
        for u in men {
            let stay = matches!(old.get(&u.e), Some(Job::Take(q) | Job::Guard(q)) if q.distance(p.pos)<21.0);
            let d = flat(u.pos - p.pos).length();
            let cost = d - priority - if stay { 20.0 } else { 0.0 };
            bids.push((cost, u.e, j, pressure, ours));
        }
    }
    while next.len() < men.len() {
        let mut best = None;
        let mut min = f32::INFINITY;
        for &(base, e, j, pressure, ours) in &bids {
            if next.contains_key(&e) {
                continue;
            }
            let k = visits[j] as f32;
            let penalty = if k == 0.0 {
                if ours {
                    15.0 - 24.0 * pressure.min(3.0)
                } else {
                    -48.0
                }
            } else if ours && pressure < 0.2 {
                125.0 + 51.0 * k
            } else {
                30.0 * k - 24.0 * pressure.min(k + 1.0)
            };
            let score = base + penalty;
            if score < min {
                min = score;
                best = Some((e, j, ours));
            }
        }
        let Some((e, j, ours)) = best else { break };
        let k = visits[j];
        visits[j] += 1;
        let p = c.points[j].pos;
        let job = if k == 0 || (!ours && k == 1) {
            Job::Take(p)
        } else {
            let angle = (k % 4) as f32 * std::f32::consts::FRAC_PI_2;
            Job::Guard(p + Vec3::new(angle.cos(), 0.0, angle.sin()) * 13.0)
        };
        next.insert(e, job);
    }
}

pub fn mounted(s: &Scene, i: usize) -> Option<Vec3> {
    let mount = s.v.emplacements.0.get(i)?;
    let start = mount.pos + Vec3::Y * emplacement::MUZZLE;
    let mut best = None;
    let mut high = 0.0;
    for &e in &s.foes {
        let d = e.pos.distance(start);
        if d < emplacement::RANGE_MIN || e.age > 1.5 {
            continue;
        }
        let hit = e.pos + flat(e.vel) * (e.age + d / emplacement::SPEED).min(2.0);
        let value = 1.0
            + s.foes
                .iter()
                .filter(|o| o.e != e.e && o.pos.distance_squared(e.pos) < 9.0 * 9.0)
                .count() as f32;
        let score = value / (d + 20.0 + 40.0 * e.age);
        if score > high
            && hit.distance(start) >= emplacement::RANGE_MIN
            && !s.allies.iter().any(|a| a.pos.distance_squared(hit) < 9.0 * 9.0)
        {
            best = Some(hit);
            high = score;
        }
    }
    best.or_else(|| {
        s.v.enemy_hulls
            .iter()
            .copied()
            .find(|p| p.distance(start) >= emplacement::RANGE_MIN)
    })
}

pub fn support(s: &Scene) -> Vec<(Entity, HullCmd)> {
    let Some(flag) = s.flag else { return Vec::new() };
    s.v.hulls
        .iter()
        .map(|h| {
            let mut goal = flag;
            let mut best = 0.0;
            for foe in &s.foes {
                let dist = foe.pos.distance(h.pos);
                if dist < tank::RANGE_MIN || foe.age > 2.0 {
                    continue;
                }
                let p = foe.pos + flat(foe.vel) * (foe.age + dist / tank::SHOT_SPEED).min(2.0);
                if s.allies.iter().any(|a| a.pos.distance_squared(p) < 9.0 * 9.0) {
                    continue;
                }
                let nearby = s
                    .foes
                    .iter()
                    .filter(|o| o.pos.distance_squared(foe.pos) < 8.0 * 8.0)
                    .count();
                let score = nearby as f32 / (1.0 + dist / 60.0 + foe.age);
                if score > best {
                    goal = p;
                    best = score;
                }
            }
            (
                h.e,
                HullCmd {
                    goal: flag,
                    cruise: s.foes.is_empty() && s.v.enemy_hulls.is_empty(),
                    aim: Aim::Point(goal),
                    fire: best > 0.0,
                    standoff: 26.0,
                    bombard: true,
                    ..Default::default()
                },
            )
        })
        .collect()
}
