//! Infantry decisions are made in game ticks. In particular a successful
//! throw in a crowded fight should free the next teammate to pick someone
//! else. We remember our own pending throws, never an opponent's hidden HP.

use bevy::prelude::*;

use super::flat;
use super::foot::Scene;
use crate::core::brain::{Seen, ThrowCmd, Unit};
use crate::core::config::{ai_cfg, fighter, spec, throw_cfg, GrenadeType, GRAVITY};
use crate::core::systems::solve_throw_for_time;

const FRAG: GrenadeType = GrenadeType::Frag;
const MAX_SPEED: f32 = throw_cfg::BOT_SPEED * 1.05;
const HAND: f32 = 0.6;

pub struct Pending {
    pub target: Entity,
    pub until: f32,
}

pub struct Shot {
    pub cmd: ThrowCmd,
    pub target: Entity,
}

/// Estimate motion only from the information in the last sighting. Vertical
/// knockback decays with game gravity. Walking off a roof is uncertain.
fn forecast(scene: &Scene, seen: Seen, dt: f32) -> Vec3 {
    let t = dt + seen.age;
    // A combatant can change direction in a few ticks. In deathmatch
    // most did, whereas a runner committed to a point kept moving.
    let fraction = if seen.team == scene.v.team {
        1.0
    } else if scene.v.mode == crate::core::config::GameMode::Deathmatch {
        0.30
    } else {
        0.55
    };
    let mut pos = seen.pos + flat(seen.vel).clamp_length_max(10.0) * t * fraction;
    let ground = scene.v.terrain.height_at(pos.x, pos.z);
    let floor = scene.v.terrain.height_at(seen.pos.x, seen.pos.z);
    let airborne = seen.pos.y + (seen.vel.y - 0.5 * GRAVITY * t) * t;
    let level = if seen.pos.y > floor + 2.5 && seen.vel.y.abs() < 0.5 {
        seen.pos.y
    } else {
        ground
    };
    pos.y = level.max(airborne);
    pos + Vec3::Y * 0.9
}

/// The game advances velocity before position and spawns the ball a
/// fraction of a metre ahead of the hand. Pick a whole number of ticks so
/// rounding the fuse doesn't move the final point by a tick.
fn solve(origin: Vec3, running: Vec3, to: Vec3, ticks: usize, dt: f32) -> Option<ThrowCmd> {
    // Keep the chosen intercept inside our engagement band. At longer
    // distances the engine's scatter gives runners plenty of time to dodge.
    if to.distance_squared(origin) > ai_cfg::THROW_MAX.powi(2) {
        return None;
    }
    let t = ticks as f32 * dt;
    let velocity = solve_throw_for_time(origin, to, t) + Vec3::Y * (GRAVITY * dt * 0.5) - running * 0.35;
    let speed = velocity.length() - HAND / t;
    if !(throw_cfg::SPEED_MIN..=MAX_SPEED).contains(&speed) || t > spec(FRAG).fuse + 0.001 {
        return None;
    }
    Some(ThrowCmd {
        origin,
        dir: velocity.normalize_or_zero(),
        speed,
        gtype: FRAG,
        fuse: t - dt * 0.35,
        recover: ai_cfg::CD_MIN,
    })
}

/// The shortest feasible route through the voxels, then alternatives
/// which pass higher. A blocked route ending beside the target is still
/// useful if there's no clear one.
fn delivery(scene: &Scene, u: &Unit, foe: Seen) -> Option<(ThrowCmd, Vec3, f32)> {
    let origin = u.pos + Vec3::Y * fighter::EYE;
    let dt = scene.v.dt;
    let d = origin.distance(foe.pos);
    let mut ticks = ((d - HAND) / (MAX_SPEED * dt)).ceil().max(4.0) as usize;
    let end = (spec(FRAG).fuse / dt).round() as usize;
    let mut best = None;
    let mut quality = 0.0;
    // Estimate a time, correcting for the moving endpoints. This also
    // handles a fast approaching runner at the edge of range.
    for _ in 0..3 {
        let t = (ticks.min(end) as f32 * dt).max(dt);
        let target = forecast(scene, foe, t);
        let delta = target - origin - u.body.vel * (0.35 * t) + Vec3::Y * (GRAVITY * 0.5 * t * (t + dt));
        ticks = ((delta.length() - HAND) / (MAX_SPEED * dt)).ceil().max(4.0) as usize;
    }
    while ticks <= end {
        let t = ticks as f32 * dt;
        let target = forecast(scene, foe, t);
        if target.distance_squared(origin) > ai_cfg::THROW_MAX.powi(2) {
            break;
        }
        let Some(cmd) = solve(origin, u.body.vel, target, ticks, dt) else {
            ticks += 1;
            continue;
        };
        let mut p = origin + cmd.dir * HAND;
        let mut vel = cmd.dir * cmd.speed + u.body.vel * 0.35;
        let mut obstruction = None;
        for step in 0..=ticks {
            if scene.v.blocks.solid_at(p) || p.y < scene.v.terrain.height_at(p.x, p.z) + throw_cfg::PROJ_RADIUS
            {
                obstruction = Some(step);
                break;
            }
            vel.y -= GRAVITY * dt;
            p += vel * dt;
        }
        if let Some(hit) = obstruction {
            let off = p.distance(target);
            if hit > 3 && off < 4.0 && p.distance(origin) > 6.0 {
                let q = 0.75 - off * 0.13;
                if q > quality {
                    quality = q;
                    let mut clipped = cmd;
                    clipped.fuse = (hit as f32 - 0.35) * dt;
                    best = Some((clipped, p, q));
                }
            }
        } else {
            return Some((cmd, target, 1.0));
        }
        // A slightly different arc can clear a low wall or crest. Sample
        // the longest arc as well, subject to the same speed limit.
        if ticks == end {
            break;
        }
        ticks = (ticks + 18).min(end);
    }
    best
}

