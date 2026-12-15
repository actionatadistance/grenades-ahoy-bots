//! ANVIL's SOLDIER, forked from the house executor (`classic::executor`)
//! as a motor library — paths, stairs, ballistics, reflexes — keeping to
//! the same capabilities (`ai_cfg`: recovery, sight, reach; the aim error
//! the engine now applies itself). What anvil changes is strategy: its
//! own `prefs` and combat choices.
//!
//! Movement corrections found on traces against the sparring partner
//! (`MAN_TRACE`): a diver never detours up a vantage route, and a posted
//! man never wanders off his post up one; one man a roof; a diver plans
//! whenever his straight line is shut, and anyone knocked off his plan
//! with the next waypoint behind a wall plans again; routes are ANVIL's
//! (`route`), where a step up onto a block costs what the vault costs.
//!
//! The house executor's notes: each soldier carries out his order (`commander`)
//! with local reflexes — flee live grenades, use buildings and craters as
//! cover while reloading, peek or lob over walls to attack, punch what's
//! at arm's length or in the way, hunt when out of sight. It works on a
//! scratch copy of each body (`Unit::body`), the way the engine will see
//! it, and what he does goes out as his `FighterCmd`.

use std::collections::BTreeMap;

use bevy::prelude::*;

use super::super::classic::commander::Order;
use super::super::classic::prefs::{self as house_prefs, AiPrefs};
use super::super::classic::Bot;
use crate::core::blocks::BlockStore;
use crate::core::brain::{FighterCmd, InfantryCtx, InfantryView, Seen, ThrowCmd};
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

/// Anvil's strategy knobs: the house's, then anvil's own per mode, then
/// any `ANVIL_P_<knob>` override (`anvil::knob`, for tuning runs).
fn prefs(mode: crate::core::config::GameMode, team: u8) -> AiPrefs {
    use crate::core::config::GameMode;
    let mut p = *house_prefs::prefs(mode, team);
    match mode {
        // TDM vs the house, 16 seeds both ways: no clusters (23-8 alone —
        // a cluster costs a longer recovery for a smaller burst), lobs
        // over the top 70% of the time, twice the spacing (all three:
        // 31-1, kills 1.19); spacing 18 (32-0, 1.26).
        GameMode::Deathmatch => {
            p.cluster_chance = 0.0;
            p.high_arc_chance = 0.7;
            p.spacing = 18.0;
            // NEVER DUCK OUT TO RELOAD: the house sends a man who's just
            // thrown off to cover until his arm is nearly ready. Against
            // quartz's new version our men took 96% of their damage on
            // the move and stood (in cover) 22% of the time, its men 2%;
            // the run to cover was the exposure, and the man was out of
            // the fight while it lasted. Kept fighting through the
            // reload (2.0: longer than any cooldown): TDM vs it, 16 seeds
            // both ways, 1-30-1 -> 12-20 (kill ratio 0.65 -> 0.89) and
            // 1-31 -> 7-24-1 (0.65 -> 0.89); 0.8 0.80; hiding longer
            // (0.1, 0) 0.43 / 0.39.
            p.hide_after_throw = 2.0;
        }
        // KOTH with TDM's first set: 25-7, hold 1.67 (from 1.41).
        GameMode::Koth => {
            p.cluster_chance = 0.0;
            p.high_arc_chance = 0.7;
            p.spacing = 12.0;
        }
        // Zombie squad vs the house horde, 32 seeds: flat throws only
        // (a lob hangs 2.4s over a zombie running at 8.6 m/s) — 22 won
        // where the house squad won 19.
        GameMode::Zombie if team == 0 => p.high_arc_chance = 0.0,
        // (Conquest with the KOTH set lost 8-24: its own sweep decides.)
        _ => {}
    }
    let k = |name: &str, v: f32| super::knob(team, &format!("P_{name}"), v);
    p.pref_min = k("pref_min", p.pref_min);
    p.pref_max = k("pref_max", p.pref_max);
    p.lob_range = k("lob_range", p.lob_range);
    p.cluster_chance = k("cluster_chance", p.cluster_chance);
    p.high_arc_chance = k("high_arc_chance", p.high_arc_chance);
    p.hide_after_throw = k("hide_after_throw", p.hide_after_throw);
    p.push_when_ready = k("push_when_ready", p.push_when_ready);
    p.spacing = k("spacing", p.spacing);
    p.perch_chance = k("perch_chance", p.perch_chance);
    p.chase_behind_range = k("chase_behind_range", p.chase_behind_range);
    p
}

/// `ARM_TRACE`: tally what each ready arm did (cooling, waiting, threw,
/// held: nobody in reach / no clear arc / too little / mates) per side,
/// printed every 100s of game time.
fn arm_trace(team: u8, state: usize, dt: f32) {
    use std::sync::Mutex;
    static T: Mutex<[[f64; 7]; 2]> = Mutex::new([[0.0; 7]; 2]);
    static CLOCK: Mutex<[f32; 2]> = Mutex::new([0.0; 2]);
    if super::knob(team, "ARM_TRACE", 0.0) <= 0.0 {
        return;
    }
    let mut t = T.lock().unwrap();
    t[team as usize][state] += dt as f64;
    let mut c = CLOCK.lock().unwrap();
    c[team as usize] += dt / 8.0;
    if c[team as usize] >= 100.0 {
        c[team as usize] = 0.0;
        let r = t[team as usize];
        let sum: f64 = r.iter().sum();
        eprintln!(
            "ARM team={team} cooling {:.0}% waiting {:.0}% threw {:.1}% | held: none-in-reach {:.0}% no-arc {:.0}% too-little {:.0}% mates {:.0}%",
            100.0 * r[0] / sum, 100.0 * r[1] / sum, 100.0 * r[2] / sum, 100.0 * r[3] / sum, 100.0 * r[4] / sum, 100.0 * r[5] / sum, 100.0 * r[6] / sum
        );
    }
}

/// `ARM_TRACE`: where the nearest enemy was when a ready arm had nobody
/// in reach — none known, too close, known but stale, or how far out.
fn reach_trace(team: u8, near: Option<(f32, f32)>) {
    use std::sync::Mutex;
    static H: Mutex<[[u64; 7]; 2]> = Mutex::new([[0; 7]; 2]);
    if super::knob(team, "ARM_TRACE", 0.0) <= 0.0 {
        return;
    }
    let mut h = H.lock().unwrap();
    let k = match near {
        None => 0,
        Some((d, _)) if d < 7.5 => 1,
        Some((d, age)) if d < 43.0 && age >= 1.0 => 2,
        Some((d, _)) if d < 47.0 => 3,
        Some((d, _)) if d < 60.0 => 4,
        Some((d, _)) if d < 85.0 => 5,
        Some(_) => 6,
    };
    h[team as usize][k] += 1;
    let r = h[team as usize];
    let n: u64 = r.iter().sum();
    if n % 2000 == 0 {
        eprintln!("REACH team={team} none-known {} too-close {} stale {} 43-47m {} 47-60m {} 60-85m {} 85m+ {}", r[0], r[1], r[2], r[3], r[4], r[5], r[6]);
    }
}

/// Cached AI_TRACE env check — env lookups are not free in hot loops.
fn ai_trace() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("AI_TRACE").is_ok())
}

/// A route there: ANVIL's (a step up onto a block costs `ROUTE_STEP`
/// tenths of a metre) or, with `ROUTE` off, the engine's.
fn way(terrain: &Terrain, blocks: &BlockStore, pos: Vec3, t: Vec3, team: u8) -> Vec<Vec3> {
    if super::knob(team, "ROUTE", 1.0) > 0.0 {
        super::route::plan(terrain, blocks, pos, t, super::knob(team, "ROUTE_STEP", 50.0) as u32).unwrap_or_default()
    } else {
        nav::find_path(terrain, blocks, pos, t).unwrap_or_default()
    }
}

/// Late in the hill-holder's reinforcement cycle (`K_LATE` s or less to
/// his next wave; 0: always): the contender knobs (`K_ATT_*`) apply only
/// then. Against quartz's hill 40% of our takes came in the last 2s of
/// its 8s cycle, when its screen was thinnest (7.2 alive after the wave,
/// 4.2 before the next). THE LATE DASH (3s, with `K_ATT_FEAR` 0 and
/// `K_ATT_DASH` 15): in those last seconds a contender doesn't hop from
/// lobs, and one within 15m of an open flag runs onto it. Our takes of
/// its hill per minute it held, 64 games a set: 0.48 -> 0.71, 0.57 ->
/// 0.66, 0.60 -> 0.60 (seeds 26000/27000/28000), and against its new
/// version 0.52 -> 0.62 (hold 88 -> 110 min, 5-59 -> 10-54); vs the
/// house 32-0 either way.
fn late(team: u8, wave_timer: f32) -> bool {
    let l = super::knob(team, "K_LATE", 3.0);
    l <= 0.0 || wave_timer < l
}

fn man_trace() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("ANVIL_MAN_TRACE").is_ok())
}

