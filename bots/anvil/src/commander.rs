//! ANVIL's COMMANDER: one planner per mode, each turning the board into
//! an order per man (`classic::commander::Order`, carried out by the
//! house executor).

use bevy::prelude::*;

use super::infantry::Board;
use super::knob;
use crate::core::brain::classic::commander::Order;
use crate::core::rng::Rng;

/// Take the man nearest `p` off the list (one already on order `keep`
/// counts as closer: posts don't churn every plan).
fn take(men: &mut Vec<(Entity, Vec3, Order)>, p: Vec3, keep: impl Fn(&Order) -> bool) -> Option<(Entity, Vec3, Order)> {
    let d = |m: &(Entity, Vec3, Order)| Vec2::new(m.1.x - p.x, m.1.z - p.z).length() - if keep(&m.2) { 12.0 } else { 0.0 };
    let i = (0..men.len()).min_by(|a, b| d(&men[*a]).total_cmp(&d(&men[*b])))?;
    Some(men.swap_remove(i))
}

fn flat(a: Vec3, b: Vec3) -> f32 {
    Vec2::new(a.x - b.x, a.z - b.z).length()
}

/// The share of contenders who go for the flag itself (the rest fight
/// round it): 3 of 8 (the house's) lost 11-13 to it, 5 of 8 won 21-3,
/// and at 16 a side 10 won 13-3 where 5 lost 5-11. Against the sparring
/// partner's hill all of them: the rest sat 35-50m out (dodging, or
/// backed off to heal) while it kept a man on the flag, and its hold
/// was never broken — hold 450 -> 1024 and 353 -> 1764 over 16 games
/// (vs the house still 16-0).
const DIVERS: f32 = 1.0;

