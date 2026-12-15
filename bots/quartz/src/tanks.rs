//! Keep a moving front. In the first replay a whole end of the line
//! spent much of the critical minute with nobody in view. Bring the
//! line towards a common intercept, then let each driver react locally.

use std::collections::BTreeMap;

use bevy::prelude::*;

use super::{bearing, flat, left};
use crate::core::armor::Spot;
use crate::core::brain::{Aim, HullCmd, OwnHull, TanksView};
use crate::core::config::{armor, tank};
use crate::core::rng::Rng;
use crate::core::vehicles::wrap_angle;

const MAX_AGE: f32 = 6.0;

#[derive(Default)]
pub struct Company {
    contacts: BTreeMap<Entity, Contact>,
    drivers: BTreeMap<Entity, Driver>,
    last: Option<Vec3>,
    wing: f32,
    in_flight: Vec<Commitment>,
}

struct Commitment {
    target: Entity,
    until: f32,
    credit: f32,
}

#[derive(Default)]
struct Driver {
    plan_at: f32,
    change: f32,
    course: f32,
    cmd: HullCmd,
    cooldown: f32,
    patrol: Option<Patrol>,
}

/// A driver out in front took several times as much damage as the
/// second rank. Measure both local support and how many others are
/// already facing this contact at a similar range.
fn formation(h: &OwnHull, company: &[OwnHull], enemy: Vec3, range: f32, advance: f32) -> (Vec3, f32) {
    let mut nearby = 0.0_f32;
    let mut abreast = 0.0_f32;
    let mut center = Vec3::ZERO;
    let mut weight = 0.0;
    for mate in company {
        if mate.e == h.e {
            continue;
        }
        let offset = flat(mate.pos - h.pos);
        let d = offset.length();
        if d < 80.0 {
            nearby += 1.0;
        }
        if flat(mate.pos - enemy).length() < range + 12.0 {
            abreast += 1.0;
        }
        let w = 1.0 / (1.0 + (d / 95.0).powi(2)).powi(2);
        center += offset * w;
        weight += w;
    }
    let alone = 1.0 - (nearby / 3.0).min(1.0);
    let first = 1.0 - (abreast / 4.0).min(1.0);
    let pull = (center / weight.max(0.1) / 62.0).clamp_length_max(1.0);
    (pull * (alone + 0.13) * 0.76, advance - 1.7 * first - 0.58 * alone)
}

struct Patrol {
    goal: Vec3,
    corner: Vec3,
    diagonal: bool,
    until: f32,
}

impl Patrol {
    fn start(last: Vec3, rank: usize, count: usize) -> Self {
        let mut corner = Vec3::new(last.x.signum(), 0.0, last.z.signum());
        for _ in 0..(rank * 4 / count) {
            corner = left(corner);
        }
        Self {
            goal: flat(last),
            corner,
            diagonal: false,
            until: 0.0,
        }
    }

    /// First check the last known position. If the contact has gone,
    /// fan out to the perimeter and finish each leg before turning.
    /// A fixed interval used to send the last driver back across the
    /// middle before he had covered the distance to a corner.
    fn direction(&mut self, pos: Vec3, half: f32, now: f32) -> Vec3 {
        let edge = (half - 25.0).max(1.0);
        self.goal = self.goal.clamp(Vec3::splat(-edge), Vec3::splat(edge));
        if flat(self.goal - pos).length() < 15.0 || (self.until > 0.0 && now >= self.until) {
            // Alternate edge runs and diagonals to revisit the interior.
            if self.diagonal {
                self.goal = -self.corner * edge;
                self.corner = left(self.corner);
            } else {
                self.goal = self.corner * edge;
            }
            self.diagonal = !self.diagonal;
            self.until = 0.0;
        }
        let to = flat(self.goal - pos);
        if self.until == 0.0 {
            self.until = now + to.length() / tank::SPEED + 8.0;
        }
        to.normalize_or_zero()
    }
}

struct Contact {
    stamp: f32,
    pos: Vec3,
    motion: Vec3,
    hp: f32,
    yaw: f32,
    recent: f32,
    history: f32,
}

impl Contact {
    fn new(stamp: f32, pos: Vec3, yaw: f32) -> Self {
        Self {
            stamp,
            pos,
            yaw,
            motion: -Vec3::new(yaw.sin(), 0.0, yaw.cos()) * tank::SPEED * 1.25,
            hp: tank::HP,
            recent: 0.0,
            history: 0.0,
        }
    }

