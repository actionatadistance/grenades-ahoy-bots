//! Route following and short horizon avoidance. The view gives live ball
//! positions and time remaining, not their speed, kind or owner. Associate
//! consecutive observations by the countdown and position, then estimate
//! which areas to avoid when the countdown reaches zero.

use bevy::prelude::*;

use super::{flat, left};
use crate::core::blocks::BlockStore;
use crate::core::brain::{InfantryView, Unit};
use crate::core::config::{fighter, throw_cfg, GRAVITY};
use crate::core::terrain::Terrain;

#[derive(Default)]
pub struct Route {
    corners: Vec<Vec3>,
    destination: Vec3,
    retry: f32,
    anchor: Vec3,
    moved: f32,
}

fn wall(v: &InfantryView, p: Vec3) -> bool {
    let floor = v.terrain.height_at(p.x, p.z);
    let (x, z) = (p.x.floor() as i32, p.z.floor() as i32);
    let y = (floor + 0.35).floor() as i32;
    v.blocks.has(x, y + 1, z) || (v.blocks.has(x, y, z) && v.blocks.has(x, y + 2, z))
}

fn blocked(v: &InfantryView, p: Vec3, delta: Vec3) -> bool {
    let n = delta.length().min(13.0);
    if n < 0.25 {
        return false;
    }
    let step = delta.normalize_or_zero();
    let side = left(step) * 0.36;
    let mut t = 0.6;
    while t < n {
        let q = p + step * t;
        if wall(v, q + side) || wall(v, q - side) {
            return true;
        }
        t += 0.65;
    }
    false
}

impl Route {
    /// Track progress even when a fighter veers off the route to guard a
    /// post. Otherwise returning from a skirmish can look like a long stall.
    pub fn observe(&mut self, pos: Vec3, now: f32) {
        if flat(pos - self.anchor).length_squared() > 1.0 {
            self.anchor = pos;
            self.moved = now;
        }
    }

    /// A short direct check handles most open runs. Only request a grid
    /// path at a real obstruction and keep it across course corrections.
    pub fn steer(&mut self, v: &InfantryView, u: &Unit, now: f32, goal: Vec3) -> Vec3 {
        let pos = u.pos;
        let delta = flat(goal - pos);
        self.observe(pos, now);
        if delta.length_squared() < 0.5 {
            self.moved = now;
            self.corners.clear();
            return Vec3::ZERO;
        }
        while self
            .corners
            .last()
            .is_some_and(|p| flat(*p - pos).length_squared() < 0.85)
        {
            self.corners.pop();
        }
        if flat(goal - self.destination).length_squared() > 10.0 * 10.0 {
            self.corners.clear();
        }
        if self.retry <= now && (self.corners.is_empty() || self.stalled(now)) {
            self.retry = now + 0.22;
            if delta.length_squared() > 4.0 && (self.stalled(now) || blocked(v, pos, delta)) {
                self.destination = goal;
                self.corners = super::path::detour(v.terrain, v.blocks, pos, goal);
                self.retry = now + 0.95;
            }
        }
        let target = self.corners.last().copied().unwrap_or(goal);
        flat(target - pos).normalize_or_zero()
    }

    pub fn stalled(&self, now: f32) -> bool {
        now - self.moved > 0.55
    }
}

/// The grid describes the street. The fort's straight stairs are a
/// continuous climb outside that grid. Once lined up, walk all the way
/// through the roof opening before turning toward the assigned post.
/// If the steps give way, the height check sends us back to the foot.
pub fn on_stairs(blocks: &BlockStore, pos: Vec3, route: &[Vec3]) -> Option<Vec3> {
    let &[foot, _, landing, post] = route else {
        return None;
    };
    let axis = flat(landing - foot).normalize_or_zero();
    let run = (pos - foot).dot(axis);
    let side = (pos - foot).dot(left(axis)).abs();
    if pos.y >= landing.y + 0.45 && (pos - landing).dot(axis) >= 0.0 {
        return Some(post);
    }
    if side > 0.9 || run < -0.85 || pos.y - foot.y < run - 3.5 {
        return None;
    }

    // The middle of a two-cell staircase straddles a crenellation at
    // head height. Line up early with the clear half of the opening.
    let edge = left(axis) * 0.5;
    let blocked = |p: Vec3| {
        [-1.15, -0.4, 0.35]
            .into_iter()
            .any(|t| blocks.solid_at(p + axis * t + Vec3::Y * 1.45))
    };
    let lane = if blocked(landing + edge) { -edge } else { edge };
    let target = landing + lane + axis * 0.9;
    let remaining = (target - pos).dot(axis);
    Some(target - axis * (remaining - 1.5).max(0.0))
}