/// KOTH. A flag only flips when one side is on it alone, so the OWNER
/// keeps a SENTRY standing on it — the hill can't be taken without
/// killing him first — and rings the rest round it, most of the ring
/// on the side the enemy has been seen. The CONTENDER, who respawns at
/// the map edge, doesn't feed the hill one man at a time: it gathers at
/// a staging point outside throwing range and goes in together.
pub fn koth(b: &Board, rng: &mut Rng) -> Vec<(Entity, Order)> {
    let Some(k) = b.view.koth else { return Vec::new() };
    let fp = k.flag_pos;
    let mut men = b.men.clone();
    let mut out = Vec::new();
    // Where the enemy comes from: the mean bearing of what we've seen.
    let threat = b.enemies.iter().fold(Vec2::ZERO, |a, e| a + Vec2::new(e.pos.x - fp.x, e.pos.z - fp.z).normalize_or_zero());
    // (`K_EDGE`: with nobody of his in the picture, his map edge — the
    // engine respawns the side off the hill at its own edge, blue -x and
    // red +x — is where he comes from.)
    let edge = (knob(b.team, "K_EDGE", 0.0) > 0.0).then(|| if b.team == 0 { 0.0 } else { std::f32::consts::PI });
    let threat_ang = (threat.length() > 0.3).then(|| threat.y.atan2(threat.x)).or(edge);
    let var = std::env::var("ANVIL_KOTH").unwrap_or_default();
    if k.owner == Some(b.team) && var.contains("house-own") {
        let n = men.len();
        let mut i = 0;
        while let Some(m) = take(&mut men, fp, |o| matches!(o, Order::Hold { .. })) {
            let ang = i as f32 / n.max(1) as f32 * std::f32::consts::TAU;
            out.push((m.0, Order::Hold { at: fp + Vec3::new(ang.cos(), 0.0, ang.sin()) * rng.range(7.0, 14.0) }));
            i += 1;
        }
    } else if k.owner != Some(b.team) && var.contains("house-con") {
        let mut i = 0;
        while let Some(m) = take(&mut men, fp, |o| matches!(o, Order::Push { .. })) {
            let dive = i < 3;
            let jitter = Vec3::new(rng.range(-9.0, 9.0), 0.0, rng.range(-9.0, 9.0));
            out.push((m.0, Order::Push { to: if dive { fp } else { fp + jitter }, dive }));
            i += 1;
        }
    } else if k.owner == Some(b.team) {
        // SENTRIES (`K_SENTRY` men): the hill flips the moment one of his
        // touches it alone, so more than one of ours stands on it — spread
        // round a `K_SENTRY_R` circle inside the touch radius, so one burst
        // on the flag doesn't clear them all.
        let sentries = knob(b.team, "K_SENTRY", 1.0) as usize;
        let sr = knob(b.team, "K_SENTRY_R", 0.0);
        // PILE ON (`K_PILE` m): while an enemy is that close to the flag —
        // just after a race won by a pace, the losers are still at the
        // gate — everyone within `K_PILE` + 10m stands on it (spread over
        // `K_PILE_R` inside the touch circle): the hill flips only when
        // one of his touches it alone. (On the race traces quartz took
        // the hill back 1-6s after we won it while ours walked out to
        // the rings.) Off: vs quartz hold 3204 -> 2440 at 15m, 1515 at
        // 25m; with the race knobs (K_RACE_HOLD 10, K_RACE_SPACING 4)
        // 1764, those alone 1683 — one grenade finds the pile.
        let pile = knob(b.team, "K_PILE", 0.0);
        let near_foe = b.enemies.iter().map(|e| flat(e.pos, fp)).fold(f32::INFINITY, f32::min);
        let (sentries, sr) = if pile > 0.0 && near_foe < pile {
            (men.iter().filter(|m| flat(m.1, fp) < pile + 10.0).count().max(sentries), knob(b.team, "K_PILE_R", 1.8))
        } else {
            (sentries, sr)
        };
        // A WOUNDED SENTRY is relieved (`K_SENTRY_HP`): the man on the flag
        // is the first target on the map, and on the hold trace the hill
        // fell when he died and the next man was a ring away — under this
        // hp he hands the post to the nearest man in better shape and goes
        // out to the ring to heal.
        let min_hp = knob(b.team, "K_SENTRY_HP", 0.0);
        let hp = |e: Entity| b.view.units.iter().find(|u| u.e == e).map_or(100.0, |u| u.body.hp);
        // The sentry keeps his post over a nearer man only while he's on
        // the circle (`K_SENTRY_STICK` m; 0: wherever he is, 12m's
        // preference) — knocked or dodged off it, the post goes to the
        // man nearest it.
        let stick = knob(b.team, "K_SENTRY_STICK", 0.0);
        for i in 0..sentries.min(men.len()) {
            let ang = i as f32 * std::f32::consts::TAU / sentries.max(1) as f32;
            let at = if sentries > 1 { fp + Vec3::new(ang.cos(), 0.0, ang.sin()) * sr } else { fp };
            let pick = if min_hp <= 0.0 && stick > 0.0 {
                let cost = |m: &(Entity, Vec3, Order)| {
                    let holding = matches!(m.2, Order::Hold { at: h } if flat(h, at) < 1.0);
                    flat(m.1, at) - if holding && flat(m.1, at) < stick { 12.0 } else { 0.0 }
                };
                (0..men.len()).min_by(|x, y| cost(&men[*x]).total_cmp(&cost(&men[*y]))).map(|i| men.swap_remove(i))
            } else if min_hp > 0.0 {
                let cost = |m: &(Entity, Vec3, Order)| {
                    let holding = matches!(m.2, Order::Hold { at: h } if flat(h, at) < 1.0);
                    let weak = hp(m.0) < min_hp;
                    flat(m.1, at) - if holding && !weak { 12.0 } else { 0.0 } + if weak { 40.0 } else { 0.0 }
                };
                (0..men.len()).min_by(|x, y| cost(&men[*x]).total_cmp(&cost(&men[*y]))).map(|i| men.swap_remove(i))
            } else {
                take(&mut men, at, |o| matches!(o, Order::Hold { at: h } if flat(*h, at) < 1.0))
            };
            if let Some(m) = pick {
                out.push((m.0, Order::Hold { at }));
            }
        }
        // FREE HOLDERS (`K_FREE`): past the sentries the holders fight
        // round the hill as they see fit — the sparring partner's held
        // with one man on the flag and the rest met the attack 10-45m
        // out, where anvil's ring stood 8-13m from it.
        if knob(b.team, "K_FREE", 0.0) > 0.0 {
            for m in men {
                out.push((m.0, Order::Push { to: fp, dive: false }));
            }
            return out;
        }
        let dyn_k = knob(b.team, "K_DYN", 0.0);
        // (`K_ARC`: the ring's span, in half-turns. Holding, the
        // sparring partner kept ~90% of its screen on the attack's half
        // of the hill; ours, spread over 1.3, 58-78%.)
        let arc = knob(b.team, "K_ARC", 1.3);
        let near_threat = b.enemies.iter().map(|e| flat(e.pos, fp)).fold(f32::INFINITY, f32::min);
        let ring_scale = if dyn_k > 0.0 { (near_threat * dyn_k / knob(b.team, "K_R1", 18.0)).clamp(0.45, 1.0) } else { 1.0 };
        let n = men.len();
        // STABLE POSTS (`K_STABLE`): the ring is laid out afresh every
        // look — its bearing follows the picture, its spacing the count —
        // and post by post each took the man nearest it, so every shift
        // cascaded round the ring: on the hold trace against quartz the
        // ring men changed posts 22 times a minute, 15m a time, and ran
        // 38% of the time. Here the closest man-post pair goes first
        // (a man by where his post was, if he had one), so a man keeps the
        // post that moved under him. Off: vs quartz (64 games, seeds
        // 26000) held 110 -> 88 min, it took our hill 1.63 -> 1.83 times
        // a minute held — the churn isn't what loses the hill.
        if knob(b.team, "K_STABLE", 0.0) > 0.0 {
            let mut posts: Vec<Vec3> = (0..n)
                .map(|i| {
                    let f = (i as f32 + 0.5) / n.max(1) as f32;
                    let ang = match threat_ang {
                        Some(t) => t + (f - 0.5) * std::f32::consts::PI * arc,
                        None => f * std::f32::consts::TAU,
                    };
                    let r = if i % 2 == 0 { knob(b.team, "K_R1", 18.0) } else { knob(b.team, "K_R2", 30.0) } * ring_scale;
                    fp + Vec3::new(ang.cos(), 0.0, ang.sin()) * r
                })
                .collect();
            let from = |m: &(Entity, Vec3, Order)| match m.2 {
                Order::Hold { at } if flat(at, fp) > 3.0 => at,
                _ => m.1,
            };
            while !men.is_empty() && !posts.is_empty() {
                let (mut bm, mut bp, mut bd) = (0, 0, f32::INFINITY);
                for (mi, m) in men.iter().enumerate() {
                    for (pi, p) in posts.iter().enumerate() {
                        let d = flat(from(m), *p);
                        if d < bd {
                            (bm, bp, bd) = (mi, pi, d);
                        }
                    }
                }
                let (m, at) = (men.swap_remove(bm), posts.swap_remove(bp));
                out.push((m.0, Order::Hold { at }));
            }
        }
        for i in 0..men.len() {
            // Spread over a half-circle facing the threat (all round with
            // no picture), two ranks.
            let f = (i as f32 + 0.5) / n.max(1) as f32;
            let ang = match threat_ang {
                Some(t) => t + (f - 0.5) * std::f32::consts::PI * arc,
                None => f * std::f32::consts::TAU,
            };
            // Out where the attack comes from (18m and 30m): with a sentry
            // on the flag itself, the ring at 8-13m only met attackers
            // already within a dash of it; the sparring partner's holders
            // met them 10-45m out. Hold vs quartz 2312 -> 3282, 1733 ->
            // 3606 over 32 games (22/36m 2519; vs the house 8-0). Vs the
            // new quartz, 64 games, seeds 26000, by the rate it takes our
            // hill per minute held: 18/30 1.63, 24/36 1.79, 28/40 1.71;
            // an inner rank at the inner wall, 6/30 1.53, 8/30 1.65.
            // (`K_DYN`: rings drawn in toward the flag while the nearest
            // enemy is close to it — just after a capture the fight is at
            // the flag, and posts 18-30m out walked the takers off it. Off:
            // hold 2643 -> 2290 at 1.0, 1601 at 1.5, over 32 games.)
            let r = if i % 2 == 0 { knob(b.team, "K_R1", 18.0) } else { knob(b.team, "K_R2", 30.0) } * ring_scale;
            let at = fp + Vec3::new(ang.cos(), 0.0, ang.sin()) * r;
            if let Some(m) = take(&mut men, at, |o| matches!(o, Order::Hold { .. })) {
                out.push((m.0, Order::Hold { at }));
            }
        }
        let _ = rng;
    } else if k.owner.is_some() && knob(b.team, "K_FLANK", 0.0) > 0.0 && men.len() >= 4 {
        // FLANK (`K_FLANK`): on the siege trace the owner pushed his men
        // out 25-40m toward ours and left one sentry on the flag, while
        // ours, pressing in from where they respawn, sat pinned 45-55m out
        // dodging. So a FIXING party (`K_FIX` of the men, the ones nearest
        // our side's gate) keeps his line busy from where we come, and the
        // DIVERS loop to the side gates, wait outside them, and go in on
        // the WAVE clock: launched so they reach the flag late in his
        // reinforcement cycle, while his dead are still dead. (Re-measured
        // with the late dash on, vs the new quartz, 64 games, seeds 26000:
        // our take rate per minute of his hold 0.62 -> 0.36, 0.39 with
        // `K_FAR` — his holders stand on our side, but the walk round and
        // the wait cost more than the empty back of the fort gives. Vs
        // quartz 2f0b341, whose screen stands 15-45m out on our side, 64
        // games (26000): 0-64 every way, our take rate 0.08/min (base),
        // 0.04 (flank), 0.06 (far), 0.06 (`K_REGROUP` 6 at 55m).)
        let centre = men.iter().fold(Vec3::ZERO, |a, m| a + m.1) / men.len() as f32;
        let came = Vec2::new(centre.x - fp.x, centre.z - fp.z).normalize_or(Vec2::X);
        let axes = [Vec2::X, Vec2::NEG_X, Vec2::Y, Vec2::NEG_Y];
        let front = axes.into_iter().max_by(|a, b| a.dot(came).total_cmp(&b.dot(came))).unwrap();
        let stage_r = knob(b.team, "K_STAGE", 24.0);
        let at = |a: Vec2| fp + Vec3::new(a.x, 0.0, a.y) * stage_r;
        let fixers = ((men.len() as f32 * knob(b.team, "K_FIX", 0.4)).round() as usize).min(men.len() - 2);
        for _ in 0..fixers {
            if let Some(m) = take(&mut men, at(front), |o| matches!(o, Order::Push { dive: false, .. })) {
                let jitter = Vec3::new(rng.range(-8.0, 8.0), 0.0, rng.range(-8.0, 8.0));
                out.push((m.0, Order::Push { to: fp + jitter, dive: false }));
            }
        }
        let far = knob(b.team, "K_FAR", 0.0) > 0.0;
        let (lo, hi) = (knob(b.team, "K_WLO", 4.5), knob(b.team, "K_WHI", 7.0));
        let launch = (lo..=hi).contains(&k.wave_timer);
        for m in men {
            let rel = Vec2::new(m.1.x - fp.x, m.1.z - fp.z);
            // The side gate on his side of the line (or the far one).
            let gate = axes
                .into_iter()
                .filter(|a| a.dot(front) < 0.5 && (far || a.dot(front) > -0.5))
                .max_by(|a, b| a.dot(rel).total_cmp(&b.dot(rel)))
                .unwrap_or(front);
            let s = at(gate);
            let committed = matches!(m.2, Order::Push { to, dive: true } if flat(to, fp) < 0.5) && flat(m.1, fp) < stage_r + 2.0;
            let order = if committed || (flat(m.1, s) < 6.0 && launch) {
                Order::Push { to: fp, dive: true }
            } else if flat(m.1, s) < 6.0 {
                Order::Hold { at: s }
            } else {
                Order::Push { to: s, dive: true }
            };
            out.push((m.0, order));
        }
    } else {
        // Contenders press straight in: every second away from the hill is
        // a second the owner banks (gathering first, or swinging out to
        // come in from every side, both lost to the straight push). The
        // nearest `DIVERS` go for the flag itself.
        // While nobody holds it, it's a race: everyone goes for the flag.
        let share: f32 = if k.owner.is_none() && knob(b.team, "K_OPEN_ALL", 1.0) > 0.0 { 1.0 } else { knob(b.team, "DIVE", DIVERS) };
        let divers = ((men.len() as f32 * share).round() as usize).max(3);
        // The flag stands inside a walled fort with a gate on each street
        // (`towngen::build_fort`): a diver out past the wall makes for
        // the gate on his side first — straight at the flag he met the
        // wall and pathed round it under fire while they walked in.
        let gates = knob(b.team, "K_GATES", 0.0) > 0.0;
        let gate = |p: Vec3| {
            let d = Vec2::new(p.x - fp.x, p.z - fp.z);
            let axis = if d.x.abs() > d.y.abs() { Vec3::new(d.x.signum(), 0.0, 0.0) } else { Vec3::new(0.0, 0.0, d.y.signum()) };
            fp + axis * 12.5
        };
        // REGROUP (`K_REGROUP` men, `K_REGROUP_R` m): against a held hill
        // the side that lost the race comes back from the map edge a man
        // at a time and dies at its screen a man at a time (on the
        // round-51 map, losing the race: 5-8 of ours 45m+ out all game,
        // none retaken; winning it, all 8 alive round the fort retook it
        // eight times, 665 kills to 161). Below `K_REGROUP` of ours inside
        // the ring, a man outside it waits on it (on his own bearing);
        // a man already committed inside keeps going. Off: vs quartz hold
        // 3204 -> 2383 (4 men), 1137 (6), 1621 (5 at 60m) — the wait is
        // hold the owner banks, and the massed push still breaks on him.
        let regroup = knob(b.team, "K_REGROUP", 0.0) as usize;
        if regroup > 0 && k.owner.is_some() {
            let ring = knob(b.team, "K_REGROUP_R", 50.0);
            let inside = men.iter().filter(|m| flat(m.1, fp) < ring + 5.0).count();
            if inside < regroup {
                let mut keep = Vec::new();
                for m in men.drain(..) {
                    let committed = matches!(m.2, Order::Push { dive: true, .. }) && flat(m.1, fp) < ring;
                    if committed {
                        keep.push(m);
                    } else {
                        let d = Vec2::new(m.1.x - fp.x, m.1.z - fp.z).normalize_or(Vec2::X);
                        out.push((m.0, Order::Hold { at: fp + Vec3::new(d.x, 0.0, d.y) * ring }));
                    }
                }
                men = keep;
            }
        }
        let mut i = 0;
        while let Some(m) = take(&mut men, fp, |o| matches!(o, Order::Push { dive: true, .. })) {
            let dive = i < divers;
            let jitter = Vec3::new(rng.range(-8.0, 8.0), 0.0, rng.range(-8.0, 8.0));
            let g = gate(m.1);
            let outside = flat(m.1, fp) > 11.0 && flat(m.1, g) > 2.5;
            let to = if dive && gates && outside { g } else if dive { fp } else { fp + jitter };
            out.push((m.0, Order::Push { to, dive }));
            i += 1;
        }
    }
    out
}