    /// Read motion across successive observations. Don't extrapolate
    /// indefinitely after a glimpse or try to recover hidden state.
    fn update(&mut self, stamp: f32, pos: Vec3, yaw: f32) {
        let dt = stamp - self.stamp;
        if dt < 0.08 {
            return;
        }
        if dt > 2.8 {
            self.motion = -Vec3::new(yaw.sin(), 0.0, yaw.cos()) * tank::SPEED;
            self.recent = 0.0;
            self.history = 0.0;
        } else {
            self.motion = (flat(pos - self.pos) / dt).clamp_length_max(tank::SPEED * 1.6);
            let rate = wrap_angle(yaw - self.yaw) / dt;
            self.recent += (rate - self.recent) * (dt / 0.23).min(1.0);
            self.history += (rate - self.history) * (dt / 1.35).min(1.0);
        }
        self.pos = pos;
        self.yaw = yaw;
        self.stamp = stamp;
    }

    fn predict(&self, t: f32) -> Vec3 {
        // In the replays a driver just entering a bend usually kept
        // turning. One already several seconds in was likely to level
        // out. Compare two averages over the actual sighting intervals.
        let response = 0.8 * (0.55 + t * 0.23).min(1.0);
        let relax = 0.57 * (t / 3.4).min(1.0);
        let turn = (response * self.recent - relax * self.history).clamp(-0.85, 0.85);
        let angle = self.yaw + turn;
        self.pos - Vec3::new(angle.sin(), 0.0, angle.cos()) * (self.motion.length() * t).min(48.0)
    }

    fn intercept(&self, from: Vec3, age: f32, distance: f32) -> Vec3 {
        let slow = ((tank::SPEED * 1.6 - self.motion.length()) / 2.25).clamp(0.0, 1.0);
        let project = |range: f32| {
            let t = age + range / tank::SHOT_SPEED;
            // At long range a fast driver can double back. Shorten the
            // prediction as the uncertainty grows, then refine the time
            // once for a contact coming towards us or moving away.
            let fade = 0.067 * (t - 2.0).max(0.0) * (1.0 - 0.35 * slow);
            self.predict(t * (0.85 + 0.14 * slow - fade).clamp(0.35, 1.0))
        };
        project(from.distance(project(distance)))
    }
}