pub struct Danger {
    bounds: Vec4,
    at: Vec3,
    time: f32,
    scale: f32,
    path: Option<Flight>,
}

#[derive(Clone, Copy)]
struct Flight {
    origin: Vec3,
    velocity: Vec3,
}

impl Flight {
    /// A ball often crosses the road well before its fuse runs out.
    /// Project the closest pass on the ground plane. Score its height
    /// against the runner separately.
    fn closest(&self, chest: Vec3, speed: Vec3, time: f32) -> f32 {
        let relative = flat(self.velocity) - speed;
        let offset = flat(self.origin - chest);
        (-offset.dot(relative) / relative.length_squared().max(0.01)).clamp(0., time)
    }

    fn at(&self, time: f32, dt: f32) -> Vec3 {
        self.origin + self.velocity * time - Vec3::Y * (GRAVITY * 0.5 * time * (time + dt))
    }

    /// Only spend a tick-by-tick rollout on arcs that appear to end
    /// below ground or inside a wall.
    fn rebound(&self, terrain: &Terrain, blocks: &BlockStore, dt: f32, time: f32) -> Vec3 {
        let mut pos = self.origin;
        let mut vel = self.velocity;
        let mut elapsed = dt;
        while elapsed <= time + 0.001 {
            vel.y -= GRAVITY * dt;
            let next = pos + vel * dt;
            if blocks.solid_at(next) {
                let face = next.floor() - pos.floor();
                let r = -throw_cfg::RESTITUTION;
                vel *= if face.x != 0.0 {
                    Vec3::new(r, 0.85, 0.85)
                } else if face.z != 0.0 {
                    Vec3::new(0.85, 0.85, r)
                } else {
                    Vec3::new(0.75, r, 0.75)
                };
            } else {
                pos = next;
            }
            let ground = terrain.height_at(pos.x, pos.z) + throw_cfg::PROJ_RADIUS;
            if pos.y < ground {
                let normal = terrain.normal_at(pos.x, pos.z);
                let inward = vel.dot(normal);
                if inward < 0.0 {
                    vel -= normal * ((1.0 + throw_cfg::RESTITUTION) * inward);
                    vel.x *= throw_cfg::FRICTION;
                    vel.z *= throw_cfg::FRICTION;
                }
                pos.y = ground;
                if vel.length_squared() < 1.7 {
                    break;
                }
            }
            elapsed += dt;
        }
        pos
    }
}

#[derive(Clone, Copy)]
struct Landing {
    at: Vec3,
    expected: Vec3,
    reuse: u8,
}

impl Landing {
    /// A costly bounce prediction is still useful on the next tick if
    /// the ball went where we expected. Refresh on any change in course
    /// and periodically in case a wall or crater changed ahead of it.
    fn follow(self, p: Vec3) -> Option<(Vec3, u8)> {
        (self.reuse > 0 && self.expected.distance_squared(p) < 0.002_f32.powi(2))
            .then(|| (self.at, self.reuse - 1))
    }
}

struct Sample {
    pos: Vec3,
    fuse: f32,
    landing: Option<Landing>,
}

#[derive(Default)]
pub struct Watch {
    previous: Vec<Sample>,
    next: Vec<Sample>,
    pub danger: Vec<Danger>,
}