/// COVER: our hill with none of ours on its touch circle — the sentry
/// dead, or shoved or dodged off it — is the post of the man nearest the
/// flag at once, not at the commander's next look (`PLAN_EVERY`). On the
/// KOTH hold trace the sparring partner's flag was covered 91% of its
/// hold and ours 50-70%: after a sentry fell the next man stood 10m+ out
/// on the ring, walking on under his old orders for up to a look, and
/// the hill went to one of theirs walking in alone. (Off: with
/// `POST_FIRM` and `K_SENTRY_STICK` coverage on the trace seed rose
/// 50 -> 74% but over 64 games vs quartz hold fell 5325 -> 4322; alone,
/// `K_COVER` 5350 and `K_SENTRY_STICK` 5410 — level — and `POST_FIRM`
/// 3978.)
pub fn cover(view: &crate::core::brain::InfantryView, fp: Vec3, orders: &mut std::collections::BTreeMap<Entity, Order>) {
    let r = crate::core::config::koth::TOUCH_RADIUS - knob(view.team, "K_COVER_MARGIN", 0.4);
    let alive = || view.units.iter().filter(|u| u.body.alive && !u.zombie);
    if alive().any(|u| flat(u.pos, fp) < r && (u.pos.y - fp.y).abs() < 2.5) {
        return;
    }
    if let Some(u) = alive()
        .filter(|u| !matches!(orders.get(&u.e), Some(Order::Man { .. })))
        .min_by(|a, b| flat(a.pos, fp).total_cmp(&flat(b.pos, fp)))
    {
        orders.insert(u.e, Order::Hold { at: fp });
    }
}

