use std::collections::BTreeMap;

use bevy::prelude::*;

use super::{
    bearing, combat, flat, left, movement,
    objectives::{self, Job},
};
use crate::core::brain::{FighterCmd, InfantryOrders, InfantryView, Seen, Unit};
use crate::core::config::{fighter, zombie, GameMode};
use crate::core::plugin::Emplacement;
use crate::core::rng::Rng;

pub struct Scene<'a> {
    pub v: &'a InfantryView<'a>,
    pub now: f32,
    pub allies: Vec<Seen>,
    pub foes: Vec<Seen>,
    crowd: Vec<u8>,
    pub flag: Option<Vec3>,
}

#[derive(Default)]
pub struct Squad {
    clock: f32,
    next_orders: f32,
    jobs: BTreeMap<Entity, Job>,
    runners: BTreeMap<Entity, Runner>,
    watch: movement::Watch,
    pending: Vec<combat::Pending>,
}

#[derive(Default)]
struct Runner {
    route: movement::Route,
    dir: Vec3,
    move_at: f32,
    ready: f32,
    turn_at: f32,
    side: f32,
    recovering: bool,
}

pub(super) const RUN: f32 = fighter::BOT_SPEED * 1.35;

impl Squad {
    pub fn orders(&mut self, v: &InfantryView, rng: &mut Rng) -> InfantryOrders {
        if v.mode == GameMode::Tanks {
            return InfantryOrders::default();
        }
        if v.koth.is_some_and(|m| m.winner.is_some())
            || v.conquest.is_some_and(|m| m.winner.is_some())
            || v.assault.is_some_and(|m| m.winner.is_some())
            || v.zombie.is_some_and(|m| m.winner.is_some())
        {
            // Sim keeps stepping after the result. Release the last
            // movement command so nobody runs into a wall indefinitely.
            let fighters = v
                .units
                .iter()
                .filter(|u| u.body.alive)
                .map(|u| {
                    (
                        u.e,
                        FighterCmd {
                            yaw: u.body.yaw,
                            pitch: u.body.pitch,
                            ..Default::default()
                        },
                    )
                })
                .collect();
            return InfantryOrders {
                fighters,
                hulls: Vec::new(),
            };
        }
        self.clock += v.dt;
        let (allies, foes): (Vec<Seen>, Vec<Seen>) = v
            .fighters
            .iter()
            .copied()
            .filter(|f| f.alive)
            .partition(|f| f.team == v.team);
        // Everyone in the horde uses the same sightings. Count nearby
        // escorts just once even if several zombies can reach a runner.
        let crowd = if v.zombie.is_some() && v.team == 1 {
            foes.iter()
                .map(|f| {
                    foes.iter()
                        .filter(|a| a.e != f.e && a.pos.distance_squared(f.pos) < 13. * 13.)
                        .take(9)
                        .count() as u8
                })
                .collect()
        } else {
            Vec::new()
        };
        let s = Scene {
            v,
            now: self.clock,
            allies,
            foes,
            crowd,
            flag: v
                .koth
                .map(|k| k.flag_pos)
                .or_else(|| v.assault.and_then(|a| a.flags.get(a.front).map(|f| f.0))),
        };
        self.watch.update(v);
        self.pending.retain(|p| p.until > s.now);
        let mut refresh = self.next_orders <= s.now;
        for u in &v.units {
            if u.body.alive {
                refresh |= !self.jobs.contains_key(&u.e);
            } else {
                self.jobs.remove(&u.e);
                self.runners.remove(&u.e);
            }
        }
        if refresh {
            objectives::assign(&s, &mut self.jobs);
            self.next_orders = s.now + 0.42;
        }
        let mut fighters = Vec::with_capacity(v.units.len());
        for u in v.units.iter().filter(|u| u.body.alive) {
            let mem = self.runners.entry(u.e).or_default();
            let job = self.jobs.get(&u.e).copied().unwrap_or_default();
            let mut cmd = mem.play(&s, u, job, &self.watch.danger, rng);
            if !u.zombie
                && cmd.mount_fire.is_none()
                && u.body.cooldown <= 0.0
                && mem.ready <= s.now
                && !s.foes.is_empty()
            {
                if let Some(shot) = combat::choose(&s, u, &self.pending) {
                    self.pending.push(combat::Pending {
                        target: shot.target,
                        until: s.now + shot.cmd.fuse + 0.10,
                    });
                    cmd.throw = Some(shot.cmd);
                    cmd.yaw = bearing(shot.cmd.dir);
                    cmd.pitch = shot.cmd.dir.y.asin();
                    cmd.winding_up = false;
                    cmd.engaged = true;
                } else {
                    mem.ready = s.now + 0.1;
                }
            }
            fighters.push((u.e, cmd));
        }
        InfantryOrders {
            fighters,
            hulls: objectives::support(&s),
        }
    }
}