impl Watch {
    pub fn update(&mut self, v: &InfantryView) {
        self.danger.clear();
        self.next.clear();
        let mut start = 0;
        // The engine keeps survivors of the previous tick in the same
        // order, appending new balls. New observations need a second look.
        for &(p, fuse) in &v.grenades {
            self.next.push(Sample {
                pos: p,
                fuse,
                landing: None,
            });
            let Some(next) = self.previous[start..]
                .iter()
                .position(|q| (q.fuse - v.dt - fuse).abs() < 0.001 && p.distance_squared(q.pos) < 1.6)
            else {
                // A new or deflected ball may be unmatched. The next
                // observation can still belong to an older one.
                continue;
            };
            start += next;
            let prior = &self.previous[start];
            let vel = (p - prior.pos) / v.dt;
            start += 1;
            let fast = fuse > 2.3 || vel.length_squared() > 38.0 * 38.0;
            if !fast && fuse > 1.35 {
                continue;
            }
            // Movement happens before the burst on the final tick.
            let t = (fuse.min(1.35) / v.dt).ceil() * v.dt;
            let gravity = if fast { GRAVITY * 0.25 } else { GRAVITY };
            let mut end = p + vel * t - Vec3::Y * (gravity * 0.5 * t * (t + v.dt));
            if fast {
                // The long countdown doesn't tell us the contact point.
                // Look for where the trajectory first meets the terrain.
                let mut s = 0.05;
                while s < t {
                    let q = p + vel * s - Vec3::Y * (gravity * 0.5 * s * s);
                    if q.y < v.terrain.height_at(q.x, q.z) + 1.1 || v.blocks.solid_at(q) {
                        self.danger.push(Danger::new(q, s, 2.6, None));
                        break;
                    }
                    s += 0.08;
                }
            } else {
                let flight = Flight {
                    origin: p,
                    velocity: vel,
                };
                let cache = prior.landing.and_then(|l| l.follow(p));
                let ground = v.terrain.height_at(end.x, end.z);
                if cache.is_some() || end.y < ground + 0.15 || v.blocks.solid_at(end) {
                    let (at, reuse) =
                        cache.unwrap_or_else(|| (flight.rebound(v.terrain, v.blocks, v.dt, t), 7));
                    self.next.last_mut().unwrap().landing = Some(Landing {
                        at,
                        reuse,
                        expected: flight.at(v.dt, v.dt),
                    });
                    end = at;
                } else {
                    end.y = end.y.max(ground + 0.2);
                }
                self.danger.push(Danger::new(end, t, 1.0, Some(flight)));
            }
        }
        std::mem::swap(&mut self.previous, &mut self.next);
    }
}

// Allow for half a step of error in a turn or on uneven ground.
const CLEARANCE: f32 = 0.42;

impl Danger {
    /// Share one conservative bound across the squad. Include the entire
    /// horizontal crossing as well as the landing after a possible bounce.
    fn new(at: Vec3, time: f32, scale: f32, path: Option<Flight>) -> Self {
        let run = fighter::BOT_SPEED * crate::core::config::zombie::SPEED_MUL * time;
        let extent = |p: Vec3| Vec4::new(p.x, p.z, -p.x, -p.z);
        let mut bounds = extent(at) + Vec4::splat((7.0 + CLEARANCE) * scale.sqrt());
        if let Some(f) = path {
            let pass = extent(f.origin).max(extent(f.origin + f.velocity * time));
            bounds = bounds.max(pass + Vec4::splat(3.0));
        }
        Self {
            at,
            time,
            scale,
            path,
            bounds: bounds + Vec4::splat(run + 0.01),
        }
    }

    fn nearby(&self, chest: Vec3, speed: f32) -> bool {
        if Vec4::new(chest.x, chest.z, -chest.x, -chest.z)
            .cmpgt(self.bounds)
            .any()
        {
            return false;
        }
        if self.at.distance_squared(chest) < ((7.0 + CLEARANCE) * self.scale.sqrt() + speed * self.time).powi(2)
        {
            return true;
        }
        self.path.is_some_and(|path| {
            let t = path.closest(chest, Vec3::ZERO, self.time);
            flat(path.origin - chest + path.velocity * t).length_squared() < (3.0 + speed * t).powi(2)
        })
    }

    fn risk(&self, chest: Vec3, drift: Vec3, want: Vec3, accel: f32, dt: f32) -> f32 {
        let t = self.time;
        let offset = displacement(drift, want, accel, dt, t);
        let d = (chest + offset).distance(self.at);
        let radius = (6.8 + CLEARANCE) * self.scale.sqrt();
        let terminal = (1.0 - d / radius).max(0.0) * self.scale / (0.45 + t);
        let Some(path) = self.path else { return terminal };
        // A proximity burst and an end-of-fuse burst are alternatives.
        // The countdown alone missed several damaging early crossings.
        let pass = path.closest(chest, offset / t.max(dt), t);
        if pass > 0.0 && pass < t - 0.015 {
            let runner = chest + displacement(drift, want, accel, dt, pass);
            let gap = path.at(pass, dt).distance(runner);
            let room = throw_cfg::PROXIMITY_FUSE + 0.6;
            let danger = 0.7 * ((room - gap) * 1.9).clamp(0.0, 1.0) / (0.45 + pass);
            return terminal.max(danger);
        }
        terminal
    }
}