/// CONQUEST. A point stays ours only while nobody touches it alone, and
/// every point held both scores and brings a dead man back (on the
/// point). The opening decides it — who wins the clashes for the
/// neutral points between the homes — so the side goes after only the
/// NEAREST FOUR points it doesn't hold, in pairs, pressing onto the flag
/// (32 seeds both ways vs the house: 41-23; two points 15-49, three
/// 32-32, five 31-33; pairs beat singles 41-23 to 25-39). Guards on
/// owned points (`CQ_GUARD`) and a strike force of most of the side on
/// one point (0-32, removed) both lost: anything that thins the coverage
/// cedes points to lone runners.
pub fn conquest(b: &Board, rng: &mut Rng) -> Vec<(Entity, Order)> {
    let Some(c) = b.view.conquest else { return Vec::new() };
    if knob(b.team, "CQ_HOUSE", 0.0) > 0.0 {
        return conquest_house(b, c);
    }
    let guard = knob(b.team, "CQ_GUARD", 0.0) as usize;
    // (At 32 a side vs quartz, 16 seeds both ways, 25000, with CQ_DEFEND
    // 30 (19-13): `CQ_GROUP` 3 16-16, 1 15-17; `CQ_DIVE` 0 4-28.)
    let group = knob(b.team, "CQ_GROUP", 2.0).max(1.0) as usize;
    let dive_all = knob(b.team, "CQ_DIVE", 1.0) > 0.5;
    let mut men = b.men.clone();
    let mut out = Vec::new();
    let ours: Vec<Vec3> = c.points.iter().filter(|p| p.owner == Some(b.team)).map(|p| p.pos).collect();
    let theirs: Vec<Vec3> = c.points.iter().filter(|p| p.owner != Some(b.team)).map(|p| p.pos).collect();
    // Guards: the points nearest the enemy's picture first (the front
    // is where a point gets flipped), never more than half the men.
    let mut guarded = ours.clone();
    let threat = |p: &Vec3| b.enemies.iter().map(|e| flat(e.pos, *p)).fold(f32::INFINITY, f32::min);
    guarded.sort_by(|a, z| threat(a).total_cmp(&threat(z)));
    let cap = if theirs.is_empty() { men.len() } else { men.len() / 2 };
    for p in guarded.iter().take(cap.min(guarded.len() * guard)) {
        if let Some(m) = take(&mut men, *p, |o| matches!(o, Order::Hold { at } if flat(*at, *p) < 1.0)) {
            out.push((m.0, Order::Hold { at: *p }));
        }
    }
    if theirs.is_empty() {
        // Everything is ours: the rest hold round the points.
        let mut i = 0;
        while let Some(m) = take(&mut men, ours[i % ours.len().max(1)], |o| matches!(o, Order::Hold { .. })) {
            let p = ours[i % ours.len().max(1)];
            out.push((m.0, Order::Hold { at: p + Vec3::new(rng.range(-6.0, 6.0), 0.0, rng.range(-6.0, 6.0)) }));
            i += 1;
        }
        return out;
    }
    // Attack: the points nearest our men first, `group` men each, round
    // and round until everyone has one.
    let centre = men.iter().fold(Vec3::ZERO, |a, m| a + m.1) / men.len().max(1) as f32;
    // ZONES (`CQ_ZONE` points): the points nearest the line between our
    // men and his, OURS AMONG THEM, `group` men each round and round —
    // divers onto his, skirmishers round ours. Against quartz's new
    // version its men spent 55-64% of the game within 15m of a point and
    // ours 14-19% (half of it 30m+ from any): ours ran on to the next
    // point the moment one fell, it walked back onto the one left empty.
    let zone = knob(b.team, "CQ_ZONE", 0.0) as usize;
    if zone > 0 {
        let ecentre = if b.enemies.is_empty() {
            c.points[1 - b.team as usize].pos
        } else {
            b.enemies.iter().fold(Vec3::ZERO, |a, e| a + e.pos) / b.enemies.len() as f32
        };
        let mut pts: Vec<(Vec3, bool)> = c.points.iter().map(|p| (p.pos, p.owner == Some(b.team))).collect();
        pts.sort_by(|a, z| (flat(a.0, centre) + flat(a.0, ecentre)).total_cmp(&(flat(z.0, centre) + flat(z.0, ecentre))));
        pts.truncate(zone);
        'zones: loop {
            for (p, owned) in &pts {
                for _ in 0..group {
                    let Some(m) = take(&mut men, *p, |o| matches!(o, Order::Push { to, .. } if flat(*to, *p) < 1.0)) else { break 'zones };
                    out.push((m.0, Order::Push { to: *p, dive: !owned }));
                }
            }
        }
        return out;
    }
    let mut targets = theirs.clone();
    // SOFT POINTS FIRST (`CQ_SOFT` m a man): a point with his men seen
    // round it (40m, fresh) counts that much farther per man — our men
    // went for the nearest points whoever held them, and their arms sat
    // idle 26-30% of the time with the nearest enemy 60m+ off.
    let soft = knob(b.team, "CQ_SOFT", 0.0);
    let held_by = |p: &Vec3| b.enemies.iter().filter(|e| e.age < 3.0 && flat(e.pos, *p) < 40.0).count() as f32;
    targets.sort_by(|a, z| (flat(*a, centre) + soft * held_by(a)).total_cmp(&(flat(*z, centre) + soft * held_by(z))));
    // Only the nearest `CQ_TARGETS` points at a time: the trace showed
    // the opening decided by who wins the clashes at the neutral points
    // between the homes — a few men at each of six points (the far ones
    // the enemy's own home, where his revives come up) lost them.
    let k = knob(b.team, "CQ_TARGETS", 4.0) as usize;
    targets.truncate(k.max(1));
    // DEFEND (`CQ_DEFEND` m): a point of ours with one of his seen within
    // that is a target too (first in line) — a man on it contests it,
    // and it can't flip. Against quartz's new version it took our points
    // at 0.97 a point-minute held, we took its at 0.30: nobody of ours
    // ever went back to a point once it was taken, and static guards
    // (`CQ_GUARD`) lost — they thinned the attack where nothing came.
    // At the league's size (32 a side; at 16 everything lost to it) vs
    // quartz, 16 seeds both ways a set: off 18-14 / 18-14 / 19-13
    // (score 0.97 / 0.96 / 1.00), 30m 19-13 / 19-13 / 21-11 (1.09 /
    // 1.05 / 1.08); 20m 20-12 (1.04), 45m 18-14 (0.98); vs spiral 16-0.
    let defend = knob(b.team, "CQ_DEFEND", 30.0);
    if defend > 0.0 {
        let threatened: Vec<Vec3> = ours
            .iter()
            .filter(|p| b.enemies.iter().any(|e| e.age < 3.0 && flat(e.pos, **p) < defend))
            .copied()
            .collect();
        for p in threatened.into_iter().rev() {
            targets.insert(0, p);
        }
    }
    let mut sent = vec![0usize; targets.len()];
    // CONTESTED FIRST (`CQ_CONTEST`): a point much nearer our home than
    // his (by `CQ_SAFE`) is ours for one runner — he can't get there
    // first — and every other man goes to the ones he'll fight for. On
    // the opening trace four of ours walked to our uncontested corner
    // while five of his took the centre unopposed, and the side that
    // holds more points revives more men (a snowball). (Off: vs quartz
    // 9-7 -> 11-5 and 13-3 -> 11-5 over two 16-game sets — even.)
    if knob(b.team, "CQ_CONTEST", 0.0) > 0.0 && c.points.len() >= 2 {
        let (home, theirs_home) = (c.points[b.team as usize].pos, c.points[1 - b.team as usize].pos);
        let safe = knob(b.team, "CQ_SAFE", 30.0);
        let uncontested = |t: &Vec3| flat(*t, theirs_home) - flat(*t, home) > safe;
        for (i, t) in targets.iter().enumerate().filter(|(_, t)| uncontested(t)) {
            if let Some(m) = take(&mut men, *t, |o| matches!(o, Order::Push { to, .. } if flat(*to, *t) < 1.0)) {
                out.push((m.0, Order::Push { to: *t, dive: true }));
                sent[i] += 1;
            }
        }
        let contested: Vec<usize> = (0..targets.len()).filter(|i| !uncontested(&targets[*i])).collect();
        if !contested.is_empty() {
            'fill: loop {
                for &i in &contested {
                    let t = targets[i];
                    let Some(m) = take(&mut men, t, |o| matches!(o, Order::Push { to, .. } if flat(*to, t) < 1.0)) else { break 'fill };
                    out.push((m.0, Order::Push { to: t, dive: true }));
                    sent[i] += 1;
                }
            }
        }
        // (Anyone left — every target uncontested — falls to the round-robin.)
    }
    'outer: loop {
        for (i, t) in targets.iter().enumerate() {
            for _ in 0..group {
                let Some(m) = take(&mut men, *t, |o| matches!(o, Order::Push { to, .. } if flat(*to, *t) < 1.0)) else { break 'outer };
                let dive = dive_all || sent[i] < 2;
                out.push((m.0, Order::Push { to: *t, dive }));
                sent[i] += 1;
            }
        }
    }
    out
}