/// Mount orders belong to a fighter. Adjacent seats can both register
/// the same fighter during a handoff, even after the view was taken.
/// Only issue an order when this seat is unambiguous.
pub(super) fn alone_at_mount(seats: &[Emplacement], index: usize, who: Entity, pos: Vec3) -> bool {
    seats.iter().enumerate().all(|(i, other)| {
        i == index
            || !other.alive
            || (other.occupant != Some(who) && other.pos.distance_squared(pos) >= 2.5 * 2.5)
    })
}

impl Runner {
    /// Don't turn straight back into a fight after one tick of healing.
    fn recover(&mut self, hp: f32) {
        self.recovering = hp < 45.0 || (self.recovering && hp < 65.0);
    }

    fn play(
        &mut self,
        s: &Scene,
        u: &Unit,
        job: Job,
        danger: &[movement::Danger],
        rng: &mut Rng,
    ) -> FighterCmd {
        let eye = u.pos + Vec3::Y * fighter::EYE;
        let closest = s.foes.iter().min_by(|a, b| {
            let d = |e: &Seen| e.pos.distance_squared(u.pos) + 220.0 * e.age;
            d(a).total_cmp(&d(b))
        });
        if self.turn_at <= s.now {
            self.side = if self.side == 0.0 {
                if rng.chance(0.5) {
                    1.0
                } else {
                    -1.0
                }
            } else {
                -self.side
            };
            self.turn_at = s.now + rng.range(0.56, 1.36);
        }
        let speed = if u.zombie {
            fighter::BOT_SPEED * zombie::SPEED_MUL
        } else if matches!(job, Job::Crew(i) if flat(s.v.emplacements.0[i].pos - u.pos).length() < 12.0) {
            // Match the vertical step glide so we can turn at the landing.
            4.4
        } else {
            RUN
        };
        let mut cmd = FighterCmd::default();
        if self.move_at <= s.now {
            let mut dir = Vec3::ZERO;
            let conquest = s.v.conquest.is_some();
            let assault = s.v.assault.is_some();
            let hill = s.v.koth.is_some();
            let (mut cost, mut spread) = if conquest {
                (0.005, 13.0)
            } else if hill {
                (0.021, 12.0)
            } else {
                (0.08, 4.5)
            };
            let mut travel = None;
            match job {
                Job::Pursue => {
                    let distance = closest.map_or(f32::INFINITY, |f| flat(f.pos - u.pos).length());
                    travel = Some(pursue(s, u.pos, distance, speed));
                    // Don't share an incoming burst on the long approach.
                    // At the end stay together and let the game handle bites.
                    spread = if distance < 14.0 { 0.0 } else { 8.0 };
                    cost = if distance < 5.0 { 0.8 } else { 0.16 };
                }
                Job::Gather(goal) => {
                    if flat(u.pos - goal).length_squared() > 1.5 {
                        travel = Some(goal);
                    }
                    spread = 0.0;
                    cost = 0.16;
                }
                Job::Crew(i) => {
                    let mount = &s.v.emplacements.0[i];
                    let range = mount.pos.distance(u.pos);
                    if range < 2.5 && !alone_at_mount(&s.v.emplacements.0, i, u.e, u.pos) {
                        dir = flat(mount.pos - u.pos).normalize_or_zero();
                    } else if range > 1.79 {
                        if let Some(point) = movement::on_stairs(s.v.blocks, u.pos, &mount.route) {
                            dir = flat(point - u.pos).normalize_or_zero();
                        } else {
                            travel = Some(mount.route.first().copied().unwrap_or(mount.pos));
                        }
                    }
                    cost = 2.0;
                    spread = 0.0;
                }
                Job::Take(p) => {
                    let d = flat(u.pos - p).length();
                    if d > 1.85 {
                        travel = Some(p);
                    } else if let Some(foe) = closest.filter(|e| e.pos.distance(p) < 3.1) {
                        dir = flat(foe.pos - u.pos).normalize_or_zero();
                    }
                    if d < 10.0 {
                        cost = if conquest { 0.12 } else { 0.45 };
                        spread = 0.0;
                    } else {
                        cost = if conquest {
                            0.023
                        } else if hill {
                            0.062
                        } else {
                            0.17
                        };
                        spread = if conquest { 13.0 * 0.7 } else { 3.0 };
                    }
                    if assault {
                        if s.v.team == 0 && d >= 10.0 {
                            cost = 0.058;
                        } else if s.v.team == 1
                            && s.foes
                                .iter()
                                .any(|e| e.pos.distance(p) + e.age * 6.0 < d.max(8.0) + 7.0)
                        {
                            // One uncontested touch loses the fort permanently.
                            cost = 0.82;
                        }
                    }
                }
                Job::Roam => {
                    cost = 0.02;
                    spread = 13.0;
                    self.recover(u.body.hp);
                    let band = if self.recovering { 50.0 } else { 47.0 };
                    match closest {
                        Some(e) if flat(e.pos - u.pos).length() <= band => {
                            dir = skirmish(s, u, e, self.side, self.recovering);
                        }
                        Some(_) => travel = regroup(s, u),
                        None => travel = Some(Vec3::ZERO),
                    }
                }
                Job::Guard(home) => {
                    if assault {
                        (cost, spread) = if s.v.team == 0 {
                            (0.016, 11.0)
                        } else {
                            (0.025, 10.0)
                        };
                    }
                    let off = flat(home - u.pos);
                    if let Some(e) = closest.filter(|_| off.length() <= 15.0) {
                        let to = flat(e.pos - u.pos);
                        let toward = to.normalize_or_zero();
                        let range = if u.body.hp < 45.0 { 26.0 } else { 18.0 };
                        let drive =
                            left(toward) * self.side + toward * ((to.length() - range) / 7.0).clamp(-2.0, 1.0);
                        dir = (drive + off * 0.14).normalize_or_zero();
                    } else {
                        travel = Some(home);
                    }
                }
            }
            if let Some(goal) = travel {
                dir = self.route.steer(s.v, u, s.now, goal);
            } else if assault {
                self.route.observe(u.pos, s.now);
            }
            if spread > 0.0 {
                let mut shift = Vec3::ZERO;
                for ally in &s.allies {
                    if ally.e == u.e {
                        continue;
                    }
                    let off = flat(u.pos - ally.pos);
                    let d = off.length();
                    if d < spread {
                        shift += off.normalize_or_zero() * (1.0 - d / spread);
                    }
                }
                dir = (dir + shift.clamp_length_max(0.72)).normalize_or_zero();
            }
            self.dir = movement::avoid(s.v, u, dir, speed, danger, cost);
            self.move_at = s.now
                + if matches!(job, Job::Roam | Job::Pursue) || conquest || assault || hill {
                    0.0
                } else {
                    0.062
                };
        }
        if let Job::Crew(i) = job {
            let seat = &s.v.emplacements.0[i];
            if seat.alive
                && seat.occupant == Some(u.e)
                && seat.cooldown <= s.v.dt
                && seat.pos.distance_squared(u.pos) < 2.5 * 2.5
                && alone_at_mount(&s.v.emplacements.0, i, u.e, u.pos)
            {
                cmd.mount_fire = objectives::mounted(s, i);
            }
        }
        cmd.wish_dir = self.dir;
        cmd.wish_speed = if self.dir == Vec3::ZERO { 0.0 } else { speed };
        let attention = closest.filter(|e| e.pos.distance_squared(u.pos) < 60.0 * 60.0);
        let look = attention.map_or(self.dir, |e| e.pos + Vec3::Y - eye);
        cmd.engaged = attention.is_some();
        cmd.winding_up = !u.zombie && cmd.engaged && u.body.cooldown < 0.25;
        cmd.yaw = if flat(look).length_squared() > 0.001 {
            bearing(look)
        } else {
            u.body.yaw
        };
        cmd.pitch = look.y.atan2(flat(look).length().max(0.01));
        if !u.zombie && cmd.mount_fire.is_none() && u.body.melee_cd <= s.v.dt {
            if let Some(f) = attention {
                let aim = f.pos + Vec3::Y - eye;
                if aim.length() < fighter::MELEE_REACH {
                    cmd.melee = Some((eye, aim.normalize_or_zero()));
                }
            }
        }
        if self.route.stalled(s.now) && self.dir != Vec3::ZERO && !matches!(job, Job::Crew(_)) {
            let p = u.pos + self.dir * 0.95;
            if s.v.blocks.solid_at(p + Vec3::Y * 0.4) || s.v.blocks.solid_at(p + Vec3::Y * 1.35) {
                cmd.jump = u.body.on_ground;
                if !u.zombie && cmd.melee.is_none() && u.body.melee_cd <= s.v.dt {
                    cmd.melee = Some((eye, (p + Vec3::Y * 1.2 - eye).normalize_or_zero()));
                }
            }
        }
        cmd
    }
}

