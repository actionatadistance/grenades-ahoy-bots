//! Allocate the squad from the current score, objectives and sightings.
//! Destinations are kept until the next assignment, while individuals can
//! react to new contacts on the way.

use bevy::prelude::*;
use std::collections::BTreeMap;

use super::foot::{Scene, RUN};
use super::{flat, left};
use crate::core::brain::{Aim, HullCmd, Seen, Unit};
use crate::core::config::{emplacement, tank, GameMode};
use crate::core::plugin::{CapPoint, ConquestState};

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
        // A lone runner could touch the flag, then lose it before
        // anyone else arrived. Leave enough escorts on both sides to
        // cover the next touch without sharing a burst in the centre.
        let runners = if ours { n.div_ceil(9) } else { n.div_ceil(3) };
        for u in men.drain(..runners) {
            next.insert(u.e, Job::Take(p));
        }
        let count = men.len();
        men.sort_by(|a, b| a.pos.z.total_cmp(&b.pos.z));
        for (j, u) in men.iter().enumerate() {
            let offset = ((j as f32 + 0.5) / count as f32 - 0.5) * 62.0;
            let depth = if ours { 33.0 + (j % 2) as f32 * 13.0 } else { 11.0 };
            next.insert(u.e, Job::Guard(p + axis * depth + Vec3::Z * offset));
        }
    } else if let Some(a) = v.assault {
        let f = a.front.min(a.flags.len() - 1);
        let p = a.flags[f].0;
        let axis = flat(p - a.flags[f.saturating_sub(1)].0).normalize_or(Vec3::X);
        if v.team == 0 {
            advance(&mut men, p, axis, &mut next);
        } else {
            defend(s, &mut men, p, axis, jobs, &mut next);
        }
    } else if v.mode == GameMode::Deathmatch {
        for u in men {
            next.insert(u.e, Job::Roam);
        }
    }
    *jobs = next;
}

/// Give the centre lane to fighters already close enough for a dash.
/// Behind them the road used to funnel the entire wave through one gap.
/// Set a wider series of waypoints on the crossing and close in at the fort.
fn advance(men: &mut Vec<&Unit>, flag: Vec3, axis: Vec3, next: &mut Jobs) {
    let side = left(axis);
    men.sort_by(|a, b| {
        a.pos
            .distance_squared(flag)
            .total_cmp(&b.pos.distance_squared(flag))
    });
    let near = men.iter().take_while(|u| u.pos.distance(flag) < 33.0).count();
    let runners = men.len().div_ceil(6).min(near);
    for u in men.drain(..runners) {
        next.insert(u.e, Job::Take(flag));
    }
    men.sort_by(|a, b| a.pos.dot(side).total_cmp(&b.pos.dot(side)));
    for (i, u) in men.iter().enumerate() {
        let lane = (i as f32 + 0.5) / men.len() as f32 - 0.5;
        let remaining = (flag - u.pos).dot(axis);
        let width = 88.0 + 40.0 * ((remaining - 18.0) / 26.0).clamp(0., 1.);
        let depth = if remaining > 32.0 {
            (remaining - 27.0).min(66.0)
        } else if i % 3 == 0 {
            -16.0
        } else {
            16.0
        };
        next.insert(u.e, Job::Guard(flag + side * width * lane - axis * depth));
    }
}

fn defend(s: &Scene, men: &mut Vec<&Unit>, p: Vec3, axis: Vec3, jobs: &Jobs, next: &mut Jobs) {
    let v = s.v;
    let n = men.len();
    let side = left(axis);
    if n >= 4 {
        // Avoid changing a crew mid-climb. The route belongs to the
        // emplacement, not to the unit which happens to be closest.
        for (index, emp) in v
            .emplacements
            .0
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                // A crew still seated one fort back can cover the road.
                let range = e.pos.distance(p);
                e.alive && (range < 38.0 || (e.occupant.is_some() && range < 131.0))
            })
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
    // Keep a few replacements close. In the replay a single runner
    // took the flag while nearly the whole defence was still alive.
    men.sort_by(|a, b| a.pos.distance_squared(p).total_cmp(&b.pos.distance_squared(p)));
    let urgent = s.foes.iter().any(|e| flat(e.pos - p).length() + 6. * e.age < 14.);
    let runners = (men.len().div_ceil(14) + usize::from(urgent)).min(men.len());
    for (i, u) in men.drain(..runners).enumerate() {
        let shift = if i == 0 {
            0.0
        } else if i % 2 == 1 {
            0.8
        } else {
            -0.8
        };
        next.insert(u.e, Job::Take(p + side * shift));
    }
    let reserves = [(0., 9.), (8., 3.), (-8., 4.)];
    for (u, (across, back)) in men.drain(..reserves.len().min(men.len())).zip(reserves) {
        next.insert(u.e, Job::Guard(p + side * across + axis * back));
    }
    men.sort_by(|a, b| a.pos.dot(side).total_cmp(&b.pos.dot(side)));
    for (i, u) in men.iter().enumerate() {
        let lane = (i as f32 + 0.5) / men.len() as f32 - 0.5;
        let depth = -(17.0 + 15.0 * (i % 3) as f32);
        next.insert(u.e, Job::Guard(p + side * (82.0 * lane) + axis * depth));
    }
}

