//! Infantry decisions are made in game ticks. In particular a successful
//! throw in a crowded fight should free the next teammate to pick someone
//! else. We remember our own pending throws, never an opponent's hidden HP.

use bevy::prelude::*;

use super::flat;
use super::foot::Scene;
use crate::core::brain::{Seen, ThrowCmd, Unit};
use crate::core::config::{ai_cfg, fighter, spec, throw_cfg, GameMode, GrenadeType, GRAVITY};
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

fn open_fight(mode: GameMode) -> bool {
    matches!(
        mode,
        GameMode::Deathmatch | GameMode::Conquest | GameMode::Koth | GameMode::Assault
    )
}

/// How much of the last visible motion should we extrapolate? A runner
/// in the air has less freedom to turn before landing. On a long flight
/// an opponent dodging in the open can easily double back.
fn lead(time: f32, vertical_speed: f32) -> f32 {
    let airborne = if vertical_speed.abs() > 1.0 { 0.16 } else { 0.0 };
    (0.22 + airborne + (1.0 - time).clamp(-0.9, 0.7) * 0.36).clamp(0.15, 1.0)
}

/// Estimate motion only from the information in the last sighting. Vertical
/// knockback decays with game gravity. Walking off a roof is uncertain.
fn forecast(scene: &Scene, seen: Seen, dt: f32) -> Vec3 {
    let t = dt + seen.age;
    let fraction = if seen.team == scene.v.team {
        1.0
    } else if open_fight(scene.v.mode) {
        lead(t, seen.vel.y)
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
    let open = open_fight(scene.v.mode);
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
        if open {
            // In open fights the best chances were short throws at
            // runners coming towards us. They have little time to turn.
            let closing = flat(foe.vel).dot(flat(u.pos - foe.pos).normalize_or_zero());
            let approach = (closing / super::foot::RUN).clamp(-1.0, 1.0);
            value *= (26.0 / d.max(10.0)).powf(2.6) * (1.0 + 0.55 * approach);
            if foe.vel.y.abs() > 1.0 {
                value *= 1.24;
            }
            if incoming >= 2 {
                value *= 0.75_f32.powi((incoming - 1).min(3) as i32);
            }
        }
        options.push((value, foe));
    }
    options.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut best = None;
    let mut score = 0.0;
    for (i, (value, foe)) in options.into_iter().take(7).enumerate() {
        // Later candidates cannot beat the best even with a full group
        // bonus. Survivors have many equivalent choices on the road.
        // Compare a pair there and keep looking if neither is safe.
        if value * 3.5 <= score || (horde && i >= 2 && best.is_some()) {
            break;
        }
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
        let mut benefit = value * q * mass.min(3.5) * (1.0 - risk);
        if open {
            // Account for the extra time a high arc gives the runner.
            let delay = (cmd.fuse - u.pos.distance(foe.pos) / MAX_SPEED).max(0.0);
            benefit /= 1.0 + 2.2 * delay;
        }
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
    fn an_early_intercept_follows_more_of_the_last_seen_motion() {
        assert!(lead(0.35, 0.) > lead(1., 0.));
        assert!(lead(0.7, 3.) > lead(0.7, 0.));
        assert!(lead(0.7, -3.) > lead(0.7, 0.));
        assert!((0.0..1.0).contains(&lead(4., 0.)));
    }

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