/// The horde reached the edge of a moving squad much more often than
/// its centre. Prefer an isolated runner, particularly one approaching
/// us. Once inside the group stay with the nearest survivor.
fn pursue(s: &Scene, pos: Vec3, closest: f32, speed: f32) -> Vec3 {
    let mut target = s.v.zombie.map_or(Vec3::ZERO, |z| z.nodes[z.target]);
    let mut best = f32::INFINITY;
    for (f, &escorts) in s.foes.iter().zip(&s.crowd) {
        let offset = flat(f.pos - pos);
        let d = offset.length();
        if d > closest + 33. {
            continue;
        }
        let velocity = flat(f.vel);
        let cost = if closest < 10.0 {
            d
        } else {
            let away = velocity.dot(offset.normalize_or_zero());
            d + f.age * 9.0 + away * 0.75 + f32::from(escorts) * 1.8
        };
        if cost < best {
            best = cost;
            let t = (d / speed * 0.9 + f.age).min(1.65);
            target = f.pos + velocity.clamp_length_max(RUN) * t;
        }
    }
    target
}

/// In deathmatch isolated duels were expensive, particularly when the
/// opponent had help. Reinforce a fight a teammate can already reach.
fn regroup(s: &Scene, u: &Unit) -> Option<Vec3> {
    let mut best = f32::INFINITY;
    let mut target = None;
    for contact in &s.foes {
        let near = |f: &&Seen| f.e != u.e && f.pos.distance_squared(contact.pos) < 40.0 * 40.0;
        let help = s.allies.iter().filter(near).take(2).count();
        let escorts = s
            .foes
            .iter()
            .filter(|q| q.e != contact.e && q.pos.distance_squared(contact.pos) < 29.0 * 29.0)
            .count();
        let cost = contact.pos.distance(u.pos) + contact.age * 8.0 + escorts as f32 * 10.0 - help as f32 * 15.0;
        if cost < best {
            target = Some(contact.pos);
            best = cost;
        }
    }
    target
}