/// The same point can need a runner, a pair of guards, or nobody.
/// Look a short distance down the attackers' paths. An old sighting
/// near a flag should lose its pull once we stop seeing movement there.
struct Point {
    pos: Vec3,
    ours: bool,
    neutral: bool,
    nearest: f32,
    pressure: f32,
    approach: Vec3,
    assigned: usize,
}

impl Point {
    fn assess(flag: &CapPoint, team: u8, foes: &[Seen]) -> Self {
        let mut nearest = f32::INFINITY;
        let mut pressure = 0.0;
        let mut approach = Vec3::ZERO;
        for e in foes {
            let offset = flat(e.pos - flag.pos);
            let soon = offset + flat(e.vel).clamp_length_max(RUN) * (1.45 + e.age.min(0.7));
            let distance = offset.length().min(soon.length()) + 7.0 * e.age;
            nearest = nearest.min(distance);
            let weight = (1.25 - distance / 52.0).clamp(0.0, 1.0);
            pressure += weight;
            approach += offset.normalize_or_zero() * weight;
        }
        Self {
            pos: flag.pos,
            ours: flag.owner == Some(team),
            neutral: flag.owner.is_none(),
            nearest,
            pressure,
            approach: approach.normalize_or_zero(),
            assigned: 0,
        }
    }

    /// Express the priority of the next assignment in metres of travel.
    /// In particular, a group revived on a safe point can afford a whole
    /// street crossing to help elsewhere.
    fn price(&self) -> f32 {
        let n = self.assigned as f32;
        if self.ours {
            let base = if self.pressure < 0.3 {
                120.0
            } else {
                15.0 * (self.nearest / 24.0).min(2.0)
            };
            base + (n - self.pressure).max(-0.8) * 28.0
        } else if self.assigned == 0 {
            let priority = if self.neutral { 106.0 } else { 77.0 };
            6.0 * self.pressure.min(3.0) - priority
        } else {
            n * 28.0 - 17.0 - 14.0 * self.pressure.min(n + 1.0)
        }
    }

    fn receive(&mut self, from: Vec3) -> Job {
        let n = self.assigned;
        self.assigned += 1;
        let touch = if self.ours {
            n == 0 && self.nearest < 13.0
        } else {
            n == 0 || (n == 1 && self.pressure > 0.15)
        };
        if touch {
            return Job::Take(self.pos);
        }
        // Spread the rest around the likely approach. A second wave
        // should be able to reach the point even if the first falls.
        let front = self
            .approach
            .try_normalize()
            .unwrap_or_else(|| flat(self.pos - from).normalize_or(Vec3::Z));
        let offset = match n % 5 {
            0 => front,
            1 => left(front),
            2 => -left(front),
            3 => -front,
            _ => Vec3::ZERO,
        };
        Job::Guard(self.pos + offset * 19.0)
    }
}