/// The house's conquest assignment, as an A/B baseline: every unowned
/// point in turn takes the nearest man, the first two at each diving
/// (the rest only onto a point with at most one enemy seen on it);
/// with everything owned, garrison the points.
fn conquest_house(b: &Board, c: &crate::core::plugin::ConquestState) -> Vec<(Entity, Order)> {
    let mut men = b.men.clone();
    let mut out = Vec::new();
    let targets: Vec<Vec3> = c.points.iter().filter(|p| p.owner != Some(b.team)).map(|p| p.pos).collect();
    if targets.is_empty() {
        let posts: Vec<Vec3> = c.points.iter().map(|p| p.pos).collect();
        let mut i = 0;
        while let Some(m) = take(&mut men, posts[i % posts.len()], |o| matches!(o, Order::Hold { .. })) {
            out.push((m.0, Order::Hold { at: posts[i % posts.len()] }));
            i += 1;
        }
        return out;
    }
    let mut i = 0;
    while !men.is_empty() {
        let t = targets[i % targets.len()];
        if let Some(m) = take(&mut men, t, |o| matches!(o, Order::Push { .. })) {
            let light = b.enemies.iter().filter(|e| flat(e.pos, t) < 8.0).count() <= 1;
            out.push((m.0, Order::Push { to: t, dive: i / targets.len() < 2 || light }));
        }
        i += 1;
    }
    out
}

