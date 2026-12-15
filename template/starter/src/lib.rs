//! STARTER — a deliberately plain bot to copy and outgrow. Every mode:
//! - infantry walk (round walls, with `World::find_path`) to the mode's
//!   objective, throw at the nearest enemy their side has seen, punch
//!   what's at arm's length, fire a rocket mount if they're on one;
//! - zombies run the nearest survivor down;
//! - tanks drive at the nearest enemy their company knows of, stop at gun
//!   range, and fire at whatever their crew can see.

use std::collections::BTreeMap;

use ga_bot::config::{ai_cfg, fighter};
use ga_bot::*;

#[derive(Default)]
pub struct Starter {
    /// Each soldier's route and when it was planned (re-planned every 2s).
    routes: BTreeMap<UnitId, (Vec<Vec3>, f32)>,
    clock: f32,
}

ga_bot::export!(Starter);

impl Bot for Starter {
    fn name(&self) -> &'static str {
        "starter"
    }

    fn tanks(&mut self, view: &TanksView, _world: &World, _rng: &mut Rng) -> Vec<(UnitId, HullCmd)> {
        let enemy_home = view.homes[1 - view.team as usize];
        view.hulls
            .iter()
            .map(|h| {
                // The best target this crew can see itself, else the
                // nearest enemy the company knows of.
                let seen = h.in_view.iter().max_by(|a, b| a.area.total_cmp(&b.area));
                let known = view.contacts.iter().min_by(|a, b| a.pos.distance(h.pos).total_cmp(&b.pos.distance(h.pos)));
                let at = seen.map(|s| s.pos).or(known.map(|k| k.pos));
                let goal = match at {
                    // Close to 250 m and hold there.
                    Some(p) if p.distance(h.pos) > 250.0 => p + (h.pos - p).normalize_or_zero() * 250.0,
                    Some(_) => h.pos,
                    None => enemy_home,
                };
                let cmd = HullCmd {
                    goal,
                    cruise: true,
                    track: seen.map(|s| s.id),
                    aim: match (seen, at) {
                        (Some(_), _) => Aim::Tracked,
                        (None, Some(p)) => Aim::Point(p),
                        (None, None) => Aim::Hold,
                    },
                    fire: at.is_some(),
                    ..Default::default()
                };
                (h.id, cmd)
            })
            .collect()
    }

    fn infantry(&mut self, view: &InfantryView, world: &World, _rng: &mut Rng) -> InfantryOrders {
        self.clock += view.dt;
        let team = view.team;
        let enemies: Vec<&Seen> = view.fighters.iter().filter(|f| f.team != team && f.alive && f.age < 3.0).collect();
        let mut orders = InfantryOrders::default();
        for u in view.units.iter().filter(|u| u.body.alive) {
            let nearest = enemies.iter().min_by(|a, b| a.pos.distance(u.pos).total_cmp(&b.pos.distance(u.pos)));
            let goal = if u.zombie { nearest.map(|e| e.pos).unwrap_or(objective(view, u.pos)) } else { objective(view, u.pos) };
            let mut cmd = FighterCmd { wish_speed: fighter::BOT_SPEED, ..Default::default() };

            // Walk: along a planned route, re-planned every couple of seconds.
            let step = self.waypoint(world, u.id, u.pos, goal);
            let flat = Vec3::new(step.x - u.pos.x, 0.0, step.z - u.pos.z);
            if flat.length() > 1.0 {
                cmd.wish_dir = flat.normalize();
                cmd.yaw = (-cmd.wish_dir.x).atan2(-cmd.wish_dir.z);
            } else {
                cmd.wish_speed = 0.0;
            }

            if let Some(e) = nearest {
                let d = e.pos.distance(u.pos);
                let eye = u.pos + Vec3::Y * fighter::EYE;
                // A frag kills out to its radius, and lands only roughly
                // where it's thrown (the engine scatters it, and everyone
                // keeps moving while the fuse burns): keep a margin.
                let safe = config::spec(GrenadeType::Frag).radius + 3.0;
                if d < fighter::MELEE_REACH + 0.5 {
                    // Arm's length: punch.
                    cmd.melee = Some((eye, e.pos + Vec3::Y - eye));
                    cmd.engaged = true;
                } else if !u.zombie && d < safe + 2.0 {
                    // Too close to throw: back off to throwing range.
                    let away = Vec3::new(u.pos.x - e.pos.x, 0.0, u.pos.z - e.pos.z).normalize_or_zero();
                    cmd.wish_dir = away;
                    cmd.wish_speed = fighter::BOT_SPEED;
                } else if !u.zombie && d < 45.0 && u.body.cooldown <= 0.0 {
                    // A throw timed to burst on him (where he'll be) — never
                    // onto our own: held if any of us (him too) is near it.
                    let t = (d / 18.0).clamp(0.8, 2.6);
                    let at = e.pos + e.vel * t;
                    let ours_there = view.fighters.iter().any(|f| f.team == team && f.alive && f.pos.distance(at) < safe);
                    if !ours_there && d > ai_cfg::THROW_MIN {
                        let vel = solve_throw_for_time(eye, at, t);
                        cmd.throw = Some(ThrowCmd { origin: eye, dir: vel.normalize_or_zero(), speed: vel.length(), gtype: GrenadeType::Frag, fuse: t, recover: 0.0 });
                        cmd.engaged = true;
                    }
                }
                if u.zombie && d < 30.0 {
                    cmd.wish_speed = fighter::BOT_SPEED * config::zombie::SPEED_MUL;
                }
                // On a rocket mount: fire it at him.
                if view.emplacements.iter().any(|m| m.occupant == Some(u.id)) {
                    cmd.mount_fire = Some(e.pos);
                }
            }
            orders.fighters.push((u.id, cmd));
        }
        // The assault gun (attackers in assault): up the axis, firing at
        // whatever's nearest in the picture.
        for h in &view.hulls {
            let target = enemies.iter().min_by(|a, b| a.pos.distance(h.pos).total_cmp(&b.pos.distance(h.pos)));
            let cmd = HullCmd {
                goal: objective(view, h.pos),
                standoff: 30.0,
                aim: target.map_or(Aim::Hold, |t| Aim::Point(t.pos)),
                fire: target.is_some_and(|t| t.pos.distance(h.pos) < 120.0),
                ..Default::default()
            };
            orders.hulls.push((h.id, cmd));
        }
        orders
    }
}