fn conquest(s: &Scene, c: &ConquestState, men: &[&Unit], old: &Jobs, next: &mut Jobs) {
    let mut points: Vec<_> = c
        .points
        .iter()
        .map(|p| Point::assess(p, s.v.team, &s.foes))
        .collect();
    // A fighter's walk and previous assignment don't change while
    // allocating this wave. Only the price and the first touch change.
    let mut free: Vec<_> = (0..men.len()).collect();
    let offers: Vec<_> = points
        .iter()
        .map(|p| {
            men.iter()
                .map(|u| {
                    let keep = match old.get(&u.e) {
                        Some(Job::Take(q)) if q.distance(p.pos) < 3.0 => [22.0, 0.0],
                        Some(Job::Guard(q)) if q.distance(p.pos) < 33.0 => [9.0; 2],
                        _ => [0.0; 2],
                    };
                    (flat(p.pos - u.pos).length(), keep)
                })
                .collect::<Vec<_>>()
        })
        .collect();
    while !free.is_empty() {
        let mut best = None;
        let mut low = f32::INFINITY;
        for (j, p) in points.iter().enumerate() {
            let price = p.price();
            let follow = usize::from(p.assigned > 0);
            let bids = &offers[j];
            for (k, &i) in free.iter().enumerate() {
                let (distance, keep) = bids[i];
                let score = distance + price - keep[follow];
                if score < low {
                    low = score;
                    best = Some((j, k));
                }
            }
        }
        let Some((j, k)) = best else { break };
        // Keep the original order as the tie breaker on equal bids.
        let u = men[free.remove(k)];
        next.insert(u.e, points[j].receive(u.pos));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::entities::Fighter;

    #[test]
    fn attackers_open_both_flanks_before_sending_the_closest_runners() {
        let mut squad: Vec<_> = (1..=12)
            .map(|i| Unit {
                e: Entity::from_raw(i),
                pos: Vec3::new(-88., 0., i as f32 - 6.5),
                body: Fighter::new("runner", 0),
                zombie: false,
            })
            .collect();
        let assign = |units: &[Unit]| {
            let mut jobs = Jobs::new();
            let mut men: Vec<_> = units.iter().collect();
            advance(&mut men, Vec3::ZERO, Vec3::X, &mut jobs);
            jobs
        };
        let jobs = assign(&squad);
        assert_eq!(jobs.len(), squad.len());
        assert!(jobs
            .values()
            .all(|j| matches!(j,Job::Guard(p) if p.x > -88. && p.x < 0.)));
        assert!(matches!(jobs[&squad[0].e],Job::Guard(p) if p.z < -45.));
        assert!(matches!(jobs[&squad[11].e],Job::Guard(p) if p.z > 45.));
        squad[3].pos = Vec3::X * -15.;
        squad[4].pos = Vec3::X * -5.;
        squad[5].pos = Vec3::X * -25.;
        let jobs = assign(&squad);
        assert!(matches!(jobs[&squad[3].e], Job::Take(_)));
        assert!(matches!(jobs[&squad[4].e], Job::Take(_)));
        assert!(matches!(jobs[&squad[5].e], Job::Guard(_)));
    }

    fn sighting(x: f32, vx: f32, age: f32) -> Seen {
        Seen {
            e: Entity::from_raw(10),
            team: 1,
            alive: true,
            pos: Vec3::X * x,
            vel: Vec3::X * vx,
            age,
        }
    }

    #[test]
    fn defenders_close_on_an_approaching_runner_then_release_the_post() {
        let ours = CapPoint {
            pos: Vec3::ZERO,
            owner: Some(0),
            revive_timer: 2.0,
        };
        let approach = sighting(20., -7., 0.);
        let mut live = Point::assess(&ours, 0, &[approach]);
        let mut past = Point::assess(&ours, 0, &[sighting(20., -7., 3.)]);
        assert!(live.price() < past.price());
        assert!(matches!(live.receive(Vec3::Z), Job::Take(p) if p==ours.pos));
        assert!(matches!(live.receive(Vec3::Z), Job::Guard(_)));
        assert!(matches!(past.receive(Vec3::Z), Job::Guard(_)));
        assert!(matches!(
            Point::assess(&ours, 0, &[sighting(20., 7., 0.)]).receive(Vec3::Z),
            Job::Guard(_)
        ));
    }

    #[test]
    fn one_runner_takes_an_open_point_and_two_challenge_a_guard() {
        let theirs = CapPoint {
            pos: Vec3::ZERO,
            owner: Some(1),
            revive_timer: 2.,
        };
        let mut empty = Point::assess(&theirs, 0, &[]);
        let mut defended = Point::assess(&theirs, 0, &[sighting(-5., 0., 0.)]);
        for p in [&mut empty, &mut defended] {
            assert!(matches!(p.receive(Vec3::Z), Job::Take(_)));
        }
        assert!(matches!(empty.receive(Vec3::Z), Job::Guard(_)));
        assert!(matches!(defended.receive(Vec3::Z), Job::Take(_)));
        assert!(matches!(defended.receive(Vec3::Z),Job::Guard(p) if p.distance(theirs.pos)>15.));
    }
}