/// TEAM DEATHMATCH: skirmish round where the enemy is (the centre of
/// the side's picture of him) — as a body: no further than `TDM_GROUP`
/// from our own centre.
pub fn deathmatch(b: &Board, _rng: &mut Rng) -> Vec<(Entity, Order)> {
    let mut around = if b.enemies.is_empty() { Vec3::ZERO } else { b.enemies.iter().fold(Vec3::ZERO, |a, e| a + e.pos) / b.enemies.len() as f32 };
    // (`TDM_GROUP` m: advance as a body — from our own centre a way
    // toward his, so the men fight within reach of each other. With the
    // soldiers' `ODDS` fallback, vs quartz 55-66-7 -> 76-48-4 over 128
    // games; 40m 32-28-4 against 25m's 40-23-1 on the same 64.)
    // (15m against quartz's new TDM, 96 games a set: 25m 47-42-7 (1.02,
    // seeds 28000) / 55-35-6 (1.06, 29000), 15m 55-40-1 (1.05) /
    // 59-34-3 (1.08); 10m 49-40-7 (1.05), 35m 45-46-5 (1.00).)
    let group = knob(b.team, "TDM_GROUP", 15.0);
    if group > 0.0 && !b.men.is_empty() {
        let ours = b.men.iter().fold(Vec3::ZERO, |a, m| a + m.1) / b.men.len() as f32;
        around = ours + (around - ours).clamp_length_max(group);
    }
    // (`TDM_HOLD`: each man skirmishes round where he stands — let him
    // come, fight from the cover we're in.)
    if knob(b.team, "TDM_HOLD", 0.0) > 0.0 && !b.enemies.is_empty() {
        return b.men.iter().map(|m| (m.0, Order::Skirmish { around: m.1 })).collect();
    }
    b.men.iter().map(|m| (m.0, Order::Skirmish { around })).collect()
}

/// ZOMBIE, the squad (the horde takes no orders — each zombie hunts).
/// A node is secured when every living man stands inside its radius, so
/// the squad works as one disc on the next node, slots and men both in
/// bearing order (nobody crosses the squad), pressing in. (Halting the
/// squad to fight whenever zombies were close lost 4-12; a pack charge
/// for the horde — holding back to go in together — lost everywhere.)
pub fn zombie(b: &Board, _rng: &mut Rng) -> Vec<(Entity, Order)> {
    use crate::core::config::zombie as zcfg;
    let Some(z) = b.view.zombie else { return Vec::new() };
    if b.team != 0 || b.men.is_empty() {
        return Vec::new();
    }
    let node = z.nodes[z.target];
    let n = b.men.len();
    let anchor = node;
    let bearing = |p: Vec3| (p.z - anchor.z).atan2(p.x - anchor.x);
    let mut men = b.men.clone();
    men.sort_by(|a, c| bearing(a.1).total_cmp(&bearing(c.1)));
    let r = (knob(b.team, "Z_R", 1.3) * (n as f32).sqrt()).min(zcfg::GATHER_RADIUS - 1.5);
    let mut slots: Vec<Vec3> = (0..n)
        .map(|i| {
            let (rad, ang) = (r * ((i as f32 + 0.5) / n as f32).sqrt(), i as f32 * 2.39996);
            anchor + Vec3::new(ang.cos() * rad, 0.0, ang.sin() * rad)
        })
        .collect();
    slots.sort_by(|a, c| bearing(*a).total_cmp(&bearing(*c)));
    let dive = knob(b.team, "Z_DIVE", 1.0) > 0.5;
    men.iter()
        .zip(slots)
        .map(|(m, slot)| {
            let order = if z.advance_in.is_some() { Order::Hold { at: slot } } else { Order::Push { to: slot, dive } };
            (m.0, order)
        })
        .collect()
}