impl Starter {
    /// The next point on this soldier's route to `goal`.
    fn waypoint(&mut self, world: &World, id: UnitId, pos: Vec3, goal: Vec3) -> Vec3 {
        let stale = self.routes.get(&id).map_or(true, |(_, at)| self.clock - at > 2.0);
        if stale {
            let route = world.find_path(pos, goal).unwrap_or_else(|| vec![goal]);
            self.routes.insert(id, (route, self.clock));
        }
        let (route, _) = self.routes.get_mut(&id).unwrap();
        while route.len() > 1 && Vec3::new(route[0].x - pos.x, 0.0, route[0].z - pos.z).length() < 1.5 {
            route.remove(0);
        }
        route.first().copied().unwrap_or(goal)
    }
}

/// Where the mode wants this side's men.
fn objective(view: &InfantryView, from: Vec3) -> Vec3 {
    if let Some(k) = &view.koth {
        return k.flag_pos;
    }
    if let Some(c) = &view.conquest {
        // The nearest point we don't hold.
        return c
            .points
            .iter()
            .filter(|p| p.owner != Some(view.team))
            .map(|p| p.pos)
            .min_by(|a, b| a.distance(from).total_cmp(&b.distance(from)))
            .unwrap_or(from);
    }
    if let Some(a) = &view.assault {
        return a.flags.get(a.front).map_or(from, |f| f.0);
    }
    if let Some(z) = &view.zombie {
        return z.nodes.get(z.target).copied().unwrap_or(from);
    }
    // Team deathmatch: the centre of the town.
    Vec3::new(0.0, from.y, 0.0)
}