/// Make room to react when hurt or outnumbered. Stay near a partner
/// without standing so close that both must dodge the same threat.
fn skirmish(s: &Scene, u: &Unit, e: &Seen, side: f32, recovering: bool) -> Vec3 {
    const SUPPORT: f32 = 37.0 * 37.0;
    let to = flat(e.pos - u.pos);
    let toward = to.normalize_or_zero();
    let others = s
        .foes
        .iter()
        .filter(|f| f.e != e.e && f.age < 1.5 && f.pos.distance_squared(u.pos) < SUPPORT)
        .count();
    let support = s
        .allies
        .iter()
        .filter(|f| f.e != u.e && f.pos.distance_squared(e.pos) < SUPPORT)
        .count();
    let odds = (others as f32 - support as f32).clamp(-1.0, 2.0);
    let mut range = if recovering { 47.0 } else { 26.0 };
    range += if odds > 0.0 { odds * 6.0 } else { odds * 6.5 };
    let mut drive = left(toward) * side * 0.67 + toward * ((to.length() - range) / 7.0).clamp(-2.0, 1.4);
    let nearest = s.allies.iter().filter(|a| a.e != u.e).min_by(|a, b| {
        a.pos
            .distance_squared(u.pos)
            .total_cmp(&b.pos.distance_squared(u.pos))
    });
    if let Some(a) = nearest {
        drive = regroup_with(drive, flat(a.pos - u.pos), toward, recovering, odds > 0.0);
    }
    drive.normalize_or_zero()
}