/// ASSAULT DEFENSE: the front flag flips only when an attacker stands on
/// it with no defender within reach — and the house defense (mounts,
/// stations, reserve posts 4-25m out) leaves the flag itself bare, so
/// one diver through the line took it. FLAG GUARDS: `AS_GUARD` men
/// (never a mount crew) hold right on the flag; every capture has to
/// clear them, and the reinforcement waves land 25m behind it.
/// ASSAULT ATTACK (`AS_ATTACK`): the house stages its attackers on a
/// line 45m off the flag and only then sends the dive squad and the
/// ring in. Against a forward defense (the sparring partner's, which
/// throws from 40-58m) the trace had them dying 75-85m out for 500s and
/// respawning 100m back — the line never formed, so the attack never
/// went in and the front never moved. Attackers come back at once, so
/// here there is no staging: the nearest `AS_DIVE` share dive for the
/// flag and everyone else presses onto evenly spaced slots on a ring
/// round it, on the side they come from.
pub fn assault_attack(view: &crate::core::brain::InfantryView, orders: &mut std::collections::BTreeMap<Entity, Order>) {
    let Some(a) = view.assault.filter(|a| a.winner.is_none() && a.setup_left <= 0.0) else { return };
    let fi = a.front.min(a.flags.len() - 1);
    let fp = a.flags[fi].0;
    let from = a.flags[fi.saturating_sub(1)].0;
    let toward = Vec2::new(from.x - fp.x, from.z - fp.z).normalize_or(Vec2::Y);
    let mut men: Vec<(Entity, Vec3, Order)> = view
        .units
        .iter()
        .filter(|u| u.body.alive && !matches!(orders.get(&u.e), Some(Order::Man { .. })))
        .map(|u| (u.e, u.pos, orders.get(&u.e).copied().unwrap_or_default()))
        .collect();
    let n = men.len();
    if n == 0 {
        return;
    }
    // (`AS_DIVE` 0.2 of the men: with the ring wrapping the flag, fewer
    // divers and more of the ring took it faster — vs quartz's defence,
    // wins and mean time to 6 flags, 0.35 -> 0.2: seeds 25000 15/16 307s
    // -> 16/16 269s, 26000 15/16 281s -> 16/16 252s, 27000 15/16 299s ->
    // 16/16 260s, 20150 8/8 284s -> 8/8 274s; vs spiral 8/8, 137 -> 130s.)
    let divers = ((n as f32 * knob(view.team, "AS_DIVE", 0.2)).round() as usize).max(3).min(n);
    for _ in 0..divers {
        let Some(m) = take(&mut men, fp, |o| matches!(o, Order::Push { to, dive: true } if flat(*to, fp) < 0.5)) else { break };
        orders.insert(m.0, Order::Push { to: fp, dive: true });
    }
    // The ring: slots by bearing round the flag from the side we come
    // from (`AS_RING_ARC` degrees each way), `AS_RING_R` m out and a
    // second rank 6m behind. ENVELOPMENT: at 75 degrees and 14m (and in
    // the house's staged attack) the ring stood in front of the flag
    // while the defence's waves came back on a line behind it and walked
    // onto it — on the league map 20154 our attack sat before flag 1 for
    // 200s with 0-1 men inside 15m, where the sparring partner's spread
    // ~100m wide and round behind the flag and took it in 34s. 150
    // degrees at 22m: the ring reaches round behind the flag, between it
    // and where the waves come from. Vs quartz's defence, wins and the
    // mean time to 6 flags, house attack -> this: seeds 20150 4/8 381s
    // -> 8/8 284s, 25000 15/16 318s -> 15/16 307s, 26000 14/16 315s ->
    // 15/16 281s; vs spiral 8/8 either way. (75/14: 4/8 on 20150.)
    // With a fifth diving, deeper still — 28m (a second rank at 34m), time
    // to 6 flags 22m -> 28m: 269 -> 250s (25000), 252 -> 243 (26000), 260
    // -> 245 (27000), 274 -> 244 (20150), all 56 games won either way;
    // 120 degrees lost one, 180 was slower (273s / 288s). And deeper:
    // 40m (second rank 46m), 28 -> 40: 250 -> 223s, 243 -> 218, 245 ->
    // 220, 244 -> 237 (same four sets), all won; vs spiral 8/8 in 122s.
    // (50m: 209 / 227 / 207s on 25000 / 26000 / 20150; 34m between.)
    let rest = men.len();
    let arc = knob(view.team, "AS_RING_ARC", 150.0).to_radians();
    let r = knob(view.team, "AS_RING_R", 40.0);
    men.sort_by(|x, y| {
        let ax = Vec2::new(x.1.x - fp.x, x.1.z - fp.z).angle_to(toward);
        let ay = Vec2::new(y.1.x - fp.x, y.1.z - fp.z).angle_to(toward);
        ax.total_cmp(&ay)
    });
    for (i, m) in men.iter().enumerate() {
        let f = if rest > 1 { i as f32 / (rest - 1) as f32 } else { 0.5 };
        let ang = (f - 0.5) * 2.0 * arc;
        let d = Vec2::from_angle(-ang).rotate(toward);
        let to = fp + Vec3::new(d.x, 0.0, d.y) * (r + if i % 2 == 0 { 0.0 } else { 6.0 });
        orders.insert(m.0, Order::Push { to, dive: false });
    }
}

/// ASSAULT PULSE (`AS_PULSE`): held back by the house's staging, the
/// attack out-traded the sparring partner's defense at 75-85m (362
/// kills to 220 deaths) and never went in. The defense's dead come back
/// together every `WAVE_PERIOD` (16s, public): late in its cycle the
/// garrison is at its thinnest, so in the window `AS_PULSE_LO..HI` (s left
/// on the wave timer) every attacker but the gun crews dives the flag,
/// arriving before the wave; the rest of the cycle the house's siege
/// goes on.
pub fn assault_pulse(view: &crate::core::brain::InfantryView, orders: &mut std::collections::BTreeMap<Entity, Order>) {
    let Some(a) = view.assault.filter(|a| a.winner.is_none() && a.setup_left <= 0.0) else { return };
    let (lo, hi) = (knob(view.team, "AS_PULSE_LO", 1.5), knob(view.team, "AS_PULSE_HI", 12.0));
    if !(lo..=hi).contains(&a.wave_timer) {
        return;
    }
    let fp = a.flags[a.front.min(a.flags.len() - 1)].0;
    for u in view.units.iter().filter(|u| u.body.alive) {
        if !matches!(orders.get(&u.e), Some(Order::Man { .. })) {
            orders.insert(u.e, Order::Push { to: fp, dive: true });
        }
    }
}

