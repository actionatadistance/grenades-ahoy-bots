//! The classic EXECUTOR: each soldier carries out his order (`commander`)
//! with local reflexes — flee live grenades, use buildings and craters as
//! cover while reloading, peek or lob over walls to attack, punch what's
//! at arm's length or in the way, hunt when out of sight. It works on a
//! scratch copy of each body (`Unit::body`), the way the engine will see
//! it, and what he does goes out as his `FighterCmd`.

use std::collections::BTreeMap;

use bevy::prelude::*;

use super::commander::Order;
use super::prefs::{self, AiPrefs};
use super::Bot;
use crate::core::blocks::BlockStore;
use crate::core::brain::{FighterCmd, InfantryCtx, InfantryView, ThrowCmd};
use crate::core::config::{ai_cfg, fighter as fcfg, throw_cfg, zombie as zcfg, GrenadeType};
use crate::core::entities::Fighter;
use crate::core::plugin::{AssaultState, ConquestState, Emplacements, KothState, Perches, SpawnPoints, Stats};
use crate::core::nav;
use crate::core::rng::Rng;
use crate::core::config::spec;
use crate::core::systems::{los_clear, solve_throw_dir, solve_throw_for_time, surface_below, throw_cooldown, throw_facing};
use crate::core::terrain::Terrain;

/// What one soldier does this tick besides walking and looking.
#[derive(Default)]
struct Out {
    throw: Option<ThrowCmd>,
    melee: Option<(Vec3, Vec3)>,
    jump: bool,
    leap: Option<Vec3>,
}

impl Out {
    /// Throw now (as the engine will: only with a ready arm, once a
    /// tick); the scratch body faces along it and its arm goes on
    /// cooldown, so the rest of the tick sees what the engine will.
    #[allow(clippy::too_many_arguments)]
    fn throw(&mut self, f: &mut Fighter, origin: Vec3, dir: Vec3, speed: f32, gtype: GrenadeType, fuse: f32) -> bool {
        if !f.alive || f.cooldown > 0.0 || self.throw.is_some() {
            return false;
        }
        throw_facing(f, dir);
        f.cooldown = throw_cooldown(gtype);
        f.thrown += 1;
        self.throw = Some(ThrowCmd { origin, dir, speed, gtype, fuse, recover: 0.0 });
        true
    }
}

/// Cached AI_TRACE env check — env lookups are not free in hot loops.
fn ai_trace() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("AI_TRACE").is_ok())
}