fn friendly_cost(scene: &Scene, u: &Unit, at: Vec3, t: f32) -> f32 {
    let radius = spec(FRAG).radius;
    // A survivor squad moves together. A miss into the road hurts
    // several people even if the nominal landing point was clear.
    let mut margin = radius;
    if scene.v.zombie.is_some() {
        let clear = crate::core::systems::los_clear(
            scene.v.terrain,
            scene.v.blocks,
            u.pos + Vec3::Y * fighter::EYE,
            at + Vec3::Y * 0.5,
        );
        let scatter = u.pos.distance(at) * ai_cfg::AIM_ERR * if clear { 1.0 } else { ai_cfg::BLIND_ERR_MUL };
        margin += 0.65 * scatter;
    }
    let mut total = 0.0;
    for mate in &scene.allies {
        let start = mate.pos + Vec3::Y * 0.9;
        if start.distance_squared(at) > (margin + 11.0 * t).powi(2) {
            continue;
        }
        let end = forecast(scene, *mate, t);
        let d = end.distance(at);
        let now = start.distance(at);
        if (scene.v.zombie.is_some() && now.min(d) < margin)
            || d < 4.0
            || now < 3.0
            || (mate.e == u.e && d < 5.9)
        {
            return 1000.0;
        }
        total += (radius - d).max(0.0) * 0.22 + (radius - now).max(0.0) * 0.15;
    }
    total
}

pub fn choose(scene: &Scene, u: &Unit, pending: &[Pending]) -> Option<Shot> {
    let horde = scene.v.zombie.is_some();
    let mut options = Vec::with_capacity(scene.foes.len());
    for &foe in &scene.foes {
        let d = u.pos.distance(foe.pos);
        if !(ai_cfg::THROW_MIN..=ai_cfg::THROW_MAX).contains(&d) || foe.age > 1.7 {
            continue;
        }
        let incoming = pending.iter().filter(|p| p.target == foe.e).count();
        let mut value = 1.0 / (1.0 + d * 0.023 + foe.age * 1.3);
        // Two good hits usually finish a soldier. More useful than
        // spreading single hits, but don't empty the squad at one spot.
        value *= match incoming {
            0 => 1.0,
            1 if !horde => 1.19,
            2 if !horde => 0.79,
            n => 1.0 / (n as f32 + 1.0),
        };
        if let Some(p) = scene.flag {
            if foe.pos.distance_squared(p) < 5.5 * 5.5 {
                value *= 1.48;
            }
        }
        if horde && d < 24.0 {
            value *= 1.6;
        }
        options.push((value, foe));
    }
    options.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut best = None;
    let mut score = 0.0;
    for (value, foe) in options.into_iter().take(7) {
        let Some((cmd, target, q)) = delivery(scene, u, foe) else {
            continue;
        };
        let risk = friendly_cost(scene, u, target, cmd.fuse);
        if risk >= 1.0 {
            continue;
        }
        let mut mass = 1.0;
        for &other in &scene.foes {
            if other.e == foe.e || other.age > 0.45 || other.pos.distance_squared(target) > 28.0 * 28.0 {
                continue;
            }
            let d = forecast(scene, other, cmd.fuse).distance(target);
            mass += 0.8 * (1.0 - d / spec(FRAG).radius).max(0.0);
        }
        let benefit = value * q * mass.min(3.5) * (1.0 - risk);
        if benefit > score {
            score = benefit;
            best = Some(Shot { cmd, target: foe.e });
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releases_land_on_tick_for_a_moving_character() {
        let dt = 1.0 / 60.0;
        let eye = Vec3::new(-7.0, 4.0, 1.0);
        let running = Vec3::new(5.1, -3.2, 1.2);
        let goal = Vec3::new(19.0, 2.0, -12.0);
        for ticks in [60, 88, 120, 132] {
            let cmd = solve(eye, running, goal, ticks, dt).unwrap();
            let mut p = eye + cmd.dir * HAND;
            let mut v = cmd.dir * cmd.speed + running * 0.35;
            let mut left = cmd.fuse;
            for _ in 0..ticks {
                assert!(left > 0.0);
                v.y -= GRAVITY * dt;
                p += v * dt;
                left -= dt;
            }
            assert!(left <= 0.0 && p.distance(goal) < 0.001);
            assert!(cmd.speed <= MAX_SPEED);
            assert!(cmd.recover >= ai_cfg::CD_MIN);
        }
        assert!(solve(eye, running, goal, 15, dt).is_none());
        let limit = eye + Vec3::X * ai_cfg::THROW_MAX;
        assert!(solve(eye, Vec3::ZERO, limit, 110, dt).is_some());
        assert!(solve(eye, Vec3::ZERO, limit + Vec3::X * 0.1, 110, dt).is_none());
    }
}