/// ASSAULT DEFENSE, SPREAD (`AS_SPREAD`): the house posts its reserve in
/// two ranks across the fort frontage — on the trace against the
/// sparring partner, 24 men 10-24m off the flag with 1.6-3.8m to the
/// nearest mate, and the first barrage took the defense from 31 to 9 in
/// ten seconds. A frag reaches 6.8m, so here every reserve post is at
/// least `AS_GAP` from the next: arcs round the front flag facing the
/// way the attack comes (`AS_ARC` degrees each side), the nearest arc
/// first, each post under open sky on ground a man can stand on.
/// Stations, gun crews and the flag guards keep their places. 16m apart
/// from 20m out (8m from 14m let the attackers' tank kill two a shell,
/// 149 of the defense in one game): vs quartz's attack the defense held
/// 8 of 8 on two seed sets where it held 2 and 4 (assault 2-14 -> 8-8,
/// 4-12 -> 8-8; vs the house 8-0). 25m apart now: quartz's attack (its
/// gun killed 1.75 a shell on the round-45 map) took 75 of 128 flags
/// and 4 of 16 games at 16m, 40 and none at 25m (22m 67/1, 28m 61/1).
/// Against quartz's new attack (it wraps round behind the flag, between
/// it and our waves) every defence loses every flag; by the time it takes
/// to 2/4/6 flags (8 seeds, 25000) these posts are still the slowest to
/// break: 125/183/246s, `AS_ARC` 180 107/163/230, with `AS_R0` 12
/// 112/162/226, `AS_GUARD` 6 (r 2.2) 107/177/239.
pub fn spread_defense(view: &crate::core::brain::InfantryView, orders: &mut std::collections::BTreeMap<Entity, Order>, guards: &[Entity], stations: &crate::core::plugin::Stations) {
    let Some(a) = view.assault.filter(|a| a.winner.is_none()) else { return };
    let fi = a.front.min(a.flags.len() - 1);
    let fp = a.flags[fi].0;
    let from = a.flags[fi.saturating_sub(1)].0;
    let toward = Vec2::new(from.x - fp.x, from.z - fp.z).normalize_or(Vec2::Y);
    let gap = knob(view.team, "AS_GAP", 25.0);
    let arc = knob(view.team, "AS_ARC", 80.0).to_radians();
    let (r0, dr) = (knob(view.team, "AS_R0", 20.0), knob(view.team, "AS_DR", 8.0));
    // The reserve: held men who aren't guards or at a station.
    let mut men: Vec<(Entity, Vec3, Order)> = view
        .units
        .iter()
        .filter(|u| u.body.alive && !guards.contains(&u.e))
        .filter_map(|u| match orders.get(&u.e) {
            Some(Order::Hold { at }) if !stations.0.iter().any(|s| flat(s.pos, *at) < 0.5) => Some((u.e, u.pos, Order::Hold { at: *at })),
            _ => None,
        })
        .collect();
    if men.is_empty() {
        return;
    }
    let (terrain, blocks) = (view.terrain, view.blocks);
    let open = |p: Vec2| {
        let (ix, iz) = (p.x.floor() as i32, p.y.floor() as i32);
        let g = terrain.height_at(p.x, p.y);
        let base = (g + 0.35).floor() as i32;
        !(0..12).any(|dy| blocks.has(ix, base + dy, iz))
    };
    let mut slots: Vec<Vec3> = Vec::new();
    let mut ring = 0;
    while slots.len() < men.len() && ring < 8 {
        let r = r0 + dr * ring as f32;
        let n = ((2.0 * arc * r) / gap).floor().max(1.0) as i32;
        // Centre out: 0, +1, -1, +2, -2...
        let mut ks: Vec<i32> = (0..=n).map(|k| k - n / 2).collect();
        ks.sort_by_key(|k| k.abs());
        for k in ks {
            let ang = if n == 0 { 0.0 } else { k as f32 / n as f32 * 2.0 * arc };
            let d = Vec2::from_angle(ang).rotate(toward);
            let p = Vec2::new(fp.x, fp.z) + d * r;
            if open(p) && slots.iter().all(|s| Vec2::new(s.x, s.z).distance(p) >= gap * 0.95) {
                slots.push(Vec3::new(p.x, terrain.height_at(p.x, p.y), p.y));
            }
        }
        ring += 1;
    }
    if knob(view.team, "AS_DEBUG", 0.0) > 0.0 {
        eprintln!("SPREAD front={fi} men={} slots={} first={:?}", men.len(), slots.len(), slots.first().map(|s| flat(*s, fp)));
    }
    for s in slots {
        let Some(m) = take(&mut men, s, |o| matches!(o, Order::Hold { at } if flat(*at, s) < 1.0)) else { break };
        orders.insert(m.0, Order::Hold { at: s });
    }
    // Any left over keep the house's post.
}

pub fn flag_guards(view: &crate::core::brain::InfantryView, orders: &mut std::collections::BTreeMap<Entity, Order>, guards: &mut Vec<Entity>) {
    let Some(a) = view.assault.filter(|a| a.winner.is_none()) else { return };
    let k = knob(view.team, "AS_GUARD", 3.0) as usize;
    if k == 0 {
        return;
    }
    let fp = a.flags[a.front.min(a.flags.len() - 1)].0;
    let alive: Vec<(Entity, Vec3)> = view
        .units
        .iter()
        .filter(|u| u.body.alive && !matches!(orders.get(&u.e), Some(Order::Man { .. })))
        .map(|u| (u.e, u.pos))
        .collect();
    // Keep the live guards; fill up with the nearest others.
    guards.retain(|g| alive.iter().any(|(e, _)| e == g));
    let mut rest: Vec<&(Entity, Vec3)> = alive.iter().filter(|(e, _)| !guards.contains(e)).collect();
    rest.sort_by(|x, y| flat(x.1, fp).total_cmp(&flat(y.1, fp)));
    for (e, _) in rest.into_iter().take(k.saturating_sub(guards.len())) {
        guards.push(*e);
    }
    guards.truncate(k);
    let r = knob(view.team, "AS_GUARD_R", 1.6);
    for (i, g) in guards.iter().enumerate() {
        let ang = i as f32 * std::f32::consts::TAU / k as f32;
        orders.insert(*g, Order::Hold { at: fp + Vec3::new(ang.cos(), 0.0, ang.sin()) * r });
    }
}