/// Every soldier of the side, this tick.
pub fn think(bots: &mut BTreeMap<Entity, Bot>, orders: &BTreeMap<Entity, Order>, view: &InfantryView, ctx: &mut InfantryCtx) -> Vec<(Entity, FighterCmd)> {
    let dt = view.dt;
    let (terrain, blocks, spawns, perches, emplacements) = (view.terrain, view.blocks, view.spawns, view.perches, view.emplacements);
    let snapshot: Vec<(Entity, u8, Vec3, Vec3, bool)> = view.fighters.iter().map(|s| (s.e, s.team, s.pos, s.vel, s.alive)).collect();
    let dangers = &view.grenades;
    // Objective only matters while the match is live.
    let objective = view.koth.filter(|k| k.winner.is_none());
    let cq = view.conquest.filter(|c| c.winner.is_none());
    let asx = view.assault.filter(|a| a.winner.is_none());
    let mut cmds = Vec::new();

    for u in &view.units {
        let (entity, pos, zombie) = (u.e, u.pos, u.zombie);
        let mut f = u.body.clone();
        let bot = bots.get_mut(&entity).expect("every unit has memory");
        let order = orders.get(&entity).copied().unwrap_or_default();
        let mut out = Out::default();
        let stats = &mut *ctx.stats;
        let rng = &mut *ctx.rng;
        if !f.alive {
            if bot.manning {
                if ai_trace() {
                    eprintln!("DBG manning bot DIED at step {}/{}", bot.route_step, bot.route.len());
                }
                stats.crew_died += 1;
                if bot.route_step >= bot.route.len() {
                    stats.crew_died_seated += 1;
                }
                bot.route.clear();
                bot.manning = false;
            }
            continue;
        }
        let prefs = prefs::prefs(view.mode, f.team);
        bot.think -= dt;
        bot.melee_cd -= dt;
        if bot.think <= 0.0 {
            bot.think = rng.range(ai_cfg::THINK_MIN, ai_cfg::THINK_MAX);
            if zombie {
                let node = view.zombie.map(|z| z.nodes[z.target]);
                hunt(&mut f, bot, pos, &snapshot, node, terrain, perches, rng, stats);
            } else {
                decide(
                    entity, &mut f, bot, pos, prefs, order, &snapshot, dangers, rng, terrain, blocks, spawns, objective, cq, asx,
                    perches, emplacements, stats, &mut out,
                );
            }
        }
        // Anti-clump: summed repulsion from EVERY living teammate inside
        // spacing range (unit away-direction, strength 0..1). Nearest-
        // mate-only let a knot of five stay a knot: each man's nearest
        // neighbour pushed him into the next one.
        let mut push = Vec3::ZERO;
        for (e, team, p, _, alive) in &snapshot {
            if *e == entity || !alive || *team != f.team {
                continue;
            }
            let away = Vec3::new(pos.x - p.x, 0.0, pos.z - p.z);
            let d = away.length();
            if d < prefs.spacing && d > 1e-3 {
                push += away / d * (1.0 - d / prefs.spacing);
            }
        }
        let crowd: Option<(Vec3, f32)> =
            (push.length_squared() > 1e-6).then(|| (push.normalize(), push.length().min(1.0)));
        // An enemy at arm's length gets punched (too close to throw at
        // without catching yourself). Zombies bite instead.
        if bot.melee_cd <= 0.0 && !zombie {
            let eye = pos + Vec3::Y * fcfg::EYE;
            let foe = snapshot
                .iter()
                .filter(|(_, team, p, _, alive)| *alive && *team != f.team && (p.y - pos.y).abs() < 1.5)
                .map(|(_, _, p, _, _)| *p)
                .find(|p| Vec2::new(p.x - pos.x, p.z - pos.z).length() < fcfg::MELEE_REACH - 0.3);
            if let Some(p) = foe {
                let dir = (p + Vec3::Y * 1.0 - eye).normalize_or_zero();
                f.yaw = (-dir.x).atan2(-dir.z);
                out.melee = Some((eye, dir));
                bot.melee_cd = fcfg::MELEE_COOLDOWN;
            }
        }
        // Punch through a window in the way (glass blocks sight AND path).
        if bot.melee_cd <= 0.0 && f.wish_speed > 0.1 {
            let probe = pos + f.wish_dir * 0.9;
            let (ix, iz) = (probe.x.floor() as i32, probe.z.floor() as i32);
            for dy in [0.35f32, 1.3] {
                let iy = (pos.y + dy).floor() as i32;
                if blocks.map.get(&(ix, iy, iz)).map(|b| b.mat) == Some(crate::core::blocks::BlockMat::Glass) {
                    out.melee = Some((pos + Vec3::Y * fcfg::EYE, f.wish_dir));
                    bot.melee_cd = 0.7;
                    break;
                }
            }
        }
        // Getting nowhere toward the goal (walking a facade, circling a
        // rubble pit): punch out whatever stands between us and it.
        if bot.melee_cd <= 0.0 && bot.no_progress > ai_cfg::DIG_AFTER && bot.move_target.is_some() {
            let to = Vec3::new(bot.goal.x - pos.x, 0.0, bot.goal.z - pos.z).normalize_or_zero();
            let probe = pos + to * 0.9;
            let (ix, iz) = (probe.x.floor() as i32, probe.z.floor() as i32);
            // Lowest block in reach in that column — down in a crater
            // the wall's foundation is overhead, not at the knee.
            if let Some(dy) = [0.35f32, 1.3, 2.3, 3.0].into_iter().find(|dy| blocks.has(ix, (pos.y + dy).floor() as i32, iz)) {
                let eye = pos + Vec3::Y * fcfg::EYE;
                let at = Vec3::new(ix as f32 + 0.5, (pos.y + dy).floor() + 0.5, iz as f32 + 0.5);
                let dir = (at - eye).normalize_or_zero();
                f.yaw = (-dir.x).atan2(-dir.z);
                out.melee = Some((eye, dir));
                bot.melee_cd = fcfg::MELEE_COOLDOWN;
            }
        }
        // Futility off-ramp: too long with no ground gained and nobody to
        // fight means we're wedged somewhere the steering can't solve.
        // Cook one at our own feet — the fear response gives us one honest
        // chance to scramble clear, and if we really are stuck the blast
        // clears the obstruction (or recycles us through a respawn).
        // Holding a post is not being stuck: rocket gunners and bots on
        // vantage routes are exactly where they mean to be.
        let at_post = bot.manning
            || !bot.route.is_empty()
            || emplacements.0.iter().any(|em| em.alive && em.occupant == Some(entity));
        let anchor = *bot.futility_anchor.get_or_insert(pos);
        if bot.engaged || at_post || (pos - anchor).length_squared() > ai_cfg::FUTILITY_PROGRESS * ai_cfg::FUTILITY_PROGRESS {
            bot.futility_anchor = Some(pos);
            bot.futility = 0.0;
        } else {
            bot.futility += dt;
        }
        // (A goal we've made no headway on for as long counts too,
        // fighting or not — the knuckles had their chance.)
        if (bot.futility > ai_cfg::FUTILITY_FUSE || (!at_post && bot.no_progress > ai_cfg::FUTILITY_FUSE))
            && !zombie
            && out.throw(&mut f, pos + Vec3::Y * 0.8, Vec3::NEG_Y, 1.5, GrenadeType::Frag, spec(GrenadeType::Frag).fuse)
        {
            stats.futility_nades += 1;
            bot.futility = 0.0;
            bot.futility_anchor = Some(pos);
            bot.no_progress = 0.0;
        }
        // Seated at a rocket mount: the gunner's call whenever it's loaded.
        let mount_fire = emplacements
            .0
            .iter()
            .find(|em| em.alive && em.occupant == Some(entity) && em.cooldown <= dt)
            .and_then(|em| gunner_call(em.pos, view, f.team, stats));
        // Look eases onto the arc being lined up (a throw snaps it).
        f.pitch += (bot.look_pitch - f.pitch) * (1.0 - (-5.0 * dt).exp());
        steer(&mut f, bot, pos, prefs, terrain, blocks, crowd, at_post, dt, stats, &mut out);
        if zombie {
            out.leap = leap(&f, bot, pos, terrain, blocks, stats);
        }
        if zombie && bot.move_target.is_some() && f.wish_speed > 0.1 {
            f.wish_speed = fcfg::BOT_SPEED * if bot.shamble { zcfg::SHAMBLE_MUL } else { zcfg::SPEED_MUL };
        }
        cmds.push((
            entity,
            FighterCmd {
                wish_dir: f.wish_dir,
                wish_speed: f.wish_speed,
                yaw: f.yaw,
                pitch: f.pitch,
                jump: out.jump,
                leap: out.leap,
                // (The thrower's own pace: the scratch arm's cooldown as
                // the tick left it.)
                throw: out.throw.map(|t| ThrowCmd { recover: f.cooldown, ..t }),
                melee: out.melee,
                engaged: bot.engaged,
                winding_up: bot.lining_up,
                mount_fire,
            },
        ));
    }
    cmds
}

/// A rocket gunner's call: a visible enemy hull first (it preempts every
/// infantry target), else the nearest enemy in the picture he has a line
/// to, led by 0.7 of his motion over the rocket's flight. (No max range
/// — the line is the only limit; the launcher can't depress point-blank.)
fn gunner_call(mount: Vec3, view: &InfantryView, team: u8, stats: &mut Stats) -> Option<Vec3> {
    use crate::core::config::emplacement as ecfg;
    let (terrain, blocks) = (view.terrain, view.blocks);
    let muzzle = mount + Vec3::Y * ecfg::MUZZLE;
    let nearest_visible = |targets: &mut dyn Iterator<Item = (Vec3, Vec3)>| {
        targets
            .map(|(p, v)| (muzzle.distance(p), p, v))
            .filter(|(d, _, _)| *d >= ecfg::RANGE_MIN)
            .filter(|(_, p, _)| los_clear(terrain, blocks, muzzle, *p))
            .min_by(|a, b| a.0.total_cmp(&b.0))
    };
    let best = nearest_visible(&mut view.enemy_hulls.iter().map(|p| (*p + Vec3::Y * 1.2, Vec3::ZERO)))
        .or_else(|| nearest_visible(&mut view.fighters.iter().filter(|f| f.team != team && f.alive).map(|f| (f.pos + Vec3::Y * 0.9, f.vel))));
    let in_band = view.fighters.iter().any(|f| f.team != team && f.alive && (ecfg::RANGE_MIN..ecfg::RANGE_MAX).contains(&muzzle.distance(f.pos)));
    if in_band {
        stats.mount_ready_in_range += 1;
        if best.is_none() {
            stats.mount_blind += 1;
        }
    }
    best.map(|(d, p, v)| p + v * (d / ecfg::SPEED) * 0.7)
}