impl Company {
    pub fn orders(&mut self, v: &TanksView, rng: &mut Rng) -> Vec<(Entity, HullCmd)> {
        let us = v.team as usize;
        let forward = flat(v.homes[1 - us] - v.homes[us]).normalize_or(Vec3::Z);
        let mut mass = 0.0;
        let mut sum = Vec3::ZERO;
        let mut moving = Vec3::ZERO;
        let mut home = Vec3::ZERO;
        for h in &v.hulls {
            home += h.pos;
        }
        home /= v.hulls.len().max(1) as f32;
        for s in v.contacts {
            let stamp = v.time - s.age;
            let c = self
                .contacts
                .entry(s.entity)
                .or_insert_with(|| Contact::new(stamp, s.pos, s.yaw));
            c.update(stamp, s.pos, s.yaw);
            let w = 1.0 / (1.0 + s.age);
            sum += c.predict(s.age + 3.0) * w;
            moving += c.motion * w;
            mass += w;
        }
        if mass > 0.0 {
            let point = sum / mass;
            self.last = Some(point);
            // Measure the drift across our front. Match a moving column
            // so both ends stay involved and we don't chase its tail.
            let side = left(flat(point - home).normalize_or(forward));
            let along = side.dot(moving / mass);
            if self.wing == 0.0 || along.abs() > 1.35 {
                self.wing = if along >= 0.0 { 1.0 } else { -1.0 };
            }
        }
        for h in v.hulls.iter().filter(|h| h.looked) {
            for en in &h.in_view {
                if let Some(c) = self.contacts.get_mut(&en.e) {
                    c.hp = en.hp;
                }
            }
        }
        // Count rounds on the way, not drivers merely looking at a
        // contact. Reallocate the next driver when enough are pending.
        self.in_flight.retain(|c| c.until > v.time);
        for h in &v.hulls {
            let driver = self.drivers.entry(h.e).or_default();
            if h.cooldown > driver.cooldown + 0.5 && driver.cmd.fire {
                if let Some(target) = driver.cmd.track {
                    let d = h.pos.distance(self.contacts[&target].pos);
                    self.in_flight.push(Commitment {
                        target,
                        until: v.time + d / tank::SHOT_SPEED + 0.18,
                        credit: 200.0 / (0.75 + (d / 100.0).powi(2)),
                    });
                }
            }
            driver.cooldown = h.cooldown;
        }
        let mut result = Vec::with_capacity(v.hulls.len());
        for (i, h) in v.hulls.iter().enumerate() {
            let driver = self.drivers.entry(h.e).or_default();
            // Drop an order as soon as the contact leaves our picture,
            // even between two movement decisions.
            let lost = driver
                .cmd
                .track
                .is_some_and(|e| !v.contacts.iter().any(|s| s.entity == e));
            if driver.plan_at <= v.time || lost {
                driver.plan_at = v.time + rng.range(0.08, 0.14);
                if driver.change <= v.time {
                    driver.change = v.time + rng.range(1.1, 2.1) * 1.1;
                    driver.course = rng.range(-1.0, 1.0);
                }
                let center = self.last.unwrap_or(Vec3::ZERO);
                let mut cmd = select(v, h, &self.contacts, center, &self.in_flight);
                let nearest = v.contacts.iter().min_by(|a, b| {
                    let key = |s: &Spot| h.pos.distance_squared(s.pos) + 260.0 * s.age;
                    key(a).total_cmp(&key(b))
                });
                let mut dir;
                if let Some(close) = nearest {
                    driver.patrol = None;
                    let relative = flat(close.pos - h.pos);
                    let range = relative.length();
                    let line = relative.normalize_or(forward);
                    let toward = flat(center - h.pos).normalize_or(line);
                    let pressure = (v.quiet / 50.0).min(1.0);
                    let side = left(flat(center - home).normalize_or(forward)) * self.wing;
                    // A damaged driver has more to lose by leading the
                    // advance. Let fresher teammates close the gap first.
                    let damage = 1.0 - h.hp / tank::HP;
                    let advance =
                        ((range - 214.0 - 75.0 * damage + pressure * 70.0) / 65.0).clamp(-1.9, 1.5) * 2.2;
                    let (pull, close) = formation(h, &v.hulls, close.pos, range, advance);
                    // Don't spend multiple reloads following a straight
                    // line. Keep the common drift, with room for each
                    // driver to cut in or drop back independently.
                    let across = side * (1.0 + 0.25 * driver.course);
                    dir = (across + (line * 0.6 + toward * 0.4) * (close + 4.8 * driver.course))
                        .normalize_or(line);
                    dir += pull + left(toward) * driver.course * 0.22;
                } else if self.last.is_none() && v.quiet < armor::STALEMATE {
                    // Keep the two ranks separated on the initial crossing.
                    dir = forward;
                } else {
                    let patrol = driver.patrol.get_or_insert_with(|| {
                        Patrol::start(self.last.unwrap_or(v.homes[1 - us]), i, v.hulls.len())
                    });
                    dir = patrol.direction(h.pos, v.half, v.time);
                }
                // A pair running side by side made an easy target even
                // at long range. Open space early, including between
                // the front and rear ranks on the initial crossing.
                let spacing = if v.contacts.is_empty() { 45.0 } else { 39.0 };
                for other in &v.hulls {
                    if other.e == h.e {
                        continue;
                    }
                    let off = flat(h.pos - other.pos);
                    let d = off.length();
                    if d < spacing {
                        dir += off.normalize_or_zero() * ((1.0 - d / spacing) * 3.0);
                    }
                }
                let edge = v.half - 19.0;
                if h.pos.x.abs() > edge {
                    dir.x -= h.pos.x.signum() * 1.7;
                }
                if h.pos.z.abs() > edge {
                    dir.z -= h.pos.z.signum() * 1.7;
                }
                let limit = v.half - 6.0;
                cmd.goal = (flat(h.pos) + dir.normalize_or(forward) * 48.0)
                    .clamp(Vec3::splat(-limit), Vec3::splat(limit));
                driver.cmd = cmd;
            } else if h.cooldown <= v.dt {
                // The contact can move between steering decisions.
                // Reconsider the shot without changing course.
                let center = self.last.unwrap_or(Vec3::ZERO);
                let shot = select(v, h, &self.contacts, center, &self.in_flight);
                driver.cmd.track = shot.track;
                driver.cmd.aim = shot.aim;
                driver.cmd.fire = shot.fire;
            }
            // A crew can lose its view or the company can revise the
            // sighting before the next movement decision.
            let mut order = driver.cmd;
            // Keep moving at speed during long crossings between turns.
            order.cruise = true;
            order.fire = order.fire && h.cooldown <= v.dt && current_aim(h, order, v.contacts);
            result.push((h.e, order));
        }
        result
    }
}

/// Check the intended contact itself, even if another sighting is close by.
fn current_aim(h: &OwnHull, order: HullCmd, contacts: &[Spot]) -> bool {
    let Some(s) = contacts.iter().find(|s| Some(s.entity) == order.track) else {
        return false;
    };
    if s.age >= MAX_AGE {
        return false;
    }
    match order.aim {
        Aim::Point(p) => {
            let d = (h.pos + Vec3::Y * tank::TURRET).distance(p);
            let elapsed = s.age + d / tank::SHOT_SPEED;
            d >= tank::RANGE_MIN && s.pos.distance(p) < 15.0 + tank::SPEED * 1.6 * elapsed
        }
        Aim::Tracked | Aim::Hold => false,
    }
}

