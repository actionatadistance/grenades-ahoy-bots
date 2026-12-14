//! ANVIL's ASSAULT GUN, forked from the house's (`classic::assault_gun`):
//! it grinds up the flag chain toward the front, shells defenders at long
//! range with an inaccurate but devastating cannon, works its JOB (the
//! front's battery, then the densest knot of defenders, then the
//! barricade) and charges with the infantry when the commander calls the
//! assault (`AttackFocus`). Movement is a POTENTIAL FIELD: no rails — the
//! hull rolls downhill in an energy landscape (see `command`).
//!
//! DEATH ECONOMICS: a dead hull is replaced AT ONCE, whole, at the last
//! captured base (`vehicles::tank_system`: the respawn timer is the
//! attackers' wave period, 0) — it costs only the drive back to the
//! front. The house gun was built to survive: it walls off the launchers'
//! kill zones and a hull under 35% hangs back 80m. On round 54's map it
//! parked in view of the front's battery, took three rockets (308hp) in a
//! second, backed off and sat 100m out while the first flag took 140s
//! (the sparring partner's gun, through the same battery, had it in 31s);
//! over 8 seeds the sparring partner's gun worked 58-75m from the front
//! (ours 84-101m), lost 2-7 hulls a game, and its attack finished every
//! time (ours 6 of 8). The caution is knobs: `GUN_MAULED` (the share of hp
//! under which it hangs back), `GUN_THREAT` (the launchers' hills),
//! `GUN_CHARGE` (advance on the flag whenever it isn't mauled). CHARGE,
//! never mauled: our attack vs quartz's defense, 32 seeds (22000+), won
//! 23 -> 27, finished faster on 22 seeds and slower on 8 (mean 462 ->
//! 427s, first flag 115 -> 90s) for 2.8 hulls lost a game (0.7); never
//! mauled alone or the hills at 0.3 did about half as much.

use std::collections::BTreeMap;

use bevy::prelude::*;

use super::super::classic::AttackFocus;
use super::knob;
use crate::core::brain::{Aim, HullCmd, InfantryView};
use crate::core::config::{emplacement as ecfg, tank as tcfg};
use crate::core::nav;
use crate::core::systems::los_clear;
use crate::core::vehicles::wrap_angle;

/// What the brain remembers about one of its hulls.
pub struct GunMem {
    /// Flag-chain waypoint it's driving toward: the chain follows the
    /// road, so the hull stops cross-countrying through buildings.
    waypoint: usize,
    /// Seconds of committed advance remaining — once it starts closing on
    /// a broken line it presses for this long instead of reversing the
    /// moment the picture flickers.
    commit: f32,
    /// The defender the gun is on (sticky between ticks).
    target: Option<Entity>,
}