/// The horde's whole mind: run at the nearest living survivor within
/// `AGGRO` (leading him a little). Farther off, a CLIMBER takes the
/// stairs onto a roof on the squad's way and lies in wait there (only
/// leaping when one comes within `AMBUSH`); the rest shamble toward the
/// living. No orders, no cover, no fear — bites happen in
/// `zombie_bite_system` when one is in reach.
#[allow(clippy::too_many_arguments)]
fn hunt(
    f: &mut Fighter,
    bot: &mut Bot,
    pos: Vec3,
    snapshot: &[(Entity, u8, Vec3, Vec3, bool)],
    node: Option<Vec3>,
    terrain: &Terrain,
    perches: &Perches,
    rng: &mut Rng,
    stats: &mut Stats,
) {
    bot.engaged = false;
    bot.lining_up = false;
    bot.look_pitch = 0.0;
    bot.shamble = false;
    let climber = *bot.climber.get_or_insert_with(|| rng.chance(zcfg::CLIMBERS));
    let prey = snapshot
        .iter()
        .filter(|(_, team, _, _, alive)| *alive && *team != f.team)
        .min_by(|a, b| a.2.distance_squared(pos).total_cmp(&b.2.distance_squared(pos)));
    let Some(&(_, _, pp, pv, _)) = prey else {
        // Nobody of theirs in the horde's picture: the squad is making for
        // its next node (everyone knows the road) — shamble that way.
        bot.shamble = node.is_some();
        bot.move_target = node.map(|n| Vec3::new(n.x, 0.0, n.z));
        return;
    };
    let d = Vec2::new(pp.x - pos.x, pp.z - pos.z).length();
    let chase = |bot: &mut Bot| {
        bot.route.clear();
        let lead = (d / (fcfg::BOT_SPEED * zcfg::SPEED_MUL)).min(0.6);
        bot.move_target = Some(Vec3::new(pp.x + pv.x * lead, 0.0, pp.z + pv.z * lead));
    };
    // Up high (a roof, the stairs to one): hold still until he's close
    // enough to drop on.
    if pos.y - terrain.height_at(pos.x, pos.z) > 2.5 {
        if d < zcfg::AMBUSH {
            chase(bot);
        } else if bot.route.is_empty() {
            bot.move_target = None;
        }
        return;
    }
    // On the way up: keep climbing unless he's right on top of us.
    if !bot.route.is_empty() && d >= zcfg::AMBUSH {
        return;
    }
    if d < zcfg::AGGRO {
        chase(bot);
        return;
    }
    // A climber picks a roof near him that lies toward the squad and
    // isn't already crowded.
    if climber {
        let crowd = |roof: Vec3| {
            snapshot
                .iter()
                .filter(|(_, team, p, _, alive)| *alive && *team == f.team && p.distance(roof) < 4.0)
                .count()
        };
        let best = perches
            .0
            .iter()
            .filter(|r| r.len() >= 2)
            .filter(|r| {
                let (door, roof) = (r[0], *r.last().unwrap());
                door.distance(pos) < 30.0
                    && Vec2::new(roof.x - pp.x, roof.z - pp.z).length() < d - 4.0
                    && crowd(roof) < zcfg::ROOF_CAP
            })
            .map(|r| (r, r[0].distance(pos) + rng.range(0.0, 10.0)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((r, _)) = best {
            bot.route = r.clone();
            bot.route_step = 0;
            bot.route_age = 0.0;
            bot.perch_hold = 999.0;
            bot.move_target = None;
            stats.roof_climbs += 1;
            return;
        }
    }
    // Otherwise the living still draw them: shamble that way.
    bot.shamble = true;
    bot.move_target = Some(Vec3::new(pp.x, 0.0, pp.z));
}

/// Off a roof onto the squad: standing high with the prey inside
/// `AMBUSH` and the drop at our feet, leap — timed to come down on him.
fn leap(f: &Fighter, bot: &Bot, pos: Vec3, terrain: &Terrain, blocks: &BlockStore, stats: &mut Stats) -> Option<Vec3> {
    let t = bot.move_target?;
    let ground = terrain.height_at(pos.x, pos.z);
    if !f.on_ground || !bot.route.is_empty() || bot.shamble || pos.y - ground < 2.5 {
        return None;
    }
    let to = Vec3::new(t.x - pos.x, 0.0, t.z - pos.z);
    let dist = to.length();
    let dir = to / dist.max(0.01);
    let edge = [1.2f32, 2.0, 2.8].into_iter().any(|k| {
        let q = pos + dir * k;
        surface_below(terrain, blocks, q.x, q.z, pos.y + 1.5) < pos.y - 2.0
    });
    if !edge {
        return None;
    }
    let drop = (pos.y - terrain.height_at(t.x, t.z)).max(0.0);
    let vy = zcfg::LEAP_UP;
    let g = crate::core::config::GRAVITY;
    let flight = (vy + (vy * vy + 2.0 * g * drop).sqrt()) / g;
    let h = (dist / flight).clamp(3.0, zcfg::LEAP_MAX);
    stats.roof_leaps += 1;
    Some(dir * h + Vec3::Y * vy)
}

/// True when walking direction `dir` runs into a chest-high wall within
/// a couple of meters — probed at both body edges so corners count too.
/// Knee-high obstacles don't count; those are hopped/mantled. The far
/// probe samples one block higher: on a 1:1 staircase the ground ahead
/// is legitimately two steps up, and the step-glide will have carried us
/// one step by the time we're there — without the lift, ramps read as
/// walls and bots detour around the stairs they're trying to climb.
fn walled(blocks: &BlockStore, pos: Vec3, dir: Vec3) -> bool {
    let perp = Vec3::new(-dir.z, 0.0, dir.x) * 0.45;
    for (d, lift) in [(0.9f32, 0.0f32), (1.8, 1.0)] {
        let knee = (pos.y + 0.35 + lift).floor() as i32;
        let chest = (pos.y + 1.3 + lift).floor() as i32;
        for side in [-1.0f32, 1.0] {
            let p = pos + dir * d + perp * side;
            let (ix, iz) = (p.x.floor() as i32, p.z.floor() as i32);
            if blocks.has(ix, knee, iz) && blocks.has(ix, chest, iz) {
                return true;
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn decide(
    entity: Entity,
    f: &mut Fighter,
    bot: &mut Bot,
    pos: Vec3,
    prefs: &AiPrefs,
    order: Order,
    snapshot: &[(Entity, u8, Vec3, Vec3, bool)],
    dangers: &[(Vec3, f32)],
    rng: &mut Rng,
    terrain: &Terrain,
    blocks: &BlockStore,
    _spawns: &SpawnPoints,
    koth: Option<&KothState>,
    conquest: Option<&ConquestState>,
    assault: Option<&AssaultState>,
    perches: &Perches,
    emplacements: &Emplacements,
    stats: &mut Stats,
    out: &mut Out,
) {
    // Crewing (or climbing to) a rocket mount takes nerve: the base eats
    // so much incoming that any flinch means the launcher never fires.
    // Crewing is an ORDER, not a place: relieved of it (the fort fell,
    // or the commander re-tasked us), leave the gun and the stairs.
    if bot.manning && !matches!(order, Order::Man { .. }) {
        bot.route.clear();
        bot.manning = false;
    }
    let gunning = matches!(order, Order::Man { .. })
        && emplacements.0.iter().any(|e| e.alive && e.occupant == Some(entity));
    // A diving unit in the final approach is likewise committed: the
    // capture is worth eating a blast.
    let diving = matches!(order, Order::Push { to, dive: true }
        if (to.x - pos.x).powi(2) + (to.z - pos.z).powi(2) < 18.0 * 18.0);
    // COURAGE IN NUMBERS (assault attackers): teammates at your
    // shoulder shrink both the fear radius and, below, the enemy
    // repulsion in the movement field. Mass is discipline — a
    // formation walks through a barrage that scatters stragglers.
    let courage = if assault.is_some() && f.team == 0 {
        let mut allies = 0;
        for (e2, team, ep, _, alive) in snapshot {
            if *e2 != entity
                && *team == f.team
                && *alive
                && (ep.x - pos.x).powi(2) + (ep.z - pos.z).powi(2) < 10.0 * 10.0
            {
                allies += 1;
            }
        }
        (1.0 / (1.0 + 0.22 * allies as f32)).max(0.35)
    } else {
        1.0
    };
    // 1) Run from grenades about to pop nearby — unless committed.
    let mut nearest_danger: Option<Vec3> = None;
    let mut dd = if bot.manning || gunning || diving { 0.0 } else { ai_cfg::FEAR_RADIUS * courage };
    for (gp, fuse) in dangers {
        if *fuse > ai_cfg::FEAR_FUSE {
            continue;
        }
        let d = ((gp.x - pos.x).powi(2) + (gp.z - pos.z).powi(2)).sqrt();
        if d < dd {
            dd = d;
            nearest_danger = Some(*gp);
        }
    }
    bot.engaged = false;
    bot.look_pitch = 0.0;
    bot.lining_up = false;

    // Abandon a vantage plan if we've been hit on the way — unless the
    // plan is crewing the rocket mount, which is worth climbing through
    // splash for.
    if !bot.route.is_empty() && f.since_damage < 0.8 && !bot.manning {
        bot.route.clear();
    }
    let on_route = !bot.route.is_empty();

    if let Some(gp) = nearest_danger {
        let mut away = Vec3::new(pos.x - gp.x, 0.0, pos.z - gp.z);
        if away.length_squared() < 1e-4 {
            away = Vec3::X;
        }
        let away = away.normalize();
        bot.route.clear(); // a sizzling grenade outranks the vantage plan
        bot.manning = false;
        bot.move_target = Some(pos + away * 12.0);
        return;
    }

    // Manning a rocket mount: hold position at the controls and look
    // where the launcher is pointed — out over the battlefield, not at
    // whatever wall happens to be between us and the nearest blip.
    if gunning {
        bot.move_target = None;
        if let Some(emp) = emplacements.0.iter().find(|e| e.alive && e.occupant == Some(entity)) {
            f.yaw = (-emp.aim.x).atan2(-emp.aim.z);
            bot.look_pitch = emp.aim.normalize_or_zero().y.asin();
        }
        return;
    }

    // ---- Order execution (the commander decides WHO does WHAT;
    // this is the doing). Combat still happens opportunistically. ----
    let mut hold_ground = false;
    match order {
        Order::Man { mount } => {
            // Climb to the mount unless seated or already on THIS mount's
            // route. Any other route — a rooftop lookout, or the climb to
            // a mount we were reassigned away from — is dropped: keeping
            // it left crews perched on the wrong roof for 30s while their
            // own gun stood empty.
            if let Some(emp) = emplacements.0.get(mount) {
                let mine = bot.manning && bot.route.last() == emp.route.last();
                if !gunning && !mine {
                    let n = emp.route.len();
                    let same_stairs = bot.manning && bot.route.len() == n && bot.route[..n - 1] == emp.route[..n - 1];
                    if emp.alive && emp.occupant.is_none() && same_stairs {
                        // The sibling gun on the same roof: keep our place
                        // on the stairs, just retarget the final post.
                        bot.route = emp.route.clone();
                        bot.route_step = bot.route_step.min(n - 1);
                    } else if emp.alive && emp.occupant.is_none() {
                        bot.route = emp.route.clone();
                        bot.route_step = 0;
                        bot.route_age = 0.0;
                        bot.perch_hold = 30.0;
                        bot.manning = true;
                        stats.crew_climbs += 1;
                    }
                }
            }
        }
        Order::Hold { at } => {
            let d2 = (at.x - pos.x).powi(2) + (at.z - pos.z).powi(2);
            if d2 > 2.2 * 2.2 {
                bot.move_target = Some(at);
            } else {
                bot.move_target = None;
                hold_ground = true;
            }
        }
        Order::Stage { at } => {
            // Form-up: walk to the assigned slot and stand it. The
            // commander lays out the formation; wandering is not part
            // of staging.
            let d2 = (at.x - pos.x).powi(2) + (at.z - pos.z).powi(2);
            if d2 > 2.0 * 2.0 {
                bot.move_target = Some(at);
            } else {
                bot.move_target = None;
            }
        }
        Order::Push { to, dive } => {
            // POTENTIAL FIELD (assault attackers): each unit rolls
            // downhill in an energy landscape. The next flag is the
            // GLOBAL minimum (constant pull), the commander's assigned
            // line slot is a local well (its pull flattens at the
            // bottom, so the unit settles there), and every live enemy
            // is a mild repulsive bump. Nobody "decides" to charge:
            // while the garrison lives, its combined repulsion holds
            // the mass at the battle line; as defenders between the
            // line and the flag die, the barrier sags and the army
            // flows onto the flag because that is now downhill.
            let field_flag = assault
                .filter(|_| f.team == 0 && !dive)
                .map(|a| a.flags[a.front.min(a.flags.len() - 1)].0);
            if let Some(fp) = field_flag {
                // The flag-pull FADES with distance: far out, a man is
                // free to run his own angle of attack (his waypoint `to`
                // is the only strong attractor, so he holds his bearing);
                // as he closes inside ~40m the objective reels him in and
                // he redirects onto the flag. Without this fade the flag
                // pulls every man straight onto the axis from the first
                // step, and the whole fan funnels up the middle.
                // Sharp fade: OFF beyond 26m so the outward leg is fully
                // committed (the man runs to his wide waypoint without
                // the flag bending his path early), snapping ON inside
                // 14m to make the final touch. Between, it ramps.
                let d_fp = ((fp.x - pos.x).powi(2) + (fp.z - pos.z).powi(2)).sqrt();
                let flag_w = 0.85 * (1.0 - ((d_fp - 14.0) / 12.0).clamp(0.0, 1.0));
                let mut g = Vec3::new(fp.x - pos.x, 0.0, fp.z - pos.z).normalize_or_zero() * flag_w;
                let dl = Vec3::new(to.x - pos.x, 0.0, to.z - pos.z);
                g += dl.normalize_or_zero() * (dl.length() / 8.0).min(1.0);
                // Enemy repulsion is what a LONE soldier feels —
                // courage (computed above) dilutes it. This is the
                // conversion mechanism: a massed assault flows through
                // the line's repulsion while a straggler hangs back,
                // so local weight of numbers decides where the army
                // presses, with no discrete trigger anywhere.
                for (_, team, ep, _, alive) in snapshot {
                    if *team == f.team || !alive {
                        continue;
                    }
                    let de = Vec3::new(pos.x - ep.x, 0.0, pos.z - ep.z);
                    let d = de.length();
                    if d < 14.0 && d > 1e-3 {
                        g += de / d * (1.0 - d / 14.0) * 1.05 * courage;
                    }
                }
                // Teammate separation: EVERY ally inside 7m pushes, not
                // just the nearest — this is what keeps a line a line
                // instead of a knot.
                for (e2, team, ap, _, alive) in snapshot {
                    if *e2 == entity || *team != f.team || !alive {
                        continue;
                    }
                    let da = Vec3::new(pos.x - ap.x, 0.0, pos.z - ap.z);
                    let d = da.length();
                    if d < 7.0 && d > 1e-3 {
                        g += da / d * (1.0 - d / 7.0) * 0.9;
                    }
                }
                bot.move_target = Some(pos + g.normalize_or_zero() * 10.0);
            } else {
                // Dive (and non-assault pushes): straight down the well.
                // A fresh (or moved) objective invalidates stale
                // movement.
                let stale = bot
                    .move_target
                    .map_or(true, |mt| (mt.x - to.x).powi(2) + (mt.z - to.z).powi(2) > 30.0 * 30.0);
                // A DIVE goes to the flag itself — the touch radius is
                // 3m, and the old +/-4m jitter parked divers outside it.
                // Plain pushes spread around the objective.
                if dive {
                    bot.move_target = Some(Vec3::new(to.x, 0.0, to.z));
                } else if stale {
                    bot.move_target = Some(Vec3::new(
                        to.x + rng.range(-4.0, 4.0),
                        0.0,
                        to.z + rng.range(-4.0, 4.0),
                    ));
                }
            }
        }
        Order::Skirmish { around } => {
            let stale = bot
                .move_target
                .map_or(true, |mt| (mt.x - around.x).powi(2) + (mt.z - around.z).powi(2) > 45.0 * 45.0);
            if stale {
                bot.move_target = Some(Vec3::new(
                    around.x + rng.range(-6.0, 6.0),
                    0.0,
                    around.z + rng.range(-6.0, 6.0),
                ));
            }
        }
    }

    let has_objective = koth.is_some() || conquest.is_some() || assault.is_some();
    let anchor = match order {
        Order::Push { to, .. } => to,
        Order::Hold { at } | Order::Stage { at } => at,
        Order::Skirmish { around } => around,
        Order::Man { .. } => pos,
    };
    let my_anchor_d = ((anchor.x - pos.x).powi(2) + (anchor.z - pos.z).powi(2)).sqrt();

    // ADVANCE UNDER FIRE: an assault attacker on a Push keeps running his
    // ordered path (the two-leg banzai) and throws on the move — he does
    // NOT stop to duel, seek cover, or hold a pref-band, all of which
    // drag the whole wave into a clump on the road. Grenade-fear (above)
    // still makes him dodge a live nade; this only stops the combat
    // POSITIONING from overwriting the path. His move_target is already
    // set by the Push arm; we just refuse to let the combat code below
    // clobber it.
    // FALLING BACK is the defenders' version: a fort just fell and our
    // post is at the next one, 40m+ away. Without this, survivors
    // fought on in the captured fort — which is the attackers' muster
    // point — and never made it back to the new line.
    // A DIVE presses in every mode: in KOTH/conquest the combat code
    // used to overwrite a diver's path (hold the pref band, duck to
    // cover after each throw), so the flag was never touched.
    let pressing = matches!(order, Order::Push { dive: true, .. })
        || (assault.is_some()
            && ((f.team == 0 && matches!(order, Order::Push { .. })) || (f.team == 1 && my_anchor_d > 40.0)));

    // 2) Acquire the nearest living enemy that's actually my problem:
    // one who is clearly farther from my objective than I am is behind
    // the push — chasing them backward bleeds the attack, so beyond
    // self-defense range they're ignored and the push continues.
    let mut enemy: Option<(Vec3, Vec3)> = None;
    let mut ed = f32::INFINITY;
    for (e, team, p, v, alive) in snapshot {
        if *e == entity || !alive || *team == f.team {
            continue;
        }
        let d = ((p.x - pos.x).powi(2) + (p.z - pos.z).powi(2)).sqrt();
        if has_objective && d > prefs.chase_behind_range {
            let e_anchor_d = ((anchor.x - p.x).powi(2) + (anchor.z - p.z).powi(2)).sqrt();
            if e_anchor_d > my_anchor_d + 4.0 {
                continue; // behind the push and out of self-defense range
            }
        }
        if d < ed {
            ed = d;
            enemy = Some((*p, *v));
        }
    }

    let Some((epos, evel)) = enemy else {
        // Nobody in sight: occasionally take the high ground.
        if !on_route && rng.chance(prefs.perch_chance) && try_pick_route(bot, perches, anchor, pos, rng) {
            return;
        }
        // Otherwise close on the ordered objective (with a little
        // scatter so a squad doesn't stack on one meter).
        if !on_route && !hold_ground && (bot.move_target.is_none() || rng.chance(0.15)) {
            bot.move_target = Some(Vec3::new(
                anchor.x + rng.range(-4.0, 4.0),
                0.0,
                anchor.z + rng.range(-4.0, 4.0),
            ));
        }
        return;
    };
    // Out of sight: sometimes man a vantage point near the objective,
    // else push the objective or hunt toward the enemy.
    if ed > ai_cfg::SIGHT {
        if !on_route && rng.chance(prefs.perch_chance * 0.8) && try_pick_route(bot, perches, anchor, pos, rng) {
            return;
        }
        if !on_route && !hold_ground && (bot.move_target.is_none() || rng.chance(0.3)) {
            bot.move_target = Some(Vec3::new(
                anchor.x + rng.range(-5.0, 5.0),
                0.0,
                anchor.z + rng.range(-5.0, 5.0),
            ));
        }
        return;
    }

    bot.engaged = true;
    f.yaw = (-(epos.x - pos.x)).atan2(-(epos.z - pos.z));

    let eye = pos + Vec3::Y * fcfg::EYE;
    let enemy_eye = epos + Vec3::Y * (fcfg::EYE * 0.8);
    let has_los = los_clear(terrain, blocks, eye, enemy_eye);
    // Lay the look on the arc this throw will take: flat solve with a
    // sight line, a full-fuse lob without, the plain sight line out of
    // throwing range.
    let feet = epos + Vec3::Y * 0.5;
    let preview = if !(ai_cfg::THROW_MIN..=ai_cfg::THROW_MAX).contains(&ed) {
        None
    } else if has_los {
        solve_throw_dir(eye, feet, throw_cfg::BOT_SPEED, false)
    } else {
        let t = (spec(GrenadeType::Frag).fuse - 0.15).clamp(0.8, 2.4);
        Some(solve_throw_for_time(eye, feet, t).normalize_or_zero())
    };
    bot.lining_up = preview.is_some();
    bot.look_pitch = preview.unwrap_or((enemy_eye - eye).normalize_or_zero()).y.clamp(-1.0, 1.0).asin();

    // 3) Throw when ready: cooked direct fire with LOS, or a time-solved
    // lob over cover that arrives just as the fuse runs out.
    let mut held = false;
    if f.cooldown <= 0.0
        && (ai_cfg::THROW_MIN..=ai_cfg::THROW_MAX).contains(&ed)
        && (has_los || ed <= prefs.lob_range)
    {
        let speed = throw_cfg::BOT_SPEED;
        let gtype = if rng.chance(prefs.cluster_chance) {
            GrenadeType::Cluster
        } else {
            GrenadeType::Frag
        };
        let sfuse = spec(gtype).fuse;
        // (The arm's miss, `ai_cfg::AIM_ERR`, is the engine's now —
        // `systems::bot_throw_miss` — so aim true here.)
        let err = 0.0;
        let lead = ed / (speed * 0.7);
        let (ax, az) = (
            epos.x + evel.x * lead * 0.7 + rng.range(-err, err),
            epos.z + evel.z * lead * 0.7 + rng.range(-err, err),
        );
        let aim = Vec3::new(ax, surface_below(terrain, blocks, ax, az, epos.y + 0.6) + 0.5, az);
        let lob = !has_los || rng.chance(prefs.high_arc_chance);
        let mut shot: Option<(Vec3, f32, f32)> = None; // (dir, speed, fuse)
        if lob {
            // Arc timed so the grenade reaches the target as the pin runs
            // out — full fuse, arrival ~0.15s before detonation.
            let t = (sfuse - 0.15).clamp(0.8, 2.4);
            // The grenade inherits 35% of the thrower's velocity
            // (throw_grenade), so solve for the arm's share only — a
            // bot backpedaling while it lobbed fell 3-10m short, and the
            // fuse, timed to the planned arc, burst it overhead.
            let vel = solve_throw_for_time(eye, aim, t) - f.vel * 0.35;
            let s = vel.length();
            if s <= speed * 1.05 && s > 1.0 {
                shot = Some((vel / s, s, sfuse));
            }
        }
        if shot.is_none() && has_los {
            // Flat throw, cooked so it pops shortly after arriving.
            if let Some(dir) = solve_throw_dir(eye, aim, speed, false) {
                let horiz = (dir.x * dir.x + dir.z * dir.z).sqrt().max(0.1);
                let tof = ed / (speed * horiz);
                // Same inherited-velocity correction as the lob.
                let v = dir * speed - f.vel * 0.35;
                let vs = v.length().max(0.1);
                shot = Some((v / vs, vs, (tof + 0.45).clamp(0.6, sfuse)));
            }
        }
        // Never throw onto your own: anyone on the team — the thrower
        // included — inside the blast at the aim point, now or where
        // he'll be when it goes off, holds the throw. Matters most
        // against melee: a big zombie-mode squad lost most of its men to
        // its own grenades landing where the horde was RUNNING.
        let blast = spec(gtype).radius;
        let fuse_t = shot.map_or(0.0, |(_, _, fuse)| fuse.min(2.5));
        let mates_in_blast = snapshot.iter().any(|(_, team, p, v, alive)| {
            *alive && *team == f.team && (p.distance(aim) < blast || (*p + *v * fuse_t).distance(aim) < blast)
        });
        if mates_in_blast {
            shot = None;
            held = true;
        }
        if let Some((dir, s, fuse)) = shot {
            if out.throw(f, eye, dir, s, gtype, fuse) {
                f.cooldown = rng.range(ai_cfg::CD_MIN, ai_cfg::CD_MAX);
                // Duck back behind something while the next pin comes
                // out — unless posted at a station (the post IS cover) or
                // pressing an assault (keep advancing, throw on the move).
                if !hold_ground && !pressing {
                    if let Some(c) = find_cover(terrain, blocks, rng, pos, enemy_eye) {
                        bot.move_target = Some(c);
                    }
                }
                return;
            }
        } else if !hold_ground && !pressing {
            bot.move_target = Some(Vec3::new(epos.x, 0.0, epos.z));
        }
    }

    // CLOSE QUARTERS: an enemy too close to nade without catching
    // yourself — or one the throw is held on because mates are in the
    // blast — gets fists, whatever the order. Holding a post or pressing
    // a path while he eats the man beside you is not a thing anyone does.
    if !on_route && (ed < ai_cfg::THROW_MIN || (held && ed < ai_cfg::CLOSE_QUARTERS)) {
        bot.move_target = Some(Vec3::new(epos.x, 0.0, epos.z));
        return;
    }

    // Station holders fight from where they stand.
    if hold_ground {
        return;
    }

    // Pressing the assault: the throw above already happened on the move;
    // now hold the ordered path instead of dueling for position. This is
    // what keeps the two-leg banzai a real manoeuvre instead of a clump.
    if pressing {
        return;
    }

    // 4) Movement — unless committed to a vantage route (throwing above
    // still happens en route and from the roof).
    if on_route {
        return;
    }
    if f.cooldown > prefs.hide_after_throw {
        // Reloading: get out of the enemy's sight line.
        if has_los {
            if let Some(c) = find_cover(terrain, blocks, rng, pos, enemy_eye) {
                bot.move_target = Some(c);
            } else if ed < prefs.pref_min {
                let away = Vec3::new(pos.x - epos.x, 0.0, pos.z - epos.z).normalize_or_zero();
                bot.move_target = Some(pos + away * 10.0);
            }
        } else {
            // Already hidden — hold position.
            bot.move_target = None;
        }
        return;
    }

    // Ready (or nearly): a Push order presses its objective when the
    // pin is fresh — fighting ON the point beats fighting for position.
    if let Order::Push { to, .. } = order {
        if rng.chance(prefs.push_when_ready) {
            let d = ((to.x - pos.x).powi(2) + (to.z - pos.z).powi(2)).sqrt();
            if d < 40.0 {
                bot.move_target = Some(Vec3::new(
                    to.x + rng.range(-2.0, 2.0),
                    0.0,
                    to.z + rng.range(-2.0, 2.0),
                ));
                return;
            }
        }
    }

    if !has_los && ed > prefs.lob_range {
        // Can't even lob from here; push toward the enemy to regain an angle.
        bot.move_target = Some(Vec3::new(
            (pos.x + epos.x) * 0.5 + rng.range(-4.0, 4.0),
            0.0,
            (pos.z + epos.z) * 0.5 + rng.range(-4.0, 4.0),
        ));
    } else if ed > prefs.pref_max {
        bot.move_target = Some(Vec3::new(epos.x, 0.0, epos.z));
    } else if ed < prefs.pref_min {
        let away = Vec3::new(pos.x - epos.x, 0.0, pos.z - epos.z).normalize_or_zero();
        bot.move_target = Some(pos + away * 12.0);
    } else if has_los && (bot.move_target.is_none() || rng.chance(0.35)) {
        let px = -(epos.z - pos.z) / ed;
        let pz = (epos.x - pos.x) / ed;
        let s = if rng.chance(0.5) { 1.0 } else { -1.0 };
        bot.move_target = Some(Vec3::new(pos.x + px * 9.0 * s, 0.0, pos.z + pz * 9.0 * s));
    }
}


/// Pick a rooftop route whose vantage is near `anchor` and whose entrance
/// is near the bot. Returns true if one was adopted.
fn try_pick_route(bot: &mut Bot, perches: &Perches, anchor: Vec3, pos: Vec3, rng: &mut Rng) -> bool {
    let mut best: Option<(f32, &Vec<Vec3>)> = None;
    for r in &perches.0 {
        let top = r[r.len() - 1];
        let da = (top.x - anchor.x).powi(2) + (top.z - anchor.z).powi(2);
        let ds = (r[0].x - pos.x).powi(2) + (r[0].z - pos.z).powi(2);
        if da < 45.0 * 45.0 && ds < 55.0 * 55.0 && best.map_or(true, |(b, _)| da < b) {
            best = Some((da, r));
        }
    }
    if let Some((_, r)) = best {
        bot.route = r.clone();
        bot.route_step = 0;
        bot.route_age = 0.0;
        bot.perch_hold = rng.range(8.0, 16.0);
        true
    } else {
        false
    }
}

/// Sample points around `pos` and return one the enemy can't see (walls,
/// buildings, and crater rims all count). Prefers nearby spots.
fn find_cover(terrain: &Terrain, blocks: &BlockStore, rng: &mut Rng, pos: Vec3, enemy_eye: Vec3) -> Option<Vec3> {
    let mut best: Option<(f32, Vec3)> = None;
    for _ in 0..10 {
        let a = rng.range(0.0, std::f32::consts::TAU);
        let r = rng.range(2.5, 7.5);
        let cx = pos.x + a.cos() * r;
        let cz = pos.z + a.sin() * r;
        let cy = terrain.height_at(cx, cz);
        let head = Vec3::new(cx, cy + fcfg::EYE, cz);
        if los_clear(terrain, blocks, head, enemy_eye) {
            continue; // still visible — not cover
        }
        let cost = r;
        if best.map_or(true, |(bc, _)| cost < bc) {
            best = Some((cost, Vec3::new(cx, 0.0, cz)));
        }
    }
    best.map(|(_, c)| c)
}

#[allow(clippy::too_many_arguments)]
fn steer(f: &mut Fighter, bot: &mut Bot, pos: Vec3, prefs: &AiPrefs, terrain: &Terrain, blocks: &BlockStore, crowd: Option<(Vec3, f32)>, at_post: bool, dt: f32, stats: &mut Stats, out: &mut Out) {
    // Vantage routes: walk the waypoint chain (mantling carries us up the
    // stairs), then hold the roof until the timer runs out.
    if !bot.route.is_empty() {
        bot.route_age += dt;
        let max_age = if bot.manning { 45.0 } else { 26.0 };
        if bot.route_age > max_age {
            if bot.manning {
                stats.crew_expired += 1;
            }
            bot.route.clear();
            bot.manning = false;
            return;
        }
        if bot.route_step >= bot.route.len() {
            bot.perch_hold -= dt;
            if bot.perch_hold <= 0.0 {
                bot.route.clear();
                bot.manning = false;
            }
            f.wish_speed = 0.0;
            return;
        }
        // Fell off the ramp (knocked or shouldered off its open side):
        // well below the waypoint we last reached means the stairs are
        // behind us — walk back to the foot rather than pressing into
        // the gangway's flank forever.
        let t = bot.route[bot.route_step];
        let dx = t.x - pos.x;
        let dz = t.z - pos.z;
        let horiz = (dx * dx + dz * dz).sqrt();
        // (The ramp is 1:1, so on it the rise left to the next waypoint
        // tracks the run left; a rise well beyond the run means we're
        // beside the stairs, not on them.)
        if bot.route_step > 0 && (pos.y < bot.route[bot.route_step - 1].y - 1.4 || t.y - pos.y > horiz + 1.5) {
            bot.route_step = 0;
        }
        let t = bot.route[bot.route_step];
        let dx = t.x - pos.x;
        let dz = t.z - pos.z;
        let horiz = (dx * dx + dz * dz).sqrt();
        // The last step of a crew route is the gunner's post: it must be
        // stood on, not passed within 1.3m — the seat only accepts a man
        // within 2m of the launcher and the post is already 1.1m off it.
        let reach = if bot.manning && bot.route_step + 1 == bot.route.len() { 0.5 } else { 1.3 };
        // The stair foot counts from above too: whatever we're standing
        // on over it, the climb starts here.
        let above_ok = if bot.route_step == 0 { 4.0 } else { 1.6 };
        if horiz < reach && t.y - pos.y < 1.6 && pos.y - t.y < above_ok {
            bot.route_step += 1;
            if bot.manning && bot.route_step == bot.route.len() {
                stats.crew_arrived += 1;
                stats.crew_climb_secs += bot.route_age;
                stats.crew_climb_max = stats.crew_climb_max.max(bot.route_age);
            }
            if bot.manning && ai_trace() {
                eprintln!("DBG manning step {}/{}", bot.route_step, bot.route.len());
            }
        } else {
            bot.move_target = Some(t);
            // Standing under (or over) an unreachable waypoint parks the
            // bot with wish 0 — invisible to the velocity-based stuck
            // detector, so count it as stuck explicitly.
            if horiz < 1.3 {
                bot.stuck += dt;
            }
        }
        // Give up if we can't make progress (rubble ate the stairs).
        if bot.stuck > 3.0 {
            if bot.manning {
                stats.crew_stuck += 1;
                if std::env::var_os("CREW_TRACE").is_some() {
                    let w = bot.route[bot.route_step.min(bot.route.len() - 1)];
                    eprintln!(
                        "CREW_STUCK step {}/{} pos=({:.1},{:.1},{:.1}) wp=({:.1},{:.1},{:.1}) dy={:.1} vel={:.1} wp_block_below={} head_block={}",
                        bot.route_step, bot.route.len(), pos.x, pos.y, pos.z, w.x, w.y, w.z, w.y - pos.y,
                        Vec2::new(f.vel.x, f.vel.z).length(),
                        blocks.has(w.x.floor() as i32, w.y.floor() as i32 - 1, w.z.floor() as i32),
                        blocks.has(pos.x.floor() as i32, (pos.y + 1.9).floor() as i32, pos.z.floor() as i32),
                    );
                }
            }
            if bot.manning && ai_trace() {
                eprintln!("DBG manning STUCK at step {}/{}", bot.route_step, bot.route.len());
            }
            bot.route.clear();
            bot.manning = false;
            bot.stuck = 0.0;
        }
    }
    // (No target doesn't reset the progress clock: the stuck re-plan
    // below drops it every 2s, and a new goal resets the clock anyway.)
    let Some(t) = bot.move_target else {
        f.wish_speed = 0.0;
        // Standing still in a knot (holding cover, waiting on a reload):
        // ease apart. Posts are exempt — a gunner shoved off his seat
        // abandons the gun.
        if let Some((away, k)) = crowd.filter(|_| !at_post && bot.route.is_empty()) {
            if k > 0.35 && !walled(blocks, pos, away) {
                f.wish_dir = away;
                f.wish_speed = fcfg::BOT_SPEED * 0.6 * k;
            }
        }
        return;
    };
    let dx = t.x - pos.x;
    let dz = t.z - pos.z;
    let d = (dx * dx + dz * dz).sqrt();
    if Vec2::new(t.x - bot.goal.x, t.z - bot.goal.z).length() > 2.0 || d < bot.goal_best - 1.0 {
        if Vec2::new(t.x - bot.goal.x, t.z - bot.goal.z).length() > 2.0 {
            bot.goal = t;
        }
        bot.goal_best = d;
        bot.no_progress = 0.0;
    } else {
        bot.no_progress += dt;
    }
    // On a route, a waypoint isn't reached just because it's within
    // 1.2m: one still a step above/below, or a gunner's post that must
    // be stood on, parked bots short of it forever. Keep pressing in
    // (mantle/climb carry us up the stair).
    // On a route the waypoint logic above decides arrival; steering only
    // gives up when we're practically standing on the point.
    let climbing = !bot.route.is_empty() && d > 0.3;
    if d < 1.2 && !climbing {
        bot.move_target = None;
        f.wish_speed = 0.0;
        return;
    }
    let mut dir = Vec3::new(dx / d, 0.0, dz / d);
    // A wall between us and the goal: plan the way round (out the door,
    // round the block) and walk it. Local detours are the fallback when
    // there's no plan. A goal that wandered off the plan's end replans.
    bot.path_cd -= dt;
    if !bot.route.is_empty() {
        bot.path.clear();
    }
    let drift = Vec2::new(t.x - bot.path_goal.x, t.z - bot.path_goal.z).length();
    if drift > 3.0 {
        bot.path.clear();
    }
    if bot.route.is_empty() && bot.path_cd <= 0.0 && (bot.path.is_empty() || drift > 2.0) && walled(blocks, pos, dir) {
        bot.path = nav::find_path(terrain, blocks, pos, t).unwrap_or_default();
        stats.path_plans += 1;
        stats.path_fails += bot.path.is_empty() as u64;
        bot.path_goal = t;
        bot.path_cd = 1.0;
    }
    while bot.path.first().is_some_and(|w| Vec2::new(w.x - pos.x, w.z - pos.z).length() < 0.8) {
        bot.path.remove(0);
    }
    let on_path = if let Some(w) = bot.path.first() {
        dir = Vec3::new(w.x - pos.x, 0.0, w.z - pos.z).normalize_or_zero();
        true
    } else {
        false
    };
    // Spread out: splash damage punishes bunching, so teammates repel —
    // hardest when nearly touching. Suspended on stair routes (they need
    // precision) and when converging on a touch (last few meters).
    if bot.route.is_empty() && d > 3.0 {
        if let Some((away, k)) = crowd {
            let w = prefs.spacing_push * k;
            dir = (dir * (1.0 - w) + away * w).normalize_or_zero();
            if dir.length_squared() < 1e-4 {
                dir = away;
            }
        }
    }
    // Committed wall detours: once a deflection is chosen, follow it for
    // a beat (preferring the same side as last time) — this walks bots
    // along facades to doors and corners instead of jittering into them.
    if on_path {
        bot.detour_time = 0.0;
    } else if bot.detour_time > 0.0 {
        bot.detour_time -= dt;
        if !walled(blocks, pos, bot.detour_dir) {
            dir = bot.detour_dir;
        } else {
            bot.detour_time = 0.0;
        }
    }
    if !on_path && bot.detour_time <= 0.0 && walled(blocks, pos, dir) {
        if bot.detour_sign == 0.0 {
            bot.detour_sign = 1.0;
        }
        let s0 = bot.detour_sign;
        let mut found = false;
        for ang in [0.7 * s0, -0.7 * s0, 1.2 * s0, -1.2 * s0, 1.8 * s0, -1.8 * s0, 2.4 * s0, -2.4 * s0] {
            let (s, c) = ang.sin_cos();
            let cand = Vec3::new(dir.x * c - dir.z * s, 0.0, dir.x * s + dir.z * c);
            if !walled(blocks, pos, cand) {
                bot.detour_dir = cand;
                bot.detour_time = 0.65;
                bot.detour_sign = ang.signum();
                dir = cand;
                found = true;
                break;
            }
        }
        if !found {
            // Boxed in: back straight out of the pocket.
            bot.detour_dir = -dir;
            bot.detour_time = 0.5;
            dir = -dir;
        }
    }
    // (Vaulting/climbing happens in fighter physics now — mantle for
    // 1-high, slow climb for 2-high — shared with the player.)
    f.wish_dir = dir;
    // Double-time to the front when not in a fight.
    f.wish_speed = if bot.engaged { fcfg::BOT_SPEED } else { fcfg::BOT_SPEED * 1.35 };
    // Face the direction of travel unless squared up with an enemy.
    if !bot.engaged {
        f.yaw = (-dx).atan2(-dz);
    }
    // Hop over rubble when stuck; give up on the target if stuck too
    // long. Stuck = under a metre of ground covered since the clock
    // started, not low speed: a bot jittering against a wall is fast.
    let covered = Vec2::new(pos.x - bot.stuck_from.x, pos.z - bot.stuck_from.z).length();
    if covered < 1.0 {
        bot.stuck += dt;
        if bot.stuck > 0.5 && f.on_ground {
            out.jump = true;
        }
        if bot.stuck > 2.0 {
            bot.move_target = None;
            bot.path.clear();
            bot.stuck = 0.0;
            bot.stuck_from = pos;
        }
    } else {
        bot.stuck = 0.0;
        bot.stuck_from = pos;
    }
}