/// Every soldier of the side, this tick.
pub fn think(
    bots: &mut BTreeMap<Entity, Bot>,
    orders: &BTreeMap<Entity, Order>,
    arm_wait: &mut BTreeMap<Entity, f32>,
    dodged: &mut BTreeMap<Entity, (Vec3, f32)>,
    est: &BTreeMap<Entity, (f32, f32)>,
    healing: &mut BTreeMap<Entity, bool>,
    cover: &mut BTreeMap<Entity, (Vec3, f32)>,
    nades: &[super::infantry::Nade],
    pending: &mut Vec<(Entity, Vec3, f32)>,
    clock: f32,
    bursts: &[(Vec3, f32)],
    view: &InfantryView,
    ctx: &mut InfantryCtx,
) -> Vec<(Entity, FighterCmd)> {
    let dt = view.dt;
    let (terrain, blocks, spawns, perches, emplacements) = (view.terrain, view.blocks, view.spawns, view.perches, view.emplacements);
    let snapshot: Vec<(Entity, u8, Vec3, Vec3, bool)> = view.fighters.iter().map(|s| (s.e, s.team, s.pos, s.vel, s.alive)).collect();
    let dangers = &view.grenades;
    // Objective only matters while the match is live.
    let objective = view.koth.filter(|k| k.winner.is_none());
    let cq = view.conquest.filter(|c| c.winner.is_none());
    let asx = view.assault.filter(|a| a.winner.is_none());
    let mut cmds = Vec::new();
    let prefs = &prefs(view.mode, view.team);
    let tick_throw = super::knob(view.team, "TICK_THROW", 0.0) > 0.0;
    let own_arm = super::knob(view.team, "ARM", 1.0) > 0.0;
    pending.retain(|p| p.2 > clock);
    let herd_now = pending.clone();
    // The enemy's gun crews: whoever sits at a live rocket mount that
    // isn't one of ours.
    let gunners: Vec<Entity> = view
        .emplacements
        .0
        .iter()
        .filter(|em| em.alive)
        .filter_map(|em| em.occupant)
        .filter(|o| !view.units.iter().any(|u| u.e == *o))
        .collect();
    let protect_hp = super::knob(view.team, "ARM_PROTECT_HP", 60.0);
    let wounded: Vec<Vec3> = view.units.iter().filter(|u| u.body.alive && !u.zombie && u.body.hp < protect_hp).map(|u| u.pos).collect();
    let arm = super::arm::Arm {
        terrain: view.terrain,
        blocks: view.blocks,
        dt: view.dt,
        lead: super::knob(view.team, "ARM_LEAD", 0.3),
        min_value: super::knob(view.team, "ARM_MIN", 3.0),
        max_age: super::knob(view.team, "ARM_AGE", 1.0),
        reach: super::knob(view.team, "ARM_REACH", 58.0),
        // THE MAN WALKING ONTO OUR HILL (`K_ARM_HOLD`): holding, the hill
        // flips to one of his alone on the flag — on the KOTH trace a lone
        // 61hp man walked 21m onto it in 3s past five of ours within 10m.
        // Our men weigh his men by how near the flag they are (`objective`).
        // (Off: KOTH vs quartz, 64 games, hold 5325 -> 5021 at 2, 5447 at
        // 6; wins 8 -> 3 / 1.)
        objective: view
            .koth
            .filter(|k| k.owner == Some(view.team) && k.winner.is_none())
            .map(|k| (k.flag_pos, super::knob(view.team, "K_ARM_HOLD", 0.0)))
            .filter(|o| o.1 > 0.0)
            .or_else(|| {
                view.koth
                    .map(|k| k.flag_pos)
                    .or_else(|| view.assault.map(|a| a.flags[a.front.min(a.flags.len() - 1)].0))
                    .map(|o| (o, super::knob(view.team, "ARM_OBJ", 0.0)))
                    .filter(|o| o.1 > 0.0)
            }),
        siege: view
            .koth
            .filter(|k| k.winner.is_none() && k.owner.is_some_and(|o| o != view.team))
            // (`ARM_SIEGE_LATE` s: only that late in his revive wave, so
            // the man on the flag falls just before the late dash opens
            // and his dead come back at his edge, not on the hill. Off: at
            // 6s, siege 2, our take rate per minute of his hold 0.62 ->
            // 0.62 (0.64 within 25m), 64 games, seeds 26000.)
            .filter(|k| {
                let l = super::knob(view.team, "ARM_SIEGE_LATE", 0.0);
                l <= 0.0 || k.wave_timer < l
            })
            .map(|k| (k.flag_pos, super::knob(view.team, "ARM_SIEGE", 0.0)))
            .filter(|s| s.1 > 0.0),
        siege_r: super::knob(view.team, "ARM_SIEGE_R", 999.0),
        est: Some(est).filter(|_| super::knob(view.team, "ARM_FINISH", 0.0) > 0.0),
        finish: super::knob(view.team, "ARM_FINISH", 0.0),
        // At the chest: a pass within 1.3m trips the proximity fuse, and a
        // burst at chest height is nearer him than one on the ground (TDM
        // vs quartz, 16 seeds: kills 328 -> 413).
        height: super::knob(view.team, "ARM_HEIGHT", 0.9),
        dodge: super::knob(view.team, "ARM_DODGE", 0.0),
        pending: &herd_now,
        clock,
        herd: super::knob(view.team, "ARM_HERD", 0.0),
        deny: super::knob(view.team, "ARM_DENY", 0.0),
        deny_est: Some(est),
        touch: super::knob(view.team, "ARM_TOUCH", 0.0),
        gunners: &gunners,
        gunner_w: super::knob(view.team, "ARM_GUNNER", 5.0),
        wounded: &wounded,
        protect: super::knob(view.team, "ARM_PROTECT", 0.0),
        protect_r: super::knob(view.team, "ARM_PROTECT_R", 25.0),
    };
    // Every touch point in play (KOTH flag, conquest points, the assault front).
    let objectives: Vec<Vec3> = view
        .koth
        .map(|k| k.flag_pos)
        .into_iter()
        .chain(view.conquest.iter().flat_map(|c| c.points.iter().map(|p| p.pos)))
        .chain(view.assault.map(|a| a.flags[a.front.min(a.flags.len() - 1)].0))
        .collect();
    let foes: Vec<Seen> = view.fighters.iter().filter(|s| s.team != view.team).copied().collect();
    // `SEE_TRACE`: twice a second, what the side's picture has on a
    // held flag — enemies within 4m of it, and the freshest sighting.
    if let Some(k) = view.koth.filter(|_| super::knob(view.team, "SEE_TRACE", 0.0) > 0.0) {
        if ((clock - view.dt) / 0.5).floor() != (clock / 0.5).floor() {
            let on: Vec<f32> = foes.iter().filter(|e| e.alive && Vec2::new(e.pos.x - k.flag_pos.x, e.pos.z - k.flag_pos.z).length() < 4.0).map(|e| e.age).collect();
            eprintln!("SEE t={clock:.1} team={} owner={} on={} age={:.1}", view.team, k.owner.map_or(-1, |o| o as i32), on.len(), on.iter().copied().fold(99.0, f32::min));
        }
    }
    let mates: Vec<Seen> = view.fighters.iter().filter(|s| s.team == view.team).copied().collect();
    let lead_k = super::knob(view.team, "LEAD_K", if matches!(view.mode, crate::core::config::GameMode::Zombie) { -1.0 } else { 0.3 });

    // Vantage points already taken or being climbed to: one man a roof
    // (`PERCH_ONE`) — the house let every man near a post pick the same
    // best perch, and the assault reserve stood three deep on one roof.
    let claimed: Vec<Vec3> = if super::knob(view.team, "PERCH_ONE", 1.0) > 0.0 { bots.values().filter_map(|b| b.route.last().copied()).collect() } else { Vec::new() };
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
        bot.think -= dt;
        bot.melee_cd -= dt;
        // The arm just came ready (`TICK_THROW`): decide now rather than
        // at the next think — a brain may decide as often as it likes
        // (ruling 5); the engine caps what a decision can do.
        if tick_throw && !zombie && f.cooldown <= 0.0 && f.cooldown > -dt * 1.5 {
            bot.think = 0.0;
        }
        if bot.think <= 0.0 {
            bot.think = rng.range(ai_cfg::THINK_MIN, ai_cfg::THINK_MAX);
            if zombie {
                let node = view.zombie.map(|z| z.nodes[z.target]);
                hunt(&mut f, bot, pos, &snapshot, node, terrain, perches, rng, stats);
            } else {
                decide(
                    entity, &mut f, bot, pos, prefs, order, &snapshot, dangers, rng, terrain, blocks, spawns, objective, cq, asx,
                    perches, &claimed, emplacements, stats, &mut out, lead_k, own_arm,
                );
            }
        }
        // Anti-clump: summed repulsion from EVERY living teammate inside
        // spacing range (unit away-direction, strength 0..1). Nearest-
        // mate-only let a knot of five stay a knot: each man's nearest
        // neighbour pushed him into the next one.
        // It's splash insurance, so only with an enemy fresh in the
        // picture inside `SPACE_R` (0: always): on the KOTH race trace
        // the push shoved the runners off the street into the gardens
        // and the pack strung out 30m, while the sparring partner's ran
        // the street as one column and got there together.
        let space_r = super::knob(view.team, "SPACE_R", 0.0);
        let threatened = space_r <= 0.0 || foes.iter().any(|e| e.alive && e.age < 3.0 && Vec2::new(e.pos.x - pos.x, e.pos.z - pos.z).length() < space_r);
        // (And in the KOTH race, `K_RACE_SPACING`: the runners' pushing
        // apart strung them out 30m along the way in.)
        let spacing = if view.koth.is_some_and(|k| k.owner.is_none()) { super::knob(view.team, "K_RACE_SPACING", prefs.spacing) } else { prefs.spacing };
        let mut push = Vec3::ZERO;
        for (e, team, p, _, alive) in &snapshot {
            if *e == entity || !alive || *team != f.team || !threatened {
                continue;
            }
            let away = Vec3::new(pos.x - p.x, 0.0, pos.z - p.z);
            let d = away.length();
            if d < spacing && d > 1e-3 {
                push += away / d * (1.0 - d / spacing);
            }
        }
        let crowd: Option<(Vec3, f32)> =
            (push.length_squared() > 1e-6).then(|| (push.normalize(), push.length().min(1.0)));
        // A man posted on an objective's touch circle (the KOTH flag's
        // sentry, an assault flag guard) isn't eased apart from his mates
        // (`POST_FIRM`): on the KOTH hold trace our revive wave put the
        // dead back 2.5-6m round the flag, inside KOTH's 12m spacing, and
        // the push walked the sentry to the circle's edge and off it —
        // he stood a median 2-3m from the flag where the sparring
        // partner's stood 1m, and the hill fell while he was off it.
        // Off: KOTH vs quartz hold 5325 -> 3978 over 64 games (seeds
        // 20000+), 2 wins where 8 — the push is splash insurance for him
        // too: unpushed he stood among the revived, under one burst.
        let firm = super::knob(view.team, "POST_FIRM", 0.0) > 0.0
            && matches!(order, Order::Hold { at } if objectives.iter().any(|o| Vec2::new(o.x - at.x, o.z - at.z).length() < 3.0));
        let crowd = if firm { None } else { crowd };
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
        // A man diving for a flag from afar plans his way there before he
        // sets off (`PLAN_DIVE`) — the house planned only once he'd walked
        // into a wall, and a race across the town is lost at every house.
        // Close in, he plans whenever the straight line to it is shut
        // (`PLAN_SHUT`) — the steering only planned on a wall at the
        // knee, and from a crater at a fort's foot the wall is above the
        // knee: he pressed into it a pace from the gate.
        if let (Order::Push { dive: true, .. }, Some(t)) = (order, bot.move_target) {
            let far = Vec2::new(t.x - pos.x, t.z - pos.z).length() > 20.0;
            if super::knob(view.team, "PLAN_DIVE", 1.0) > 0.0
                && bot.route.is_empty()
                && bot.path.is_empty()
                && bot.path_cd <= 0.0
                && (far || (super::knob(view.team, "PLAN_SHUT", 1.0) > 0.0 && !open_line(terrain, blocks, pos, t)))
            {
                bot.path = way(terrain, blocks, pos, t, f.team);
                bot.path_goal = t;
                bot.path_cd = 1.0;
                stats.path_plans += 1;
            }
        }
        // HURT (`HURT`, `HEAL`, `SAFE`): a grenade can't kill a fresh man,
        // so a kill is the third or fourth hit on one who stayed in the
        // fight (against the sparring partner 3-5 hits inside 2.5-8s
        // before every death; it healed 2.5x what anvil healed). A man
        // below `HURT` backs off to `SAFE` from every enemy fresh in the
        // picture and holds there, still throwing, until he's healed to
        // `HEAL` (the engine heals after 6s unhurt). Divers, posted men
        // and the zombie squad (it must gather on a node) stay. (60 with
        // `TOUCH`: TDM vs quartz 0.88 -> 1.00, 0.86 -> 0.91.)
        // Assault ATTACKERS (`AS_HURT`, default never) don't: a dead one
        // is back from the last flag taken in about the time healing
        // takes, and his death scores nothing. On the trace against
        // quartz's defense the attack out-killed it 2.5 to 1 from 50-75m
        // and took no flag — at any time a third of it was walking away
        // to heal or standing still healing, and none of it came within
        // 20m of the flag its guards stood on. Without: 6 -> 22 of 32
        // flags (4 seeds).
        let hurt = if asx.is_some() && view.team == 0 { super::knob(view.team, "AS_HURT", 0.0) } else { super::knob(view.team, "HURT", 60.0) };
        let free = matches!(order, Order::Skirmish { .. } | Order::Push { dive: false, .. });
        if hurt > 0.0 && !zombie && !at_post && free && view.zombie.is_none() {
            let heal = healing.entry(entity).or_insert(false);
            if f.hp < hurt {
                *heal = true;
            }
            // BACK IN AT 65 (`HEAL`): healing to 90 kept a man out for
            // ~20s (the engine waits 6s, then 3hp/s) — against quartz's
            // new TDM 25% of our man-time stood 35-50m off the fight
            // (45% of it wounded), where its wounded healed on the move
            // at 25-35m and it threw 12% more grenades than we did. Vs
            // quartz 90 -> 65: 12-20 -> 16-14-2, 7-24-1 -> 15-16-1
            // (kills 0.89 -> 1.03, 1.04; 80 0.96, 70 1.01/0.94, 60 1.03);
            // over 96 games (seeds 28000) 23-69-4 -> 49-42-5 (0.88 ->
            // 1.02). (The house's hide after a throw, 0.5, on top: 3-93.)
            // (Only TDM's skirmishers back off to heal: divers, posted
            // men and assault attackers never do.)
            if f.hp >= super::knob(view.team, "HEAL", 65.0) {
                *heal = false;
            }
            if *heal {
                // Back off to `SAFE` from every fresh enemy (a grenade from
                // there gives time to run) and hold there, the arm still
                // throwing; never farther than that. (35 or 45 was level
                // against quartz's 506241e — over 96 games, seeds 28000,
                // 49-42-5 / 47-42-7, kills 1.02 both; neighbouring values
                // swing +-5 wins on 32. Against its 81a78a7, which presses
                // as a tighter body, 45 -> 35 over 96 games: 12-84 -> 21-73-2
                // (0.85 -> 0.88, 28000), 15-80-1 -> 18-76-2 (0.84 -> 0.88,
                // 29000); 30 15-79-2; HURT 40 4-91-1; HURT 70 / HEAL 80
                // 9-83-4.)
                let safe = super::knob(view.team, "SAFE", 35.0);
                let threat: Vec<Vec3> = foes
                    .iter()
                    .filter(|e| e.alive && e.age < 4.0 && Vec2::new(e.pos.x - pos.x, e.pos.z - pos.z).length() < safe.min(60.0))
                    .map(|e| e.pos)
                    .collect();
                let clear = safe < 999.0 && threat.is_empty();
                if clear {
                    bot.move_target = None;
                }
                // COVER (`HURT_COVER`): out of every fresh enemy's sight is
                // where nobody throws at him — the nearest such spot
                // within 16m, held until healed.
                let hidden = |c: Vec3| {
                    stands(terrain, blocks, c.x.floor() as i32, c.z.floor() as i32)
                        && threat.iter().all(|e| !los_clear(terrain, blocks, *e + Vec3::Y * fcfg::EYE, Vec3::new(c.x, terrain.height_at(c.x, c.z) + 1.3, c.z)))
                };
                let use_cover = super::knob(view.team, "HURT_COVER", 0.0) > 0.0 && !threat.is_empty();
                let spot = if use_cover {
                    let keep = cover.get(&entity).filter(|(c, at)| clock - at < 0.5 || hidden(*c)).map(|(c, _)| *c);
                    let found = keep.or_else(|| {
                        let mut cands: Vec<Vec3> = Vec::new();
                        for r in [4.0f32, 8.0, 12.0, 16.0] {
                            for i in 0..16 {
                                let a = i as f32 * std::f32::consts::TAU / 16.0;
                                cands.push(Vec3::new(pos.x + a.cos() * r, 0.0, pos.z + a.sin() * r));
                            }
                        }
                        cands.into_iter().find(|c| hidden(*c))
                    });
                    match found {
                        Some(c) => {
                            if cover.get(&entity).is_none_or(|(old, at)| old.distance(c) > 0.5 || clock - at >= 0.5) {
                                cover.insert(entity, (c, clock));
                            }
                            Some(c)
                        }
                        None => {
                            cover.remove(&entity);
                            None
                        }
                    }
                } else {
                    None
                };
                if let Some(c) = spot {
                    bot.move_target = (Vec2::new(c.x - pos.x, c.z - pos.z).length() > 1.2).then_some(c);
                    bot.route.clear();
                } else if !threat.is_empty() {
                    let away = threat.iter().fold(Vec2::ZERO, |a, e| {
                        let d = Vec2::new(pos.x - e.x, pos.z - e.z);
                        a + d.normalize_or_zero() / d.length().max(5.0)
                    });
                    let away = away.normalize_or(Vec2::X);
                    let lim = terrain.half() - 6.0;
                    let t = Vec3::new((pos.x + away.x * 20.0).clamp(-lim, lim), 0.0, (pos.z + away.y * 20.0).clamp(-lim, lim));
                    // FALL BACK ON A MATE (`HURT_MATE` m): against the new
                    // quartz 27% of our dead died backing off (its 16%), and
                    // its men killed ours at even odds where ours killed its
                    // only outnumbering them — a wounded man makes for the
                    // nearest fit mate behind him (within the knob's reach)
                    // rather than straight away into the open. (Off: with
                    // HEAL 65 / SAFE 45, 96 games vs quartz (28000), 47-42-7
                    // (1.02) -> 36-58-2 (0.95) at 40m, 36-56-4 at 25m.)
                    let reach = super::knob(view.team, "HURT_MATE", 0.0);
                    let mate = (reach > 0.0)
                        .then(|| {
                            mates
                                .iter()
                                .filter(|m| m.alive && m.e != entity)
                                .filter(|m| view.units.iter().any(|u| u.e == m.e && u.body.hp >= 70.0))
                                .filter(|m| {
                                    let d = Vec2::new(m.pos.x - pos.x, m.pos.z - pos.z);
                                    d.length() < reach && d.normalize_or_zero().dot(away) > 0.0
                                })
                                .min_by(|a, b| a.pos.distance_squared(pos).total_cmp(&b.pos.distance_squared(pos)))
                                .map(|m| m.pos)
                        })
                        .flatten();
                    bot.move_target = Some(match mate {
                        Some(m) if Vec2::new(m.x - pos.x, m.z - pos.z).length() > 4.0 => Vec3::new(m.x, 0.0, m.z),
                        _ => t,
                    });
                    bot.route.clear();
                }
            }
        }
        // ONE TARGET (`TDM_FOCUS`): a fit skirmisher closes on the enemy
        // nearest the side's point, not his own nearest — every man of
        // quartz's 6b25c62 keeps 26m from the enemy nearest him, so its men
        // ring our forward man four to six deep while ours each close on
        // someone different. (Within `pref_max` of him, the usual band.)
        // (Off: 16 seeds both ways, base kills 0.72 at 25000 / 0.81 at
        // 26000 — within 40m 0.75 / 0.72, 60m 0.68 / 0.71, 90m 0.67 /
        // 0.63.)
        if super::knob(view.team, "TDM_FOCUS", 0.0) > 0.0 && !zombie && !at_post && view.zombie.is_none() && !healing.get(&entity).copied().unwrap_or(false) {
            if let Order::Skirmish { around } = order {
                let d = |p: Vec3, q: Vec3| Vec2::new(p.x - q.x, p.z - q.z).length();
                if let Some(t) = foes.iter().filter(|e| e.alive && e.age < 2.0).min_by(|a, b| d(a.pos, around).total_cmp(&d(b.pos, around))) {
                    if d(t.pos, pos) > prefs.pref_max && d(t.pos, pos) < super::knob(view.team, "TDM_FOCUS_R", 60.0) {
                        bot.move_target = Some(Vec3::new(t.pos.x, 0.0, t.pos.z));
                        bot.route.clear();
                    }
                }
            }
        }
        // HUNT THE HURT (`HUNT_HP`): a fit skirmisher goes after the
        // nearest enemy the picture has under that much hp, seen in the
        // last 2s within `HUNT_R` — not just the nearest. Quartz's 6b25c62
        // sends a man out of the fight under 45hp to 47m till he's 65; ours
        // fought whoever was nearest, so he got away and healed (its men
        // healed 63hp a man-minute, 51 before), while its men closing on
        // ours threw 71% of the bursts that finished them. (Off: 16 seeds
        // both ways at 25000, base kills 0.72: under 30hp 0.71, 45hp
        // 0.70, 60hp 0.72, 75hp 0.69; 45hp within 25m 0.67, 50m 0.70.)
        let hunt_hp = super::knob(view.team, "HUNT_HP", 0.0);
        if hunt_hp > 0.0 && !zombie && !at_post && free && view.zombie.is_none() && !healing.get(&entity).copied().unwrap_or(false) && f.hp >= 65.0 {
            let r = super::knob(view.team, "HUNT_R", 35.0);
            let d = |e: &Seen| Vec2::new(e.pos.x - pos.x, e.pos.z - pos.z).length();
            if let Some(t) = foes.iter().filter(|e| e.alive && e.age < 2.0 && d(e) < r && est.get(&e.e).is_some_and(|x| x.0 < hunt_hp)).min_by(|a, b| d(a).total_cmp(&d(b))) {
                if d(t) > prefs.pref_min + 2.0 {
                    bot.move_target = Some(Vec3::new(t.pos.x, 0.0, t.pos.z));
                    bot.route.clear();
                }
            }
        }
        // TO A MATE'S AID (`AID_R` m): a fit skirmisher with nobody within
        // 20m of himself goes for the nearest enemy round a mate within
        // that reach who has `AID_N` or more enemies within 30m of him.
        // Against quartz's 6b25c62 every man of its kept 26m from the
        // enemy nearest him, so our forward man drew an arc of four to six
        // of its men while the rest of ours stood 40m+ off the arc.
        // (Off: 50m 3-28-1 (kills 0.80 against 0.72) at 25000, then 0.72
        // and 0.73 on fresh seeds where the base made 0.81 and 0.74;
        // 35m 0.76, 70m 0.73, 2+ enemies 0.77, 4+ 0.75.)
        let aid_r = super::knob(view.team, "AID_R", 0.0);
        if aid_r > 0.0 && !zombie && !at_post && free && view.zombie.is_none() && !healing.get(&entity).copied().unwrap_or(false) {
            let d2 = |a: Vec3, b: Vec3| Vec2::new(a.x - b.x, a.z - b.z).length();
            let fresh: Vec<Vec3> = foes.iter().filter(|e| e.alive && e.age < 2.0).map(|e| e.pos).collect();
            let quiet = !fresh.iter().any(|e| d2(*e, pos) < 20.0);
            let n = super::knob(view.team, "AID_N", 3.0) as usize;
            if quiet {
                let pressed = mates
                    .iter()
                    .filter(|m| m.alive && m.e != entity && d2(m.pos, pos) < aid_r)
                    .filter(|m| fresh.iter().filter(|e| d2(**e, m.pos) < 30.0).count() >= n)
                    .min_by(|a, b| d2(a.pos, pos).total_cmp(&d2(b.pos, pos)));
                if let Some(m) = pressed {
                    if let Some(t) = fresh.iter().filter(|e| d2(**e, m.pos) < 30.0).min_by(|a, b| d2(**a, pos).total_cmp(&d2(**b, pos))) {
                        bot.move_target = Some(Vec3::new(t.x, 0.0, t.z));
                        bot.route.clear();
                    }
                }
            }
        }
        // ODDS (`ODDS`): half of anvil's deaths in TDM against the sparring
        // partner came alone against two to four (counted within 35m); a
        // free man who'd be outnumbered by `ODDS` or more falls back to
        // his nearest mates (within 80m; with none, away from them) and
        // fights from there. On in TDM (1), with the side skirmishing as a
        // body (`TDM_GROUP`): against quartz 41% of anvil's dead had no
        // mate within 35m (its 16%), 53% outnumbered (its 28%) — though
        // as often outnumbered overall; together 55-66-7 -> 76-48-4 over
        // four 32-game sets (kills 0.96 -> 1.11). Off elsewhere: an
        // attacker falling back to his mates is the attack held back.
        let odds = super::knob(view.team, "ODDS", if matches!(view.mode, crate::core::config::GameMode::Deathmatch) { 1.0 } else { 0.0 });
        if odds > 0.0 && !zombie && !at_post && free && view.zombie.is_none() && !healing.get(&entity).copied().unwrap_or(false) {
            let r = super::knob(view.team, "ODDS_R", 35.0);
            let them: Vec<Vec3> = foes.iter().filter(|e| e.alive && e.age < 3.0 && Vec2::new(e.pos.x - pos.x, e.pos.z - pos.z).length() < r).map(|e| e.pos).collect();
            let us = mates.iter().filter(|m| m.alive && m.e != entity && Vec2::new(m.pos.x - pos.x, m.pos.z - pos.z).length() < r).count() + 1;
            // ...and before it comes to that (`ALONE` m): a man in a fight
            // with no mate that near makes for the nearest one too. Against
            // quartz's 6b25c62 our dead were alone or outnumbered in the
            // frames before they fell — one of ours against an arc of four
            // to six of its men 20-35m out — while in an even one against
            // one its men took 40% more damage than ours. (Off: vs it, 16
            // seeds both ways, base 0-32 (kills 0.72): 20m 1-31 (0.69),
            // 30m 1-31 (0.75). `ODDS` 0 4-28 (0.75), 2 2-30 (0.76),
            // `ODDS_R` 25 3-28-1 (0.77).)
            let alone = super::knob(view.team, "ALONE", 0.0);
            let lonely = alone > 0.0 && !them.is_empty() && !mates.iter().any(|m| m.alive && m.e != entity && Vec2::new(m.pos.x - pos.x, m.pos.z - pos.z).length() < alone);
            if them.len() as f32 >= us as f32 + odds || lonely {
                let near: Vec<Vec3> = mates.iter().filter(|m| m.alive && m.e != entity && Vec2::new(m.pos.x - pos.x, m.pos.z - pos.z).length() < 80.0).map(|m| m.pos).collect();
                let to = if let Some(m) = near.iter().min_by(|a, b| a.distance_squared(pos).total_cmp(&b.distance_squared(pos))) {
                    *m
                } else {
                    let c = them.iter().fold(Vec3::ZERO, |a, e| a + *e) / them.len() as f32;
                    pos + Vec3::new(pos.x - c.x, 0.0, pos.z - c.z).normalize_or_zero() * 20.0
                };
                if Vec2::new(to.x - pos.x, to.z - pos.z).length() > 6.0 {
                    bot.move_target = Some(Vec3::new(to.x, 0.0, to.z));
                    bot.route.clear();
                }
            }
        }
        steer(&mut f, bot, pos, prefs, terrain, blocks, crowd, at_post, dt, stats, &mut out);
        // A man diving for a flag runs flat out (`DIVE_RUN`) — fighting
        // or not; the house's walk in a fight lost every race to a hill.
        if matches!(order, Order::Push { dive: true, .. }) && f.wish_speed > 0.1 && super::knob(view.team, "DIVE_RUN", 1.0) > 0.0 {
            f.wish_speed = fcfg::BOT_SPEED * 1.35;
        }
        // STRAFE (`STRAFE`): in a fight, keep moving across the line to
        // the nearest enemy at `STRAFE_V` x walking pace, turning at
        // irregular times (`STRAFE_T` +-60%) — a man walking his line at
        // 5.4 m/s was where a forecast put the grenade; the sparring
        // partner's men ran (median 6.9 m/s, 2% of the time standing).
        let strafe = super::knob(view.team, "STRAFE", 0.0);
        if strafe > 0.0 && bot.engaged && !zombie && !at_post && bot.route.is_empty() {
            let near = foes.iter().filter(|e| e.alive && e.age < 3.0).map(|e| e.pos).min_by(|a, b| a.distance_squared(pos).total_cmp(&b.distance_squared(pos)));
            if let Some(e) = near {
                let to = Vec3::new(e.x - pos.x, 0.0, e.z - pos.z).normalize_or_zero();
                let period = super::knob(view.team, "STRAFE_T", 1.6);
                // Irregular legs: each leg's length from a hash of the man
                // and the leg number.
                let h = |k: u64| {
                    let mut x = k.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (entity.to_bits().wrapping_mul(0xBF58_476D_1CE4_E5B9));
                    x ^= x >> 31;
                    (x % 1000) as f32 / 1000.0
                };
                let leg = (clock / period).floor() as u64;
                let side = if h(leg) < 0.5 { 1.0 } else { -1.0 };
                let across = Vec3::new(-to.z, 0.0, to.x) * side;
                let top = fcfg::BOT_SPEED * super::knob(view.team, "STRAFE_V", 1.0);
                let mixed = f.wish_dir * f.wish_speed.min(top) + across * top * strafe;
                f.wish_dir = mixed.normalize_or(across);
                f.wish_speed = mixed.length().clamp(top * 0.6, top);
            }
        }
        // DODGE (`DODGE`): every live grenade is flown on to where it will
        // burst; one that will go off within reach of where he's headed
        // sends him running straight away from it, now — the house only
        // ran from a grenade already at his feet and about to pop, and a
        // throw timed to burst as it lands gives no such warning.
        // (`K_HOLD_DODGE` 0: the KOTH owner's posted men stand — their dead
        // come back at the flag within 8s. Hold vs quartz 3204 -> 838 over
        // 32 games, 684 with `K_HOLD_FEAR` off too: in KOTH the dodge is
        // what keeps the ring standing. Against quartz in KOTH every
        // less careful variant lost: `FEAR` off 1729, `DODGE_DEV` 15/40
        // 1140/53, `DASH_R` 10 1427, `ARM_OBJ` 2/6 2219/1702, `K_FLANK`
        // 979.)
        let holding = view.koth.is_some_and(|k| k.owner == Some(view.team)) && matches!(order, Order::Hold { .. });
        let contender = view.koth.is_some_and(|k| k.winner.is_none() && k.owner.is_some_and(|o| o != view.team) && late(view.team, k.wave_timer));
        let dodge_mode = if holding { super::knob(view.team, "K_HOLD_DODGE", 2.0) } else { super::knob(view.team, "DODGE", 2.0) };
        // A diver on (or a step from) the flag he's taking holds it
        // (`DODGE_HOLD_R`): the touch is the point, and a dodge off it
        // hands it to whoever stays.
        // THE RACE (`K_RACE_HOLD` m): while nobody has ever held the hill
        // the first touch takes it, so a diver that close runs on through
        // what's falling (on the race trace the leaders dodged 12-14m out
        // while the other side walked in).
        let race = view.koth.is_some_and(|k| k.owner.is_none() && k.winner.is_none());
        // (Re-measured vs quartz, 64 games a set, races won -> games won:
        // seeds 26000 11 -> 10-54; `K_RACE_HOLD` 10 + `K_RACE_SPACING` 4
        // 31 -> 9-55, 20 27 -> 11-53, 25 24 -> 12-52; league seeds 20188
        // 6 -> 14-50, 10 + spacing 4 24 -> 14-50, 20 28 -> 10-54. Our lead
        // dodges at 20m and hovers 12-17m out while quartz's runs in, but
        // a race won is retaken within seconds; the 24 of 64 league-seed
        // games where we never touch the flag (its hold unbroken for 300s,
        // on maps like 20200 / 20206 both ways) are the attack's to fix.
        // Against quartz 2f0b341 (64 games, 26000): 0-64 either way; we take
        // its hill 0.08 times a minute held (0.62 against its last), races
        // won 9 -> 23 with these, and it takes ours 2.99 -> 6.48 / min.)
        let hold_r = if race { super::knob(view.team, "K_RACE_HOLD", 0.0) } else { super::knob(view.team, "DODGE_HOLD_R", 0.0) };
        // So is a conquest point nobody holds yet (`CQ_RACE_HOLD` m): on
        // the opening trace our runners for the centre stood 17-21m out
        // dodging for 3s while the sparring partner's walked onto it. (Off:
        // vs quartz, 64 games, seeds 21000+: 48-16 without, 40-24 at 20m,
        // 27-37 at 30m — the race is won and the fight after it lost.)
        let cq_race = match (view.conquest, order) {
            (Some(c), Order::Push { to, dive: true }) if c.points.iter().any(|p| p.owner.is_none() && Vec2::new(p.pos.x - to.x, p.pos.z - to.z).length() < 3.0) => {
                super::knob(view.team, "CQ_RACE_HOLD", 0.0)
            }
            _ => 0.0,
        };
        let hold_r = hold_r.max(cq_race);
        let on_flag = matches!(order, Order::Push { to, dive: true } if Vec2::new(to.x - pos.x, to.z - pos.z).length() < hold_r);
        // So does a man posted on an objective's touch circle
        // (`POST_LEASH` m of his post): a dodge off it uncovers it, and
        // the flag flips to the first enemy who touches it alone (the
        // KOTH hold trace: anvil's flag uncovered 63% of the time, the
        // sparring partner's 6%). With `POST_RETURN` 2: KOTH vs quartz
        // hold 680 -> 1046; assault's flag guards 14:114 -> 19:109.
        let leash = super::knob(view.team, "POST_LEASH", 3.0);
        let tied = match order {
            Order::Hold { at } if Vec2::new(at.x - pos.x, at.z - pos.z).length() < leash && objectives.iter().any(|o| Vec2::new(o.x - at.x, o.z - at.z).length() < 3.0) => Some(at),
            _ => None,
        };
        // (`LEASH_DODGE`: he still dodges, inside the circle — standing
        // still on the flag he was the easiest target on the map, dead
        // every 4-8s.)
        let leash_dodge = super::knob(view.team, "LEASH_DODGE", 1.0) > 0.0;
        let on_flag = on_flag || (tied.is_some() && !leash_dodge);
        let tether = tied.filter(|_| leash_dodge).map(|at| (at, (leash - 0.6).max(0.5)));
        // An OPEN FLAG within a dash (`DASH_R`) is taken through whatever
        // is falling: it flips the moment one of ours touches it with
        // none of theirs inside the touch circle, and on the KOTH siege
        // trace the holder's flag stood uncovered for seconds while our
        // nearest divers dodged 12-14m out.
        // (`AS_DASH`: an assault attacker's. Before quartz's first flag
        // fell on the trace, its defence lost 163 men within 25m of it
        // and ours averaged 0.1 men inside 10m: the flag stood cleared
        // between its 16s waves with nobody of ours near enough to touch.
        // Our attack vs its new defence (7716259), 16 seeds a set: won
        // 10 -> 15 (flags 117 -> 127, seeds 25000) and 8 -> 14 (112 ->
        // 123, 26000); 10m 13, 25m 10 — a longer run is a dead runner.)
        let dash_r = if contender {
            super::knob(view.team, "K_ATT_DASH", 15.0)
        } else if asx.is_some() && view.team == 0 {
            super::knob(view.team, "AS_DASH", 15.0)
        } else if cq.is_some() {
            // (`CQ_DASH`: a conquest diver's, onto an open point.)
            super::knob(view.team, "CQ_DASH", 0.0)
        } else {
            super::knob(view.team, "DASH_R", 0.0)
        };
        // (`K_ATT_WEAK` hp: a KOTH contender also goes when every man of
        // his on the flag is that worn by our picture's reckoning (`est`)
        // — on the take traces quartz's runner set off from ~45m some 10s
        // before the flag opened and arrived as its fire dropped our
        // sentry, while ours waited for an open flag that its next man
        // covered again in about a second. Off: vs quartz, 64 games, seeds
        // 26000, our take rate per minute of its hold 0.62 -> 0.63 at 40,
        // 0.52 with `K_LATE` 0, 0.60 with siege fire.)
        let weak = if contender { super::knob(view.team, "K_ATT_WEAK", 0.0) } else { 0.0 };
        let holds_it = |e: &crate::core::brain::Seen| weak <= 0.0 || est.get(&e.e).map_or(true, |h| h.0 >= weak);
        let on_flag = on_flag
            || matches!(order, Order::Push { to, dive: true } if Vec2::new(to.x - pos.x, to.z - pos.z).length() < dash_r
                && objectives.iter().any(|o| Vec2::new(o.x - to.x, o.z - to.z).length() < 3.0)
                && !foes.iter().any(|e| e.alive && e.age < 1.5 && Vec2::new(e.pos.x - to.x, e.pos.z - to.z).length() < 4.5 && holds_it(e)));
        // A DEFENDER called to the front flag's guard (`AS_GUARD_DASH` m
        // of his post) runs to it through whatever is falling: the flag
        // flips only on a touch nobody of ours contests.
        let guard_dash = super::knob(view.team, "AS_GUARD_DASH", 0.0);
        let on_flag = on_flag
            || (asx.is_some()
                && view.team == 1
                && matches!(order, Order::Hold { at } if Vec2::new(at.x - pos.x, at.z - pos.z).length() < guard_dash
                    && objectives.iter().any(|o| Vec2::new(o.x - at.x, o.z - at.z).length() < 3.0)));
        // So does the KOTH owner's man posted on the flag, from off his
        // leash to `K_SENTRY_DASH` m (on it he keeps the dodge inside the
        // circle): holding against quartz our flag stood uncovered 9.1
        // times a minute to its 4.9, and 26 of our gaps (its 6) ran 4-8s
        // while the next man came in dodging and hopping off the lobs.
        // (Off: vs quartz, 64 games, seeds 26000, it took our hill 1.63
        // -> 1.97 times a minute held at 15m, 1.91 at 25m; held 110 ->
        // 97 / 91 min. The dodge is what brings him in alive.)
        let sentry_dash = if holding { super::knob(view.team, "K_SENTRY_DASH", 0.0) } else { 0.0 };
        let on_flag = on_flag
            || matches!(order, Order::Hold { at } if (leash..sentry_dash).contains(&Vec2::new(at.x - pos.x, at.z - pos.z).length())
                && objectives.iter().any(|o| Vec2::new(o.x - at.x, o.z - at.z).length() < 3.0));
        // THE HORDE DODGES TOO (`Z_DODGE`): against the house squad, same
        // seed, our horde lost 296 zombies to the sparring partner's 88 and
        // let the squad through 15 nodes to its 3 (in the league it holds
        // the house to 2-3, ours to 5-15). Vs the house squad, 16 seeds a
        // set: nodes secured 9.8 -> 4.6 (seeds 20170), 9.6 -> 4.6 (25000);
        // zombies down 201 -> 96, 189 -> 93. Vs quartz's squad still 15 of
        // 15 either way (zombies down 296 -> 181).
        let zdodge = zombie && super::knob(view.team, "Z_DODGE", 1.0) > 0.0;
        if dodge_mode >= 2.0 && (!zombie || zdodge) && !at_post && !on_flag {
            // DODGE 2: every live grenade flown to its burst; each way he
            // could run (16 and standing) flown too, with the ground's
            // acceleration and the walls; the way that takes the least
            // damage from all of them, and of equals the one nearest
            // where he was going. (Against the sparring partner the old
            // dodge — the soonest threat, 8 ways, top speed at once —
            // let in twice what its dodge lets in; the arms were even.)
            let others: Vec<(Vec3, Vec3)> = mates.iter().filter(|m| m.alive && m.e != entity).map(|m| (m.pos, Vec3::new(m.vel.x, 0.0, m.vel.z))).collect();
            // A diver pays for every step off his line (`DODGE_DEV` hp at
            // a right angle, double for standing): on the KOTH race trace
            // the leaders stood still in the last 20m to let bursts go off
            // ahead, and the other side walked in.
            // (`K_RETURN_DEV`: so does the KOTH owner's man posted on the
            // flag once he's off his leash — on the hold trace the long
            // gaps had him 3-10m out for 3-8s, every dodge taking him
            // further from where the lobs were falling: the flag. Off: vs
            // quartz, 64 games, seeds 26000, it took our hill 1.63 -> 1.71
            // times a minute held at 10, 2.00 at 25 (held 110 -> 80 min).
            // Brought in through the lobs, he dies on the flag instead.)
            let off_flag_post = holding
                && matches!(order, Order::Hold { at } if Vec2::new(at.x - pos.x, at.z - pos.z).length() >= leash
                    && objectives.iter().any(|o| Vec2::new(o.x - at.x, o.z - at.z).length() < 3.0));
            let deviate = if off_flag_post {
                super::knob(view.team, "K_RETURN_DEV", 0.0)
            } else if !matches!(order, Order::Push { dive: true, .. }) {
                0.0
            } else if contender {
                super::knob(view.team, "K_ATT_DEV", 0.0)
            } else {
                super::knob(view.team, "DODGE_DEV", 0.0)
            };
            // (`EVADE_STAND`: standing still as a way out — on the conquest
            // trace it parked divers 20m short of the centre point while
            // the other side walked onto it; without, conquest vs quartz
            // 18-14 -> 21-11 over two 16-game sets, TDM level.)
            let stand = super::knob(view.team, "EVADE_STAND", 0.0) > 0.0;
            // Any burst that reaches his chest, however little it does,
            // restarts the engine's regen clock (`REGEN_DELAY` 6s): a
            // wounded man pays that too (`TOUCH` x the regen it costs).
            // Against the sparring partner anvil's wounded men took five
            // times its wounded men's hits at the same range, nine in ten
            // of them grazes under 10hp — and never healed. With it TDM
            // vs quartz 0.60 -> 0.88 and 0.61 -> 0.86 (kills ratio, 16
            // games each), conquest 7-9 -> 11-5 and 11-5 -> 12-4. Not for
            // a man holding a post (`TOUCH_POSTS`): a post is held through
            // what falls on it — on the KOTH hill the posted men's care
            // cost hold 1503 -> 476.
            let posted = matches!(order, Order::Hold { .. }) && super::knob(view.team, "TOUCH_POSTS", 0.0) <= 0.0;
            // (`K_ATT_TOUCH`: a man attacking a hill the other side holds —
            // his death costs the walk in from the map edge, and no score.)
            let touch_k = if contender { super::knob(view.team, "K_ATT_TOUCH", 1.0) } else { super::knob(view.team, "TOUCH", 1.0) };
            let touch = if posted { 0.0 } else { touch_k * (f.max_hp - f.hp).clamp(0.0, fcfg::REGEN_RATE * fcfg::REGEN_DELAY) };
            if let Some((dir, speed)) = evade(pos, f.vel, f.wish_dir * f.wish_speed, nades, &others, clock, view.dt, blocks, deviate, stand, touch, tether) {
                f.wish_dir = dir;
                f.wish_speed = speed;
                // ...and stops at the end of his leash (a running man
                // needs ~0.7m to stop).
                if let Some((c, r)) = tether {
                    let ahead = pos + dir * 0.7;
                    if Vec2::new(ahead.x - c.x, ahead.z - c.z).length() > r {
                        f.wish_speed = 0.0;
                    }
                }
                dodged.insert(entity, (pos, clock));
            }
        } else if dodge_mode > 0.0 && dodge_mode < 2.0 && !zombie && !at_post && !on_flag {
            // (`DODGE_DIVE_R`: a man diving for a flag sidesteps only a
            // burst due this close — off by default: in conquest it cost
            // 15-1 -> 1-15.)
            let diving = matches!(order, Order::Push { dive: true, .. });
            let full = spec(GrenadeType::Frag).radius + 0.8;
            let r = if diving { super::knob(view.team, "DODGE_DIVE_R", full) } else { full };
            let ahead = f.wish_dir * f.wish_speed;
            // Under a BARRAGE (`DODGE_BARRAGE` bursts due near him at once)
            // running from each one is all he does: the assault trace had
            // the attack walking 15m in 70s. Then only a burst that would
            // do `DODGE_BARRAGE_DMG` is worth the ground.
            let barrage = super::knob(view.team, "DODGE_BARRAGE", 0.0);
            let near = bursts.iter().filter(|(b, tau)| *tau < 2.6 && Vec2::new(b.x - pos.x, b.z - pos.z).length() < 15.0).count();
            let r = if barrage > 0.0 && near as f32 >= barrage {
                let dmg = super::knob(view.team, "DODGE_BARRAGE_DMG", 30.0);
                (spec(GrenadeType::Frag).radius * (1.0 - dmg / spec(GrenadeType::Frag).power)).min(r)
            } else {
                r
            };
            let threat = bursts
                .iter()
                .filter(|(b, tau)| *tau < 2.6 && (pos + ahead * *tau + Vec3::Y * 0.9).distance(*b) < r)
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((b, tau)) = threat {
                let away = Vec3::new(pos.x - b.x, 0.0, pos.z - b.z);
                let away = if away.length_squared() < 0.25 { Vec3::new(-ahead.z, 0.0, ahead.x).normalize_or(Vec3::X) } else { away.normalize() };
                // Straight away from it — unless that's into a wall: then
                // the clear way out nearest it. (`DODGE_SMART`: the clear
                // way out nearest where he was going — TDM's exchange fell
                // with it, 203:115 -> 214:150.)
                let run = fcfg::BOT_SPEED * 1.35;
                // (2: only a man diving for a flag.)
                let smart_k = super::knob(view.team, "DODGE_SMART", 2.0);
                let smart = smart_k > 1.5 && diving || (smart_k > 0.0 && smart_k < 1.5);
                let want = if smart && f.wish_speed > 0.1 { f.wish_dir } else { away };
                let dir = (0..8)
                    .map(|i| {
                        let a = i as f32 * std::f32::consts::FRAC_PI_4;
                        Vec3::new(a.cos(), 0.0, a.sin())
                    })
                    .filter(|d| (pos + *d * run * (*tau - 0.1).max(0.1) + Vec3::Y * 0.9).distance(*b) >= r && !walled(blocks, pos, *d))
                    .max_by(|x, y| x.dot(want).total_cmp(&y.dot(want)))
                    .unwrap_or(if walled(blocks, pos, away) { f.wish_dir } else { away });
                f.wish_dir = dir;
                f.wish_speed = run;
                dodged.insert(entity, (*b, clock));
            }
        }
        // NEVER STILL (`MOVE_ALWAYS`): anvil's men stood still 29% of the
        // time against the sparring partner (its men 1%) — a man standing
        // is where the forecast puts the grenade. With an enemy fresh in
        // the picture within 50m, a man who'd stand runs across the line
        // to the nearest one instead, turning every `STRAFE_T` s.
        if super::knob(view.team, "MOVE_ALWAYS", 0.0) > 0.0 && !zombie && !at_post && f.wish_speed < 0.5 {
            let near = foes.iter().filter(|e| e.alive && e.age < 2.0).map(|e| e.pos).filter(|e| Vec2::new(e.x - pos.x, e.z - pos.z).length() < 50.0).min_by(|a, b| a.distance_squared(pos).total_cmp(&b.distance_squared(pos)));
            if let Some(e) = near {
                let to = Vec3::new(e.x - pos.x, 0.0, e.z - pos.z).normalize_or_zero();
                let period = super::knob(view.team, "STRAFE_T", 1.6);
                let leg = (clock / period).floor() as u64;
                let mut x = leg.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (entity.to_bits().wrapping_mul(0xBF58_476D_1CE4_E5B9));
                x ^= x >> 31;
                let side = if x % 2 == 0 { 1.0 } else { -1.0 };
                let across = Vec3::new(-to.z, 0.0, to.x) * side;
                let dir = if walled(blocks, pos, across) { -across } else { across };
                if !walled(blocks, pos, dir) {
                    f.wish_dir = dir;
                    f.wish_speed = fcfg::BOT_SPEED * 1.35;
                }
            }
        }
        // The arm (`ARM`): the tick it's ready, the best throw going.
        let wait = arm_wait.entry(entity).or_insert(0.0);
        *wait -= dt;
        if own_arm && !zombie {
            let state = if f.cooldown > 0.0 {
                0
            } else if *wait > 0.0 {
                1
            } else {
                match arm.best(entity, pos, f.vel, &foes, &mates) {
                    Ok(t) => {
                        if super::knob(view.team, "HIT_TRACE", 0.0) > 0.0 {
                            let to = foes.iter().find(|s| s.e == t.target).map(|s| s.pos).unwrap_or(pos);
                            let tv = foes.iter().find(|s| s.e == t.target).map_or(Vec3::ZERO, |s| s.vel);
                            eprintln!(
                                "THROW t={clock:.2} team={} e={} target={} range={:.1} flight={:.2} value={:.1} speed={:.1} tpos=({:.1},{:.1}) tvel=({:.1},{:.1}) aim=({:.1},{:.1}) blind={} up={:.1} tup={:.1}",
                                view.team,
                                entity.index(),
                                t.target.index(),
                                Vec2::new(to.x - pos.x, to.z - pos.z).length(),
                                t.cmd.fuse,
                                t.value,
                                t.cmd.speed,
                                to.x,
                                to.z,
                                tv.x,
                                tv.z,
                                t.aim.x,
                                t.aim.z,
                                !los_clear(terrain, blocks, pos + Vec3::Y * fcfg::EYE, t.aim + Vec3::Y * 0.5) as u8,
                                pos.y - terrain.height_at(pos.x, pos.z),
                                to.y - terrain.height_at(to.x, to.z)
                            );
                        }
                        if out.throw(&mut f, t.cmd.origin, t.cmd.dir, t.cmd.speed, t.cmd.gtype, t.cmd.fuse) {
                            f.cooldown = ai_cfg::CD_MIN;
                            bot.engaged = true;
                            pending.push((t.target, t.aim, clock + t.cmd.fuse));
                        }
                        2
                    }
                    Err(why) => {
                        // (`ARM_WAIT`: how long a ready arm that found
                        // nothing waits before it looks again.)
                        *wait = super::knob(view.team, "ARM_WAIT", 0.1);
                        if matches!(why, super::arm::Held::NoneInReach) {
                            let near = foes.iter().filter(|e| e.alive).map(|e| (Vec2::new(e.pos.x - pos.x, e.pos.z - pos.z).length(), e.age)).min_by(|a, b| a.0.total_cmp(&b.0));
                            reach_trace(view.team, near);
                        }
                        3 + why as usize
                    }
                }
            };
            arm_trace(view.team, state, dt);
        }
        if zombie {
            out.leap = leap(&f, bot, pos, terrain, blocks, stats);
        }
        if zombie && bot.move_target.is_some() && f.wish_speed > 0.1 {
            f.wish_speed = fcfg::BOT_SPEED * if bot.shamble { zcfg::SHAMBLE_MUL } else { zcfg::SPEED_MUL };
        }
        // `MAN_TRACE`: every man's drive, twice a second.
        let every = super::knob(view.team, "MAN_EVERY", 0.5);
        if man_trace() && ((clock - view.dt) / every).floor() != (clock / every).floor() {
            let kind = match order {
                Order::Push { to, dive: true } => format!("dive({:.0},{:.0})", to.x, to.z),
                Order::Push { to, .. } => format!("push({:.0},{:.0})", to.x, to.z),
                Order::Hold { at } => format!("hold({:.0},{:.0})", at.x, at.z),
                _ => "other".to_string(),
            };
            let to = bot.move_target.map_or(-1.0, |t| Vec2::new(t.x - pos.x, t.z - pos.z).length());
            let along = bot.move_target.map_or(0.0, |t| Vec2::new(f.vel.x, f.vel.z).dot(Vec2::new(t.x - pos.x, t.z - pos.z).normalize_or_zero()));
            eprintln!(
                "MAN t={clock:.1} team={} e={} {kind} to={to:.0} wish={:.1} vel={:.1} along={along:.1} eng={} ev={} hp={:.0} flag={:.1} path={} walled={} y={:.1} cd={:.1} at=({:.0},{:.0}) wp=({:.0},{:.0}) dir=({:.1},{:.1}) ground={:.1}",
                view.team, entity.index(), f.wish_speed, Vec2::new(f.vel.x, f.vel.z).length(), bot.engaged as u8,
                dodged.get(&entity).is_some_and(|(_, t)| *t == clock) as u8, f.hp,
                view.koth.map_or(-1.0, |k| Vec2::new(k.flag_pos.x - pos.x, k.flag_pos.z - pos.z).length()), bot.path.len(),
                walled(blocks, pos, f.wish_dir) as u8 + 2 * (!open_line(terrain, blocks, pos, bot.move_target.unwrap_or(pos))) as u8, pos.y, f.cooldown, pos.x, pos.z,
                bot.path.first().map_or(0.0, |t| t.x), bot.path.first().map_or(0.0, |t| t.z), f.wish_dir.x, f.wish_dir.z,
                terrain.height_at(pos.x + f.wish_dir.x, pos.z + f.wish_dir.z)
            );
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
/// CLUSTER AIM: of the enemies fresh in the picture, the burst point
/// (each one's spot when the round lands) whose blast does the most —
/// every enemy inside it counted, capped at a man's hp — with none of
/// ours inside it, now or then. `los`: the round flies flat (it must
/// see the point). (score, point).
#[allow(clippy::too_many_arguments)]
pub(super) fn cluster_aim(view: &InfantryView, team: u8, from: Vec3, speed: f32, power: f32, radius: f32, range: (f32, f32), los: bool) -> Option<(f32, Vec3)> {
    let foes: Vec<(Vec3, Vec3)> = view.fighters.iter().filter(|f| f.team != team && f.alive && f.age < 1.5).map(|f| (f.pos, f.vel)).collect();
    let mates: Vec<(Vec3, Vec3)> = view.fighters.iter().filter(|f| f.team == team && f.alive).map(|f| (f.pos, f.vel)).collect();
    let mut best: Option<(f32, Vec3)> = None;
    for (p, v) in &foes {
        let d = from.distance(*p);
        if d < range.0 || d > range.1 {
            continue;
        }
        let t = d / speed;
        let aim = *p + Vec3::new(v.x, 0.0, v.z) * t * 0.7;
        if los && !los_clear(view.terrain, view.blocks, from, aim + Vec3::Y * 0.9) {
            continue;
        }
        if mates.iter().any(|(m, mv)| m.distance(aim) < radius + 1.0 || (*m + *mv * t).distance(aim) < radius + 1.0) {
            continue;
        }
        let score: f32 = foes
            .iter()
            .map(|(q, qv)| {
                let at = *q + Vec3::new(qv.x, 0.0, qv.z) * t * 0.7;
                (power * (1.0 - (at + Vec3::Y * 0.9).distance(aim + Vec3::Y * 0.9) / radius)).clamp(0.0, fcfg::HP)
            })
            .sum();
        if best.is_none_or(|b| score > b.0) {
            best = Some((score, aim));
        }
    }
    best
}

fn gunner_call(mount: Vec3, view: &InfantryView, team: u8, stats: &mut Stats) -> Option<Vec3> {
    use crate::core::config::emplacement as ecfg;
    let (terrain, blocks) = (view.terrain, view.blocks);
    let muzzle = mount + Vec3::Y * ecfg::MUZZLE;
    // (`GUN_CLUSTER`: the rocket goes where its blast does the most among
    // the attackers in view — the house took the nearest man; against the
    // sparring partner's attack anvil's rockets killed 0.3-0.4 a round,
    // its rockets against ours 0.8-0.9. `GUN_HULL_FIRST` keeps a visible
    // hull the first call.)
    if super::knob(team, "GUN_CLUSTER", 0.0) > 0.0 {
        let hull = if super::knob(team, "GUN_HULL_FIRST", 1.0) > 0.0 {
            view.enemy_hulls
                .iter()
                .map(|p| *p + Vec3::Y * 1.2)
                .filter(|p| (ecfg::RANGE_MIN..ecfg::RANGE_MAX).contains(&muzzle.distance(*p)) && los_clear(terrain, blocks, muzzle, *p))
                .min_by(|a, b| a.distance_squared(muzzle).total_cmp(&b.distance_squared(muzzle)))
        } else {
            None
        };
        let rocket = spec(GrenadeType::Rocket);
        let call = hull.or_else(|| cluster_aim(view, team, muzzle, ecfg::SPEED, rocket.power, rocket.radius, (ecfg::RANGE_MIN, ecfg::RANGE_MAX), true).map(|b| b.1));
        if call.is_some() {
            return call;
        }
    }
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
    // NO ROOF AMBUSHES (`Z_CLIMBERS`, the share that takes to the roofs;
    // the house's half): on the trace against the house squad 40 climbs
    // made 13 leaps. With the dodge, vs the house squad 4.6 -> 4.2 / 4.0
    // nodes secured on two 16-seed sets; alone, level.
    let climber = *bot.climber.get_or_insert_with(|| rng.chance(super::knob(f.team, "Z_CLIMBERS", 0.0)));
    // FOCUS (`Z_FOCUS`): the pack converges on one man — weighing each
    // survivor's distance from the horde round us against our own — so he
    // goes down fast and gets up inside the squad. Vs the house squad, 32
    // seeds: the house horde (nearest man each) won 13, focus 1.5 won 19.
    // (With the dodge, vs the house squad, nodes it secured over 16 seeds
    // (20170): 1.5 4.2, 0 4.6, 3 4.6.)
    let focus = super::knob(f.team, "Z_FOCUS", 1.5);
    let pack: Vec<Vec3> = snapshot
        .iter()
        .filter(|(_, team, p, _, alive)| *alive && *team == f.team && p.distance(pos) < 50.0)
        .map(|s| s.2)
        .collect();
    let pack_c = pack.iter().fold(Vec3::ZERO, |a, p| a + *p) / pack.len().max(1) as f32;
    let cost = |p: Vec3| p.distance(pos) + focus * p.distance(pack_c);
    let prey = snapshot
        .iter()
        .filter(|(_, team, _, _, alive)| *alive && *team != f.team)
        .min_by(|a, b| cost(a.2).total_cmp(&cost(b.2)));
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
    // LURK (`Z_LURK` m): a zombie on the ground holds still where he is
    // (a house the horde climbs out of is out of the squad's sight) until
    // a survivor comes inside `Z_LURK`, then runs — a zombie charging
    // alone from 25-40m out was the only thing the sparring partner's
    // squad ever met, and it never took a bite. (Off: lurking 12 or 20m,
    // 0 bites in 8 games against it where charging took 3 in 4 — its
    // squad still found and killed the lurkers. With the dodge, vs the
    // house squad, 16 seeds: 4.2 nodes secured -> 14.8 at 15m, 9.8 at 25m.)
    let lurk = super::knob(f.team, "Z_LURK", 0.0);
    if lurk > 0.0 && !climber && d > lurk {
        bot.move_target = None;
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
/// The least-damage way out from every grenade near him (`DODGE` 2):
/// each way he could run (16, and standing) played tick by tick with the
/// ground's acceleration and the walls, against each grenade's flight
/// (`infantry::fly`) — his go off where they first pass a chest of ours
/// (the proximity fuse, armed after 0.2s) or where the fuse runs out.
/// `None` when the course he's on takes no damage.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn evade(pos: Vec3, vel: Vec3, wish: Vec3, nades: &[super::infantry::Nade], mates: &[(Vec3, Vec3)], clock: f32, dt: f32, blocks: &BlockStore, deviate: f32, stand: bool, touch: f32, leash: Option<(Vec3, f32)>) -> Option<(Vec3, f32)> {
    let frag = spec(GrenadeType::Frag);
    let reach = |k: usize| frag.radius + 1.0 + fcfg::BOT_SPEED * 1.35 * (k + 1) as f32 * dt;
    let threats: Vec<&super::infantry::Nade> = nades
        .iter()
        .filter(|n| !n.path.is_empty())
        .filter(|n| n.path.iter().enumerate().step_by(6).any(|(k, g)| (pos + Vec3::Y * 0.9).distance(*g) < reach(k)))
        .collect();
    if threats.is_empty() {
        return None;
    }
    let steps = threats.iter().map(|n| n.path.len()).max().unwrap_or(0);
    let run = fcfg::BOT_SPEED * 1.35;
    let cost = |want: Vec3| -> f32 {
        let (mut p, mut v) = (pos, Vec3::new(vel.x, 0.0, vel.z));
        let mut stopped = false;
        let mut dmg = 0.0;
        let mut done = vec![false; threats.len()];
        for k in 0..steps {
            if !stopped {
                let a = fcfg::ACCEL_GROUND * dt;
                v.x += (want.x - v.x).clamp(-a, a);
                v.z += (want.z - v.z).clamp(-a, a);
                if v.length_squared() > 0.01 && walled(blocks, p, v.normalize()) {
                    stopped = true;
                    v = Vec3::ZERO;
                }
                p += v * dt;
                // Tied to a post: he runs to the end of his leash and
                // stops there.
                if let Some((c, r)) = leash {
                    let off = Vec2::new(p.x - c.x, p.z - c.z);
                    if off.length() > r {
                        let edge = off.normalize() * r;
                        p = Vec3::new(c.x + edge.x, p.y, c.z + edge.y);
                        stopped = true;
                        v = Vec3::ZERO;
                    }
                }
            }
            let t = (k + 1) as f32 * dt;
            let chest = p + Vec3::Y * 0.9;
            for (i, n) in threats.iter().enumerate() {
                if done[i] || k >= n.path.len() {
                    continue;
                }
                let g = n.path[k];
                let armed = !n.ours && clock - n.born + t > 0.2;
                let tripped = armed
                    && (chest.distance_squared(g) < 1.3 * 1.3 || mates.iter().any(|(mp, mv)| (*mp + Vec3::Y * 0.9 + *mv * t).distance_squared(g) < 1.3 * 1.3));
                if tripped || k + 1 == n.path.len() {
                    done[i] = true;
                    let d = chest.distance(g);
                    if d < frag.radius {
                        dmg += frag.power * (1.0 - d / frag.radius) + touch;
                    }
                }
            }
        }
        dmg
    };
    let now = cost(wish);
    if now < 0.5 {
        return None;
    }
    let along = wish.normalize_or_zero();
    let mut best: Option<(f32, f32, Vec3, f32)> = None;
    let consider = |d: Vec3, speed: f32, best: &mut Option<(f32, f32, Vec3, f32)>| {
        let pref = d.dot(along);
        let off = if speed < 0.1 { 2.0 } else { 1.0 - pref };
        let c = cost(d * speed) + deviate * off;
        if best.is_none_or(|b| c < b.0 - 0.5 || (c < b.0 + 0.5 && pref > b.1)) {
            *best = Some((c, pref, d, speed));
        }
    };
    for i in 0..16 {
        let a = i as f32 * std::f32::consts::TAU / 16.0;
        consider(Vec3::new(a.cos(), 0.0, a.sin()), run, &mut best);
    }
    if stand {
        consider(along, 0.0, &mut best);
    }
    let (c, _, d, speed) = best?;
    (c < now - 0.5).then_some((d, speed))
}

/// A man can stand in column (ix, iz): on the ground or one block up,
/// with headroom (the planner's own walkability).
fn stands(terrain: &Terrain, blocks: &BlockStore, ix: i32, iz: i32) -> bool {
    let g = (terrain.height_at(ix as f32 + 0.5, iz as f32 + 0.5) + 0.35).floor() as i32;
    let s = if blocks.has(ix, g, iz) { g + 1 } else { g };
    !blocks.has(ix, s, iz) && !blocks.has(ix, s + 1, iz)
}

/// The straight walk from `a` to `b` crosses no column a man can't stand
/// in (a body's width either side).
fn open_line(terrain: &Terrain, blocks: &BlockStore, a: Vec3, b: Vec3) -> bool {
    let (a, b) = (Vec2::new(a.x, a.z), Vec2::new(b.x, b.z));
    let d = b - a;
    let len = d.length();
    if len < 1e-3 {
        return true;
    }
    let side = Vec2::new(-d.y, d.x) / len * 0.35;
    let steps = (len / 0.4).ceil() as i32;
    (1..=steps).all(|i| {
        let p = a + d * (i as f32 / steps as f32);
        [side, -side].iter().all(|o| stands(terrain, blocks, (p.x + o.x).floor() as i32, (p.y + o.y).floor() as i32))
    })
}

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
    claimed: &[Vec3],
    emplacements: &Emplacements,
    stats: &mut Stats,
    out: &mut Out,
    lead_k: f32,
    own_arm: bool,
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
    // (`DIVE_FEAR_R` m: how far out "final" starts. On the conquest
    // trace our runners hopped back 12m from lobs 18-28m short of the
    // middle points while quartz's walked on; but wider lost, vs quartz
    // 64 games, seeds 21000+: 18m 48-16, 30m 41-23, 45m 37-27.)
    let dive_r = super::knob(f.team, "DIVE_FEAR_R", 18.0);
    // (A runner racing for a conquest point nobody holds yet doesn't hop
    // inside `CQ_RACE_HOLD` either.)
    let dive_r = match (conquest, order) {
        (Some(c), Order::Push { to, dive: true }) if c.points.iter().any(|p| p.owner.is_none() && Vec2::new(p.pos.x - to.x, p.pos.z - to.z).length() < 3.0) => {
            dive_r.max(super::knob(f.team, "CQ_RACE_HOLD", 0.0))
        }
        _ => dive_r,
    };
    let diving = matches!(order, Order::Push { to, dive: true }
        if (to.x - pos.x).powi(2) + (to.z - pos.z).powi(2) < dive_r * dive_r);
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
    // The house's FEAR (`FEAR`): a grenade near popping within 5.5m sends
    // him 12m straight away from where it lies, whatever his orders. On
    // the KOTH siege trace it kept the divers hopping back 12m from every
    // lob, pinned 45-55m out for minutes — but off, conquest went 15-1 to
    // 10-6 against the sparring partner (KOTH stayed 0-16), so it stays.
    // Not for an assault ATTACKER (`AS_FEAR`, default off): his death
    // costs the walk from the last flag taken, and a 12m hop back from
    // every lob kept the attack off the flag's guards. Against quartz's
    // defense, with `AS_HURT` off: 35 -> 46 of 48 flags, 0 -> 4 of 6 won.
    let attacker = assault.is_some() && f.team == 0;
    // (`K_HOLD_FEAR`: the KOTH owner's men, whose dead come back at the
    // flag within 8s. Off: hold vs quartz 3204 -> 2338 over 32 games —
    // a cheap death still opens the ring.)
    let holder = koth.is_some_and(|k| k.owner == Some(f.team));
    // (`K_ATT_FEAR`: a man attacking a hill the other side holds.)
    let contender = koth.is_some_and(|k| k.winner.is_none() && k.owner.is_some_and(|o| o != f.team) && late(f.team, k.wave_timer));
    let (name, default) = if attacker {
        ("AS_FEAR", 0.0)
    } else if holder {
        ("K_HOLD_FEAR", 1.0)
    } else if contender {
        ("K_ATT_FEAR", 0.0)
    } else {
        ("FEAR", 1.0)
    };
    let fear = super::knob(f.team, name, default) > 0.0 || super::knob(f.team, "DODGE", 1.0) <= 0.0;
    // (Nor does a man on an objective's touch circle, `POST_LEASH`.)
    let objective_at = |at: Vec3| {
        koth.map(|k| k.flag_pos)
            .into_iter()
            .chain(conquest.iter().flat_map(|c| c.points.iter().map(|p| p.pos)))
            .chain(assault.map(|a| a.flags[a.front.min(a.flags.len() - 1)].0))
            .any(|o| Vec2::new(o.x - at.x, o.z - at.z).length() < 3.0)
    };
    let leash = super::knob(f.team, "POST_LEASH", 3.0);
    // (`POST_FEAR_R` m: how far off his post he's still exempt. On the
    // KOTH hold trace a blast put the sentry 3.5m out, past the leash,
    // and the next lob hopped him 12m from the flag.)
    let fear_r = super::knob(f.team, "POST_FEAR_R", leash).max(leash);
    // (An assault defender called to the flag's guard doesn't hop either.)
    let fear_r = if assault.is_some() && f.team == 1 { fear_r.max(super::knob(f.team, "AS_GUARD_DASH", 0.0)) } else { fear_r };
    // (Nor the KOTH owner's man coming in to the flag, `K_SENTRY_DASH`.)
    let fear_r = if koth.is_some_and(|k| k.owner == Some(f.team)) { fear_r.max(super::knob(f.team, "K_SENTRY_DASH", 0.0)) } else { fear_r };
    let leashed = matches!(order, Order::Hold { at } if Vec2::new(at.x - pos.x, at.z - pos.z).length() < fear_r && objective_at(at));
    let mut dd = if bot.manning || gunning || diving || leashed || !fear { 0.0 } else { ai_cfg::FEAR_RADIUS * courage };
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
    // A man diving for a flag never detours up a vantage route
    // (`DIVE_PERCH`): the house's 5% a think sent nearly every KOTH
    // runner up a stair 40m short of the hill mid-race, and most stuck
    // at the foot of it while the other side walked in.
    let dive_order = matches!(order, Order::Push { dive: true, .. }) && super::knob(f.team, "DIVE_PERCH", 0.0) <= 0.0;
    if dive_order && !bot.manning {
        bot.route.clear();
    }
    // A man the commander posted holds his post (`HOLD_PERCH`): the house
    // let him wander up a vantage route off it, and a whole assault
    // reserve ended up on the same two roofs.
    let posted = matches!(order, Order::Hold { .. }) && super::knob(f.team, "HOLD_PERCH", 0.0) <= 0.0;
    if posted && !bot.manning && super::knob(f.team, "HOLD_PERCH", 0.0) <= 0.0 {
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
            // A post on a touch circle is stood near its middle
            // (`POST_TOL` m): 2.2m out, a dodge or a blast's shove put the
            // KOTH sentry over the 3m edge. (1m: KOTH vs quartz hold 5325
            // -> 5107 over 64 games — level; the attack's scatter round the
            // flag is ~5m whether he stands in its middle or not.)
            // INSIDE THE CIRCLE (`POST_MARGIN` m): a post off the flag's
            // middle is stood closer still, so the man on it is inside the
            // 3m touch circle — the assault defense's flag guards are
            // posted 1.6m out, and with 2.2m of slack stood up to 3.8m
            // from the flag: not on it at all. (Off: on round 51's seed
            // 14100 quartz's attack took 8 flags without, 0 with — but over
            // 32 games both ways, seeds 22000+/23000+, the defense lost 6
            // with and 6 without: one replay of assault is no evidence.)
            let off = koth
                .map(|k| k.flag_pos)
                .into_iter()
                .chain(conquest.iter().flat_map(|c| c.points.iter().map(|p| p.pos)))
                .chain(assault.map(|a| a.flags[a.front.min(a.flags.len() - 1)].0))
                .map(|o| Vec2::new(o.x - at.x, o.z - at.z).length())
                .filter(|d| *d < 3.0)
                .fold(f32::INFINITY, f32::min);
            let margin = super::knob(f.team, "POST_MARGIN", -1.0);
            let tol = if off.is_finite() && margin >= 0.0 {
                (3.0 - off - margin).clamp(0.5, 2.2)
            } else if off.is_finite() {
                super::knob(f.team, "POST_TOL", 2.2)
            } else {
                2.2
            };
            let d2 = (at.x - pos.x).powi(2) + (at.z - pos.z).powi(2);
            if d2 > tol * tol {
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
                // (`AS_SEP` m: a rocket kills a man 4.7m from its burst,
                // and against the sparring partner's launchers the attack
                // lost 0.8 men a rocket at the house's 7m.)
                let sep = super::knob(f.team, "AS_SEP", 7.0);
                for (e2, team, ap, _, alive) in snapshot {
                    if *e2 == entity || *team != f.team || !alive {
                        continue;
                    }
                    let da = Vec3::new(pos.x - ap.x, 0.0, pos.z - ap.z);
                    let d = da.length();
                    if d < sep && d > 1e-3 {
                        g += da / d * (1.0 - d / sep) * 0.9;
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
    // FIGHT AS A BODY (`TDM_LEASH` m): a skirmisher strays no farther than
    // this from the side's point (the commander's `TDM_GROUP` anchor) to
    // chase a fight — past it he makes back for the point, throwing on
    // the way. Against quartz's 6b25c62 our men fought spread man by man
    // (the frames before our deaths: one of ours, no mate in sight, an
    // arc of four to six of its men 20-35m out), every local rule on top
    // of that level or worse (kills 0.59-0.78 of its, 0.72 without).
    // (Off: worse still, 16 seeds both ways — 15m 0-31-1 (0.63), 20m
    // 1-30-1 (0.66), 30m 3-28-1 (0.70); with `ALONE` 25 0.62, with
    // `TDM_GROUP` 8 0.65.)
    let tdm_leash = super::knob(f.team, "TDM_LEASH", 0.0);
    let leashed_back = tdm_leash > 0.0 && matches!(order, Order::Skirmish { .. }) && my_anchor_d > tdm_leash;
    if leashed_back {
        bot.move_target = Some(Vec3::new(anchor.x, 0.0, anchor.z));
    }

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
    // A posted man knocked off his post (a dodge) goes straight back to
    // it (`POST_RETURN`): off it, the combat positioning took him (cover
    // while reloading, the pref band), and on the KOTH hold trace the
    // flag's sentry stood 5-14m off it while the other side walked on.
    // (1: every post; 2: only a post on an objective's touch circle —
    // the flag's sentry.)
    let post_return = super::knob(f.team, "POST_RETURN", 2.0);
    let returning = matches!(order, Order::Hold { at } if !hold_ground
        && (post_return == 1.0 || (post_return >= 2.0 && objective_at(at))));
    let pressing = matches!(order, Order::Push { dive: true, .. })
        || returning
        || leashed_back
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
        if !on_route && !dive_order && !posted && rng.chance(prefs.perch_chance) && try_pick_route(bot, perches, anchor, pos, rng, claimed) {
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
        if !on_route && !dive_order && !posted && rng.chance(prefs.perch_chance * 0.8) && try_pick_route(bot, perches, anchor, pos, rng, claimed) {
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
    if !own_arm
        && f.cooldown <= 0.0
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
        // `systems::bot_throw_miss` scatters every brain's throw — so aim
        // true here: missing on top of it would miss twice.)
        let err = 0.0;
        let (ex, ez) = (rng.range(-err, err), rng.range(-err, err));
        let lob = !has_los || rng.chance(prefs.high_arc_chance);
        // LEAD (`LEAD_K`): by his motion over the time until the grenade
        // goes off — the full fuse on a lob, the flight plus the cook on a
        // flat throw — times `LEAD_K`: men change direction, so a third of
        // it (TDM self-play: 0.3 beat the house's ~1 s rule 20-11-1, 0.6
        // lost 3-28, 0.9 0-32). Negative: the house's rule.
        let lead = if lead_k < 0.0 {
            ed / (speed * 0.7) * 0.7
        } else if lob {
            sfuse.min(2.55) * lead_k
        } else {
            (ed / speed + 0.45) * lead_k
        };
        let (ax, az) = (epos.x + evel.x * lead + ex, epos.z + evel.z * lead + ez);
        let aim = Vec3::new(ax, surface_below(terrain, blocks, ax, az, epos.y + 0.6) + 0.5, az);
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
                // Cooked to burst `FUSE_PAD` after it arrives (the house
                // gave 0.45s — time for him to see it and run).
                shot = Some((v / vs, vs, (tof + super::knob(f.team, "FUSE_PAD", 0.45)).clamp(0.3, sfuse)));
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
                // The arm's rest: the house rolled 1.1-2.2s; the engine's
                // floor is `CD_MIN` (`CD_FAST`: rest no longer than that).
                f.cooldown = if super::knob(f.team, "CD_FAST", 0.0) > 0.0 { ai_cfg::CD_MIN } else { rng.range(ai_cfg::CD_MIN, ai_cfg::CD_MAX) };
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
    // The man on the flag (`leashed`) goes for one only inside his leash:
    // charging a man 6-12m off took the KOTH sentry off the flag while
    // another walked onto it.
    let chase_ok = match order {
        Order::Hold { at } if leash > 0.0 && objective_at(at) => Vec2::new(epos.x - at.x, epos.z - at.z).length() < leash,
        _ => true,
    };
    if !on_route && chase_ok && (ed < ai_cfg::THROW_MIN || (held && ed < ai_cfg::CLOSE_QUARTERS)) {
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

    // NO LONE ADVANCE (`TDM_REIN` m): past this from the side's point a
    // skirmisher closes on nobody — he strafes or gives ground, but he
    // doesn't walk out ahead of his mates into their pairs (`TDM_LEASH`
    // walked him back and lost: the walk back was the exposure). (Off:
    // ruinous — 15m 0.23 of its kills, 25m 0.24, 35m 0.26.)
    let rein = super::knob(f.team, "TDM_REIN", 0.0);
    let reined = rein > 0.0 && matches!(order, Order::Skirmish { .. }) && my_anchor_d > rein;
    if !has_los && ed > prefs.lob_range && !reined {
        // Can't even lob from here; push toward the enemy to regain an angle.
        bot.move_target = Some(Vec3::new(
            (pos.x + epos.x) * 0.5 + rng.range(-4.0, 4.0),
            0.0,
            (pos.z + epos.z) * 0.5 + rng.range(-4.0, 4.0),
        ));
    } else if ed > prefs.pref_max && !reined {
        // SLANT IN (`APPROACH_ANGLE` degrees): close on him at an angle off
        // the line, the side drawn afresh every 3.2s — not straight down
        // it, where every throw of his lands. Against quartz's 6b25c62,
        // which keeps 26m and gives ground, closing at all was what kept
        // us alive (`TDM_REIN` 0.24 of its kills, 0.72 closing). (Off:
        // worse the wider — 25 deg 0.71, 40 0.66, 55 0.58, 70 0.47.)
        let slant = super::knob(f.team, "APPROACH_ANGLE", 0.0).to_radians();
        if slant > 0.0 {
            let leg = (stats.time / 3.2).floor() as u64;
            let mut x = leg.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (entity.to_bits().wrapping_mul(0xBF58_476D_1CE4_E5B9));
            x ^= x >> 31;
            let side = if x % 2 == 0 { 1.0 } else { -1.0 };
            let to = Vec2::new(epos.x - pos.x, epos.z - pos.z) / ed;
            let dir = Vec2::from_angle(slant * side).rotate(to);
            bot.move_target = Some(Vec3::new(pos.x + dir.x * ed, 0.0, pos.z + dir.y * ed));
        } else {
            bot.move_target = Some(Vec3::new(epos.x, 0.0, epos.z));
        }
    } else if ed < prefs.pref_min {
        let away = Vec3::new(pos.x - epos.x, 0.0, pos.z - epos.z).normalize_or_zero();
        bot.move_target = Some(pos + away * 12.0);
    } else if reined && !has_los {
        bot.move_target = None;
    } else if has_los && (bot.move_target.is_none() || rng.chance(0.35)) {
        let px = -(epos.z - pos.z) / ed;
        let pz = (epos.x - pos.x) / ed;
        let s = if rng.chance(0.5) { 1.0 } else { -1.0 };
        bot.move_target = Some(Vec3::new(pos.x + px * 9.0 * s, 0.0, pos.z + pz * 9.0 * s));
    }
}


/// Pick a rooftop route whose vantage is near `anchor` and whose entrance
/// is near the bot. Returns true if one was adopted.
fn try_pick_route(bot: &mut Bot, perches: &Perches, anchor: Vec3, pos: Vec3, rng: &mut Rng, claimed: &[Vec3]) -> bool {
    let mut best: Option<(f32, &Vec<Vec3>)> = None;
    for r in &perches.0 {
        let top = r[r.len() - 1];
        if claimed.iter().any(|c| c.distance(top) < 3.0) {
            continue;
        }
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
    // A man knocked off his plan (a dodge, mates easing apart) whose next
    // waypoint is now behind a wall plans again (`REPLAN_SHUT`): the
    // house kept the old waypoint until the goal moved, and pressed into
    // a garden wall for seconds mid-race.
    let shut = super::knob(f.team, "REPLAN_SHUT", 1.0) > 0.0
        && bot.path.first().is_some_and(|w| walled(blocks, pos, Vec3::new(w.x - pos.x, 0.0, w.z - pos.z).normalize_or_zero()) || !open_line(terrain, blocks, pos, *w));
    if bot.route.is_empty() && bot.path_cd <= 0.0 && (((bot.path.is_empty() || drift > 2.0) && walled(blocks, pos, dir)) || shut) {
        bot.path = way(terrain, blocks, pos, t, f.team);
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
    // Double-time to the front when not in a fight; in one, the house
    // walked (`RUN`: the multiple of `BOT_SPEED` in a fight — the engine
    // lets a soldier run 1.35 x anywhere).
    f.wish_speed = fcfg::BOT_SPEED * if bot.engaged { super::knob(f.team, "RUN", 1.35) } else { 1.35 };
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