fn select(
    v: &TanksView,
    h: &OwnHull,
    contacts: &BTreeMap<Entity, Contact>,
    center: Vec3,
    in_flight: &[Commitment],
) -> HullCmd {
    let mut cmd = HullCmd {
        aim: Aim::Point(center),
        ..Default::default()
    };
    let mut high = 0.0;
    for s in v.contacts {
        let c = &contacts[&s.entity];
        let d = h.pos.distance(s.pos);
        let t = d / tank::SHOT_SPEED;
        // A sighting now serves the entire company. At long range a
        // moving contact can cross several vehicle lengths in flight.
        // Discount the last velocity slightly as the driver can turn.
        let dest = c.intercept(h.pos, s.age, d);
        let axis = flat(dest - h.pos).normalize_or_zero();
        let reach = (13.0 + tank::SPEED * 1.6 * (s.age + t)).min(48.6);
        let point = s.pos + (dest - s.pos - axis * 1.85).clamp_length_max(reach);
        let slew = wrap_angle(bearing(point - h.pos) - h.turret).abs() / tank::TRAVERSE;
        let clear = s.age < MAX_AGE && d > tank::RANGE_MIN && h.pos.distance(point) > tank::RANGE_MIN;
        let delay = (slew - h.cooldown.max(0.0)).max(0.0);
        let mut score = (if clear { 1.0 } else { 0.27 }) / (0.6 + (d / 80.0).powi(2) + s.age * 0.45);
        score /= 1.0 + 0.5 * s.age * (1.0 + s.age * 0.35);
        score *= (1.0 + (tank::HP - c.hp) / tank::HP) / (1.0 + 0.80 * delay);
        let reserved: f32 = in_flight
            .iter()
            .filter(|c| c.target == s.entity)
            .map(|c| c.credit)
            .sum();
        let excess = (reserved - c.hp * 0.7).max(0.0);
        score /= 1.0 + excess * 0.018;
        if h.track == Some(s.entity) {
            score *= 1.18;
        }
        if score <= high {
            continue;
        }
        if clear
            && v.hulls
                .iter()
                .any(|m| m.e != h.e && m.pos.distance_squared(point) < 100.0)
        {
            continue;
        }
        cmd.aim = Aim::Point(point);
        cmd.track = Some(s.entity);
        cmd.fire = clear;
        high = score;
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_turn_across_the_yaw_seam_is_still_a_small_turn() {
        use std::f32::consts::PI;
        let mut contact = Contact::new(1.0, Vec3::ZERO, PI - 0.05);
        contact.update(1.5, Vec3::Z * 3.0, -PI + 0.05);
        assert!((contact.recent - 0.2).abs() < 0.001);
        assert!(contact.history > 0.0 && contact.history < contact.recent);
        let prediction = contact.predict(2.0);
        assert!(prediction.x > 0.0 && prediction.z > 14.0);
        // Seeing the same observation again does not count as a stop.
        contact.update(1.5, contact.pos, contact.yaw);
        assert_eq!(contact.predict(2.0), prediction);
    }

    #[test]
    fn reacquiring_a_contact_drops_the_old_turn() {
        let mut contact = Contact::new(1.0, Vec3::ZERO, 0.5);
        contact.update(1.25, Vec3::NEG_Z, 0.75);
        assert!(contact.recent > 0.9);
        let pos = Vec3::X * 24.0;
        contact.update(6.0, pos, 0.0);
        assert_eq!((contact.recent, contact.history), (0.0, 0.0));
        assert_eq!(contact.predict(1.0), pos - tank::SPEED * Vec3::Z);
        assert!(contact.predict(20.0).distance(pos) <= 48.0);
    }

    #[test]
    fn a_lone_driver_checks_each_corner_after_losing_contact() {
        let mut pos = Vec3::new(-130., 0., -65.);
        let mut patrol = Patrol::start(pos, 0, 1);
        let mut seen = Vec::new();
        for i in 0..4 {
            let now = i as f32 * 80.;
            let heading = patrol.direction(pos, 256., now);
            assert!(heading.is_normalized());
            let goal = patrol.goal;
            assert!(goal.x.abs() > 225. && goal.z.abs() > 225.);
            assert!(!seen.contains(&goal));
            seen.push(goal);
            patrol.direction(pos.lerp(goal, 0.5), 256., now + 30.);
            assert_eq!(patrol.goal, goal);
            pos = goal;
        }
    }
}