/// Plan a horizontal run using the same independent X and Z acceleration
/// as fighter movement. Only the ticks before the chosen speed is reached
/// contribute to the difference from an instantaneous turn.
fn displacement(current: Vec3, wish: Vec3, accel: f32, dt: f32, time: f32) -> Vec3 {
    let step = accel * dt;
    let ramp = |dv: f32| {
        let n = (dv.abs() / step).floor().min(time / dt);
        (dv - dv.signum() * step * (n + 1.0) * 0.5) * dt * n
    };
    wish * time + Vec3::new(ramp(current.x - wish.x), 0.0, ramp(current.z - wish.z))
}

/// Price the predicted position at each burst. A runner near the
/// flag pays more to deviate than a free fighter has to.
pub fn avoid(v: &InfantryView, u: &Unit, dir: Vec3, speed: f32, hazards: &[Danger], cost: f32) -> Vec3 {
    if hazards.is_empty() {
        return dir;
    }
    let chest = u.pos + Vec3::Y * 0.9;
    let nearby: Vec<_> = hazards.iter().filter(|b| b.nearby(chest, speed)).collect();
    if nearby.is_empty() {
        return dir;
    }
    let drift = flat(u.body.vel);
    let accel = if u.body.on_ground {
        fighter::ACCEL_GROUND
    } else {
        fighter::ACCEL_AIR
    };
    let rate = |heading: Vec3, limit: f32| {
        let want = heading * speed;
        let mut score = 0.0;
        for b in &nearby {
            score += b.risk(chest, drift, want, accel, v.dt);
            if score > limit {
                break;
            }
        }
        score
    };
    let mut best = dir;
    let mut price = rate(dir, f32::INFINITY);
    if price < 0.005 {
        return dir;
    }
    let ahead = dir.normalize_or(Vec3::X);
    let across = left(ahead);
    let mut compare = |cand: Vec3| {
        let penalty = cost * 0.65 * (1.0 - dir.dot(cand));
        if penalty >= price {
            return;
        }
        let test = rate(cand, price) + penalty;
        if test < price && !wall(v, u.pos + cand * 1.6) {
            price = test;
            best = cand;
        }
    };
    // Sample both sides of the route. Include momentum and directly
    // away from each danger so a narrow escape survives angle rounding.
    use std::f32::consts::FRAC_1_SQRT_2 as DIAGONAL;
    for (forward, side) in [
        (DIAGONAL, DIAGONAL),
        (0., 1.),
        (-DIAGONAL, DIAGONAL),
        (0.924, 0.383),
        (-0.924, 0.383),
        (0.383, 0.924),
        (-0.383, 0.924),
    ] {
        compare(ahead * forward + across * side);
        compare(ahead * forward - across * side);
    }
    compare(-ahead);
    compare(drift.normalize_or_zero());
    for danger in &nearby {
        compare(flat(chest - danger.at).normalize_or_zero());
    }
    best.normalize_or_zero()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::blocks::BlockMat;

    #[test]
    fn predicted_landings_expire_and_never_survive_a_deflection() {
        let forecast = Landing {
            at: Vec3::Z * 7.,
            expected: Vec3::X,
            reuse: 1,
        };
        assert_eq!(forecast.follow(Vec3::X), Some((forecast.at, 0)));
        assert_eq!(forecast.follow(Vec3::X * 1.03), None);
        assert_eq!(Landing { reuse: 0, ..forecast }.follow(Vec3::X), None);
    }

    #[test]
    fn a_fast_runner_can_reach_either_end_of_a_bouncing_flight() {
        let speed = fighter::BOT_SPEED * crate::core::config::zombie::SPEED_MUL;
        let flight = Flight {
            origin: Vec3::new(4., 2., -2.),
            velocity: -Vec3::X * 30.,
        };
        let landing = Vec3::new(5., 1., 6.);
        let danger = Danger::new(landing, 1., 1., Some(flight));
        for axis in [Vec3::X, Vec3::Z, Vec3::NEG_X, Vec3::NEG_Z] {
            assert!(danger.nearby(landing + axis * (speed + 7.), speed));
        }
        assert!(danger.nearby(flight.origin + flight.velocity - Vec3::X * (speed + 2.), speed));
        assert!(!danger.nearby(landing + Vec3::Z * 30., speed));
    }

    #[test]
    fn progress_at_a_guard_post_resets_the_stall_clock() {
        let mut route = Route::default();
        route.observe(Vec3::X * 10., 0.0);
        assert!(route.stalled(0.8));
        route.observe(Vec3::X * 12., 1.0);
        assert!(!route.stalled(1.4));
        route.observe(Vec3::X * 12.15, 1.5);
        assert!(route.stalled(1.7));
    }

    #[test]
    fn the_middle_of_a_flight_can_be_more_dangerous_than_the_endpoint() {
        let dt = 1. / 60.;
        let chest = Vec3::Y * 0.9;
        let pass = 0.5;
        let flight = Flight {
            origin: chest - Vec3::X * 15.,
            velocity: Vec3::X * 30. + Vec3::Y * (GRAVITY * 0.5 * (pass + dt)),
        };
        let crossing = Danger::new(flight.at(1.10, dt), 1.10, 1., Some(flight));
        assert!(crossing.at.distance(chest) > 15.);
        assert!(crossing.nearby(chest, 7.));
        let risk = |wish| crossing.risk(chest, Vec3::ZERO, wish, fighter::ACCEL_GROUND, dt);
        assert!(risk(Vec3::ZERO) > 0.5);
        assert_eq!(risk(Vec3::Z * 7.), 0.);
        assert!(!crossing.nearby(chest + Vec3::Z * 20., 7.));
    }

    #[test]
    fn a_ball_that_reaches_the_floor_slows_down() {
        let terrain = Terrain::new(96, 1.);
        let blocks = BlockStore::default();
        let flight = Flight {
            origin: Vec3::Y,
            velocity: Vec3::X * 10. - Vec3::Y * 4.,
        };
        let dt = 1. / 60.;
        let end = flight.rebound(&terrain, &blocks, dt, 0.8);
        assert!(end.x > 1. && end.x < 6.);
        assert!(end.y >= terrain.height_at(end.x, end.z) + throw_cfg::PROJ_RADIUS);
        assert_eq!(end.z, 0.);
    }

    #[test]
    fn turn_prediction_matches_independent_acceleration_each_tick() {
        let dt = 1. / 60.;
        for accel in [fighter::ACCEL_AIR, fighter::ACCEL_GROUND] {
            let initial = Vec3::new(-6.35, 0., 4.82);
            let goal = Vec3::new(5.8, 0., 4.15);
            let mut v = initial;
            let mut pos = Vec3::ZERO;
            for n in 1..=90 {
                let step = Vec3::splat(accel * dt);
                v += (goal - v).clamp(-step, step);
                pos += v * dt;
                let expected = displacement(initial, goal, accel, dt, n as f32 * dt);
                assert!(expected.distance(pos) < 0.0001);
            }
        }
    }

    #[test]
    fn climber_uses_clear_lane_and_leaves_it_on_the_roof() {
        let mut blocks = BlockStore::default();
        blocks.add_grouped(&[((-1, 7, 8), BlockMat::Stone)].into(), 1);
        let route = [
            Vec3::ZERO,
            Vec3::new(0., 3., 4.),
            Vec3::new(0., 6., 8.4),
            Vec3::new(-2., 6., 11.),
        ];
        for p in &route[..3] {
            let q = on_stairs(&blocks, *p, &route).unwrap();
            assert!(q.z > p.z && q.x > 0.);
        }
        assert_eq!(on_stairs(&blocks, route[2] + Vec3::Y, &route), Some(route[3]));
        assert_eq!(on_stairs(&blocks, Vec3::Z * 5., &route), None);
        assert_eq!(on_stairs(&blocks, Vec3::X * 2., &route), None);
    }
}