/// Close a gap to the nearest partner quickly when outnumbered. If
/// wounded, prefer to meet them sideways or behind the current fight.
fn regroup_with(mut drive: Vec3, delta: Vec3, toward: Vec3, recovering: bool, outnumbered: bool) -> Vec3 {
    let distance = delta.length();
    let partner = delta.normalize_or_zero();
    drive += partner * ((distance - 17.0) / 12.0).clamp(-1.0, 1.0) * 1.31;
    if distance <= 18.0 {
        return drive;
    }
    let forward = partner.dot(toward).max(0.0);
    let caution = if recovering { 0.9 } else { 0.21 };
    let direction = (partner - toward * forward * caution).normalize_or(partner);
    let urgency = if recovering || outnumbered { 1.0 } else { 0.53 };
    drive + direction * ((distance - 18.0) / 14.0).min(1.0) * 1.3 * urgency
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wounded_runners_wait_for_a_margin_before_rejoining() {
        let mut runner = Runner::default();
        runner.recover(50.0);
        assert!(!runner.recovering);
        runner.recover(35.0);
        assert!(runner.recovering);
        runner.recover(50.0);
        assert!(runner.recovering);
        runner.recover(65.0);
        assert!(!runner.recovering);
    }

    #[test]
    fn partners_separate_up_close_but_rejoin_if_cut_off() {
        let pull = |gap, healing, alone| regroup_with(Vec3::ZERO, gap, Vec3::X, healing, alone);
        assert_eq!(pull(Vec3::ZERO, false, false), Vec3::ZERO);
        assert!(pull(Vec3::Z * 6.0, false, false).z < 0.0);
        assert_eq!(pull(Vec3::Z * 17.0, false, false), Vec3::ZERO);
        let far = Vec3::new(25.0, 0.0, 25.0);
        let urgent = pull(far, false, true);
        let wounded = pull(far, true, true);
        assert!(urgent.length() > pull(far, false, false).length());
        assert!(wounded.z > urgent.z && wounded.x < urgent.x);
    }
}