/// Orders for the side's hulls this tick.
pub fn command(guns: &mut BTreeMap<Entity, GunMem>, focus: &AttackFocus, view: &InfantryView) -> Vec<(Entity, HullCmd)> {
    let Some(assault) = view.assault.filter(|a| a.winner.is_none() && a.setup_left <= 0.0) else {
        return Vec::new();
    };
    let (terrain, blocks) = (view.terrain, view.blocks);
    let dt = view.dt;
    let front = assault.front.min(assault.flags.len() - 1);
    guns.retain(|e, _| view.hulls.iter().any(|h| h.e == *e));
    let mut orders = Vec::new();
    for h in &view.hulls {
        let mem = guns.entry(h.e).or_insert(GunMem { waypoint: front, commit: 0.0, target: None });
        let pos = h.pos;
        // Drive the flag chain (= the road) instead of a straight line
        // through whatever captured bases lie between here and the
        // front: advance the waypoint as each is reached.
        mem.waypoint = mem.waypoint.min(front);
        let wp = assault.flags[mem.waypoint].0;
        if mem.waypoint < front && (wp.x - pos.x).powi(2) + (wp.z - pos.z).powi(2) < 12.0 * 12.0 {
            mem.waypoint += 1;
        }
        // POTENTIAL FIELD: the front waypoint is a shallow global slope,
        // live rocket mounts are steep LOS-GATED hills (a mount that can't
        // see a spot adds nothing there, so buildings carve safe valleys
        // the hull naturally hugs and shoots from), enemy infantry are
        // small bumps, and the cannon's minimum arc makes the last 30m to
        // the flag a wall. Overwatch creep, jockeying for fire lanes,
        // backpedaling from grenadiers, and cover-hugging transit all
        // FALL OUT of the argmin instead of being scripted cases.
        let fp = assault.flags[front].0;
        // Threats are mounts that can actually FIRE: crewed, or at the
        // front fort where a crew can take them. Empty launchers on forts
        // already captured are scenery — counting them walled the hull
        // into a valley between phantom kill zones, 200m from the fight.
        let live_mounts: Vec<Vec3> = view
            .emplacements
            .0
            .iter()
            .filter(|e| e.alive && (e.occupant.is_some() || (e.pos.x - fp.x).powi(2) + (e.pos.z - fp.z).powi(2) < 40.0 * 40.0))
            .map(|e| e.pos)
            .collect();
        // AGGRESSIVE: the hull charges with the infantry whenever the
        // commander calls the assault (or the line is broken). Once it
        // starts closing it commits for 8s. Only a mauled hull (<35% hp)
        // hangs back.
        let mauled = h.hp < tcfg::HP * knob(view.team, "GUN_MAULED", 0.0);
        if !mauled && (focus.general_assault || focus.line_broken || knob(view.team, "GUN_CHARGE", 1.0) > 0.0) {
            mem.commit = 8.0;
        }
        mem.commit = (mem.commit - dt).max(0.0);
        let advance_ok = !mauled && mem.commit > 0.0;
        let muzzle = pos + Vec3::Y * tcfg::TURRET;

        // Target: the defender the turret can actually TRACK, from the
        // side's picture. Nearest used to win, but a man crossing at 30m
        // sweeps the bearing faster than the turret traverses, so the gun
        // chased and never fired. Score = seconds to slew onto him + how
        // fast his bearing moves + a penalty for being close; the current
        // target gets a stickiness bonus. (No max range: a line of sight
        // is the limit; the min dead zone stays — the cannon can't
        // depress onto a point-blank target.)
        let mut best: Option<(f32, Vec3, Vec3)> = None;
        let mut best_score = f32::INFINITY;
        let mut best_e: Option<Entity> = None;
        let mut reds: Vec<Vec3> = Vec::new();
        let mut blues: Vec<Vec3> = Vec::new();
        for f in view.fighters.iter().filter(|f| f.alive) {
            if f.team == view.team {
                blues.push(f.pos);
                continue;
            }
            reds.push(f.pos);
            let target = f.pos + Vec3::Y * 0.9;
            let d = muzzle.distance(target);
            if d < tcfg::RANGE_MIN {
                continue;
            }
            let to = Vec3::new(target.x - pos.x, 0.0, target.z - pos.z) / d.max(1.0);
            let crossing = (f.vel.x * to.z - f.vel.z * to.x).abs() / d; // rad/s of bearing
            let slew = wrap_angle((-to.x).atan2(-to.z) - h.turret).abs() / tcfg::TRAVERSE;
            let mut score = slew + crossing * 25.0 + (tcfg::PREFERRED_MIN - d).max(0.0) * 0.06;
            if mem.target == Some(f.e) {
                score -= 1.0;
            }
            // Shoot whoever is shooting at you: a launcher gunner in view
            // (he can see us too) outranks the infantry.
            if view.emplacements.0.iter().any(|e| e.alive && e.occupant == Some(f.e)) {
                score -= 3.0;
            }
            if score < best_score && los_clear(terrain, blocks, muzzle, target) {
                best_score = score;
                best = Some((d, target, f.vel));
                best_e = Some(f.e);
            }
        }
        mem.target = best_e;

        // The JOB right now, in priority order: the front's battery if
        // any of it still stands (nearest live mount to the front flag);
        // then ARTILLERY ON CALL — the densest knot of defenders near the
        // front, provided no friendly is inside the shell's burst; then
        // the barricade. The landscape is built around doing that job from
        // the least-exposed ground.
        let prev = assault.flags[front.saturating_sub(1)].0;
        let toward = Vec3::new(prev.x - fp.x, 0.0, prev.z - fp.z).normalize_or_zero();
        let wall = fp + toward * 26.0 + Vec3::Y * 1.0;
        let mut knot: Option<(usize, Vec3)> = None;
        for r in &reds {
            if (r.x - fp.x).powi(2) + (r.z - fp.z).powi(2) > 45.0 * 45.0 {
                continue;
            }
            let n = reds.iter().filter(|o| (o.x - r.x).powi(2) + (o.z - r.z).powi(2) < 8.0 * 8.0).count();
            let safe = blues.iter().all(|b| (b.x - r.x).powi(2) + (b.z - r.z).powi(2) > 13.0 * 13.0);
            if safe && knot.map_or(true, |(bn, _)| n > bn) {
                knot = Some((n, *r));
            }
        }
        let bombard = live_mounts
            .iter()
            .filter(|m| (m.x - fp.x).powi(2) + (m.z - fp.z).powi(2) < 60.0 * 60.0)
            .min_by(|a, b| a.distance_squared(fp).total_cmp(&b.distance_squared(fp)))
            .copied()
            .or(knot.map(|(_, p)| p + Vec3::Y * 0.9))
            .unwrap_or(wall);
        // The energy landscape. Every term is a slope, and the hull just
        // drives downhill:
        //  - the current waypoint pulls gently (the global slope);
        //  - the WORK term wants the gun within range of the job — being
        //    out of range of it is uphill;
        //  - each live rocket mount that could ENGAGE a spot (line of
        //    sight; launchers engage a hull at any range they can see it)
        //    piles a steeper hill over its whole kill zone — masked ground
        //    stays flat, which is exactly what cover means. Work slope <
        //    threat slope, so the job never drags the hull into a
        //    launcher's face; any masked pocket in range is a valley;
        //  - enemy infantry inside grenade range are sharp bumps (the
        //    cannon can't depress inside 22m);
        //  - the last 30m to the flag is a wall until the assault is
        //    called, when the landscape collapses to pure distance to the
        //    flag and the hull charges;
        //  - a mauled hull feels an extra slope pushing it out to 80m.
        let at_front = mem.waypoint == front;
        let wp_target = if at_front { fp } else { assault.flags[mem.waypoint].0 };
        let threat_w = knob(view.team, "GUN_THREAT", 1.0);
        let energy = |p: Vec3| -> f32 {
            let df = ((wp_target.x - p.x).powi(2) + (wp_target.z - p.z).powi(2)).sqrt();
            if advance_ok {
                return df;
            }
            let mut u = 0.35 * df;
            let db = ((bombard.x - p.x).powi(2) + (bombard.z - p.z).powi(2)).sqrt();
            u += (db - 55.0).max(0.0) * 1.4;
            if at_front && df < 30.0 {
                u += (30.0 - df) * 3.0;
            }
            if mauled {
                u += (80.0 - df).max(0.0) * 1.2;
            }
            for m in &live_mounts {
                let d = m.distance(p);
                // (The threat ray starts at the launcher's MUZZLE: lower,
                // it starts inside the parapet and every lane reads
                // blocked.)
                if los_clear(terrain, blocks, *m + Vec3::Y * ecfg::MUZZLE, p + Vec3::Y * tcfg::TURRET) {
                    u += ((ecfg::RANGE_MAX - d).max(0.0) * 1.8 + 15.0) * threat_w;
                }
            }
            for r in &reds {
                let d = ((r.x - p.x).powi(2) + (r.z - p.z).powi(2)).sqrt();
                if d < 24.0 {
                    u += (24.0 - d) * 1.5;
                }
            }
            u
        };
        let (goal, standoff) = if advance_ok {
            (fp, 6.0)
        } else {
            // Descend: try eight bounds around the hull, keep the best spot
            // (or stay put — with a small bonus so equilibria are restful).
            // A spot a launcher can see is never restful: launchers don't
            // lead, so a parked hull took ~1.7x the hits of a moving one.
            // Only open ground is a place to be: a spot the hull can't sit
            // on clean (wedged against a wall, up on a rubble heap) is
            // never restful, and one it couldn't park on isn't a candidate.
            let watched = live_mounts.iter().any(|m| los_clear(terrain, blocks, *m + Vec3::Y * ecfg::MUZZLE, pos + Vec3::Y * tcfg::TURRET));
            let open = |p: Vec3| nav::tank_drivable(terrain, blocks, p.x.floor() as i32, p.z.floor() as i32, 2);
            let mut best_p = pos;
            let lopsided = h.pitch.abs() + h.roll.abs() > 0.25;
            let mut best_u = energy(pos) + if watched { 20.0 } else { -1.0 } + if open(pos) && !lopsided { 0.0 } else { 25.0 };
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                let cand = pos + Vec3::new(a.cos(), 0.0, a.sin()) * 12.0;
                if !open(cand) {
                    continue;
                }
                let u = energy(cand);
                if u < best_u {
                    best_u = u;
                    best_p = cand;
                }
            }
            (best_p, 1.5)
        };

        // The GUN works independently of the hull: it fires on the move.
        // On a man in view: lay on his FEET with a lead (the shell has to
        // land at him). Nobody in view: work the job — the battery, then
        // the barricade, both fixed known positions, so masked ground is
        // no excuse (the engine lofts it over). A long-blocked hull lays
        // dead ahead and saves the round for the breach.
        let breach = h.blocked > tcfg::BREACH_AFTER;
        let bombard_d = muzzle.distance(bombard);
        let (lay, bombarding) = match best {
            _ if breach => (Some(pos + Vec3::new(-h.yaw.sin(), 0.0, -h.yaw.cos()) * 5.0), false),
            Some((d, target, tvel)) => (Some(target - Vec3::Y * 0.9 + tvel * (d / tcfg::SHOT_SPEED) * 0.8), false),
            None if bombard_d >= tcfg::RANGE_MIN => (Some(bombard), true),
            None => (None, false),
        };
        orders.push((
            h.e,
            HullCmd {
                goal,
                cruise: best.is_none(),
                track: mem.target,
                aim: lay.map_or(Aim::Hold, Aim::Point),
                fire: lay.is_some() && !breach,
                standoff,
                bombard: bombarding,
            },
        ));
    }
    orders
}
