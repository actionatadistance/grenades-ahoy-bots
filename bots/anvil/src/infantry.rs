//! ANVIL's infantry: its own COMMANDER (who goes where, per mode), with
//! the soldiers' motor skills — paths, stairs, throws, reflexes — from
//! the house executor (`classic::executor`). A mode anvil doesn't
//! command yet is played by the house infantry whole.

use std::collections::BTreeMap;

use bevy::prelude::*;

use super::commander;
use super::super::classic::commander::Order;
use super::soldier;
use super::super::classic::{commander as house_commander, Classic};
use super::super::tanks::Field;
use super::super::{Brain, InfantryCtx, InfantryOrders, InfantryView, Seen};
use crate::core::config::GameMode;

/// Seconds between the commander's plans.
const PLAN_EVERY: f32 = 0.8;

pub struct Infantry {
    /// The house infantry: its soldiers' memory and orders board (which
    /// our commander writes), and the whole of it for modes we don't run.
    house: Classic,
    timer: f32,
    /// Assault: the house commander's clock, and the assault gun's memory.
    assault_timer: f32,
    guns: BTreeMap<Entity, super::gun::GunMem>,
    /// The arm's retry clock per man (`soldier`, `arm`).
    arm_wait: BTreeMap<Entity, f32>,
    /// Live grenades as last seen.
    nades: Vec<Nade>,
    /// `HIT_TRACE`: each man's hp last tick, and the burst his dodge last
    /// ran from (and when).
    last_hp: BTreeMap<Entity, f32>,
    dodged: BTreeMap<Entity, (Vec3, f32)>,
    /// What each enemy soldier has left, as far as the bursts seen near
    /// him say: (hp, when last hit). He heals as the engine heals him.
    pub est: BTreeMap<Entity, (f32, f32)>,
    /// Wounded men falling back to heal (`HURT`), and the cover each has
    /// picked (and when it was last checked).
    healing: BTreeMap<Entity, bool>,
    cover: BTreeMap<Entity, (Vec3, f32)>,
    /// Where our men threw from last tick (to tell our grenades from his).
    thrown: Vec<Vec3>,
    /// `HIT_TRACE`: when each man last came to life.
    born_at: BTreeMap<Entity, f32>,
    /// Our grenades in flight: (target, burst point, burst time).
    pending: Vec<(Entity, Vec3, f32)>,
    /// Assault defense: who stands on the front flag.
    guards: Vec<Entity>,
    /// Match clock (for the `ANVIL_TRACE` log).
    clock: f32,
    traced: f32,
}

impl Default for Infantry {
    fn default() -> Self {
        Self {
            house: Classic::new(Field::plain()),
            timer: 0.0,
            assault_timer: 0.0,
            guns: BTreeMap::new(),
            guards: Vec::new(),
            arm_wait: BTreeMap::new(),
            nades: Vec::new(),
            last_hp: BTreeMap::new(),
            dodged: BTreeMap::new(),
            est: BTreeMap::new(),
            healing: BTreeMap::new(),
            cover: BTreeMap::new(),
            thrown: Vec::new(),
            born_at: BTreeMap::new(),
            pending: Vec::new(),
            clock: 0.0,
            traced: 0.0,
        }
    }
}

/// A live grenade as the side follows it.
#[derive(Clone)]
pub struct Nade {
    pub pos: Vec3,
    pub fuse: f32,
    /// When it was first seen (its age, near enough: it's seen the tick
    /// after it's thrown).
    pub born: f32,
    /// Thrown by one of ours: its proximity fuse can't trip on us.
    pub ours: bool,
    /// Where it will be at each tick from the next until its fuse runs
    /// out, flown as the engine flies it (`fly`); empty until it's been
    /// seen twice.
    pub path: Vec<Vec3>,
    first: Option<Vec3>,
    burst: Option<Vec3>,
}

/// The engine's flight of a frag (`systems::grenade_system`), tick by
/// tick: gravity, a bounce off the face of a block it crosses, a bounce
/// off the ground along its slope, at rest under 1.3 m/s.
fn fly(view: &InfantryView, pos: Vec3, vel: Vec3, fuse: f32) -> Vec<Vec3> {
    use crate::core::config::{throw_cfg, GRAVITY};
    let dt = view.dt.max(1e-4);
    let e = throw_cfg::RESTITUTION;
    let (mut p, mut v, mut f) = (pos, vel, fuse);
    let mut out = Vec::with_capacity((fuse / dt).ceil() as usize + 1);
    while f > 0.0 && out.len() < 400 {
        v.y -= GRAVITY * dt;
        let prev = p;
        let mut q = prev + v * dt;
        let (ix, iy, iz) = (q.x.floor() as i32, q.y.floor() as i32, q.z.floor() as i32);
        if view.blocks.has(ix, iy, iz) {
            let (pix, piy, piz) = (prev.x.floor() as i32, prev.y.floor() as i32, prev.z.floor() as i32);
            if pix != ix {
                q.x = if v.x > 0.0 { ix as f32 - 0.02 } else { ix as f32 + 1.02 };
                v.x *= -e;
                v.y *= 0.85;
                v.z *= 0.85;
            } else if piz != iz {
                q.z = if v.z > 0.0 { iz as f32 - 0.02 } else { iz as f32 + 1.02 };
                v.z *= -e;
                v.x *= 0.85;
                v.y *= 0.85;
            } else if piy != iy {
                q.y = if v.y > 0.0 { iy as f32 - 0.02 } else { iy as f32 + 1.02 };
                v.y *= -e;
                v.x *= 0.75;
                v.z *= 0.75;
                if v.y.abs() < 1.0 {
                    v.y = 0.0;
                }
            } else {
                q.y = iy as f32 + 1.02;
            }
        }
        let th = view.terrain.height_at(q.x, q.z);
        if q.y - throw_cfg::PROJ_RADIUS < th {
            let n = view.terrain.normal_at(q.x, q.z);
            let vn = v.dot(n);
            if vn < 0.0 {
                v -= (1.0 + e) * vn * n;
                v.x *= throw_cfg::FRICTION;
                v.z *= throw_cfg::FRICTION;
            }
            q.y = th + throw_cfg::PROJ_RADIUS;
            if v.length() < 1.3 {
                v = Vec3::ZERO;
            }
        }
        p = q;
        f -= dt;
        out.push(p);
    }
    out
}

/// What a planner gets: the side's living men and its picture.
pub struct Board<'a> {
    pub team: u8,
    /// (entity, position, current order) of every living soldier.
    pub men: Vec<(Entity, Vec3, Order)>,
    /// Living enemies in the side's picture (last seen).
    pub enemies: Vec<Seen>,
    /// Living mates (the player included).
    pub mates: Vec<Seen>,
    pub view: &'a InfantryView<'a>,
}

impl Infantry {
    /// Follow the live grenades from tick to tick (a fuse runs down by
    /// exactly a tick, so it names the grenade): each one's velocity
    /// from where it was, and where and when it will go off — flown on
    /// with gravity, bouncing as the ground throws it.
    fn track_grenades(&mut self, view: &InfantryView) -> Vec<(Vec3, f32)> {
        let dt = view.dt.max(1e-4);
        let prev = std::mem::take(&mut self.nades);
        let mut bursts = Vec::new();
        let mut seen = vec![false; prev.len()];
        // Our men's chests and motion, for his grenades' proximity fuses
        // (`PROXY`: off, only the end of the fuse is forecast).
        let proxy = super::knob(view.team, "PROXY", 1.0) > 0.0;
        let chests: Vec<(Vec3, Vec3)> = view.units.iter().filter(|u| u.body.alive).map(|u| (u.pos + Vec3::Y * 0.9, Vec3::new(u.body.vel.x, 0.0, u.body.vel.z))).collect();
        for &(pos, fuse) in &view.grenades {
            let was = (0..prev.len())
                .filter(|&i| (prev[i].fuse - dt - fuse).abs() < dt * 0.25 + 1e-3 && prev[i].pos.distance(pos) < 3.0)
                .min_by(|&a, &b| prev[a].pos.distance_squared(pos).total_cmp(&prev[b].pos.distance_squared(pos)));
            if let Some(i) = was {
                seen[i] = true;
            }
            let (born, first, ours) = match was {
                Some(i) => (prev[i].born, prev[i].first, prev[i].ours),
                None => (self.clock - dt, None, self.thrown.iter().any(|o| o.distance(pos) < 3.0)),
            };
            let path = was.map(|i| fly(view, pos, (pos - prev[i].pos) / dt, fuse)).unwrap_or_default();
            let mut nade = Nade { pos, fuse, born, ours, path, first, burst: None };
            if let Some(&end) = nade.path.last() {
                // His grenade goes off where it first passes a chest of ours
                // (armed 0.2s after the throw), else where its fuse runs out.
                let age = self.clock - born;
                let early = if proxy && !ours {
                    nade.path.iter().enumerate().find_map(|(k, g)| {
                        let t = (k + 1) as f32 * dt;
                        (age + t > 0.2 && chests.iter().any(|(c, v)| (*c + *v * t).distance_squared(*g) < 1.3 * 1.3)).then_some((*g, t))
                    })
                } else {
                    None
                };
                let (b, tau) = early.unwrap_or((end, fuse));
                bursts.push((b, tau));
                nade.burst = Some(b);
                nade.first.get_or_insert(b);
            }
            self.nades.push(nade);
        }
        self.estimate(view, &prev, &seen);
        if super::knob(view.team, "HIT_TRACE", 0.0) > 0.0 {
            self.hit_trace(view, &prev, &seen);
            if (self.clock / 1.0).floor() != ((self.clock - view.dt) / 1.0).floor() {
                self.census(view);
            }
        }
        bursts
    }

    /// Every grenade that just went off hurt the enemies near it (as the
    /// engine hurts: linear over the radius from the chest); they heal
    /// `REGEN_RATE` after `REGEN_DELAY` unhurt; a dead man comes back whole.
    fn estimate(&mut self, view: &InfantryView, prev: &[Nade], seen: &[bool]) {
        use crate::core::config::{fighter as fcfg, spec, GrenadeType};
        let now = self.clock;
        let s = spec(GrenadeType::Frag);
        let trace = super::knob(view.team, "HIT_TRACE", 0.0) > 0.0;
        for f in view.fighters.iter().filter(|f| f.team != view.team) {
            let e = self.est.entry(f.e).or_insert((fcfg::HP, -100.0));
            if !f.alive {
                if trace && e.0 < fcfg::HP {
                    eprintln!("EST_DEATH t={now:.1} e={} est_left={:.0} since_hit={:.1}", f.e.index(), e.0, now - e.1);
                }
                *e = (fcfg::HP, -100.0);
            } else if now - e.1 > fcfg::REGEN_DELAY {
                if trace && e.0 < fcfg::HP {
                    eprintln!("EST_HEAL e={} amount={:.2}", f.e.index(), (fcfg::REGEN_RATE * view.dt).min(fcfg::HP - e.0));
                }
                e.0 = (e.0 + fcfg::REGEN_RATE * view.dt).min(fcfg::HP);
            }
        }
        for n in prev.iter().zip(seen).filter(|(n, s)| !**s && n.fuse < view.dt * 3.0).map(|(n, _)| n) {
            for f in view.fighters.iter().filter(|f| f.team != view.team && f.alive && f.age < 0.3) {
                let d = (f.pos + Vec3::Y * 0.9).distance(n.pos);
                if d < s.radius {
                    let e = self.est.entry(f.e).or_insert((fcfg::HP, -100.0));
                    if trace {
                        eprintln!("EST_HIT t={now:.1} e={} dmg={:.0} left_before={:.0}", f.e.index(), s.power * (1.0 - d / s.radius), e.0);
                    }
                    e.0 = (e.0 - s.power * (1.0 - d / s.radius)).max(1.0);
                    e.1 = now;
                }
            }
        }
    }

    /// `HIT_TRACE` census: how many of each side stand up high (on a roof
    /// or a wall: 2m+ over the ground), every 5s.
    fn census(&self, view: &InfantryView) {
        let up = |team_us: bool| {
            let v: Vec<f32> = view
                .fighters
                .iter()
                .filter(|s| s.alive && (s.team == view.team) == team_us && (team_us || s.age < 0.5))
                .map(|s| s.pos.y - view.terrain.height_at(s.pos.x, s.pos.z))
                .collect();
            (v.iter().filter(|h| **h > 2.0).count(), v.len())
        };
        let (a, b) = (up(true), up(false));
        let speeds = |team_us: bool| -> Vec<f32> {
            view.fighters.iter().filter(|s| s.alive && (s.team == view.team) == team_us && (team_us || s.age < 0.3)).map(|s| Vec2::new(s.vel.x, s.vel.z).length()).collect()
        };
        let fmt = |v: Vec<f32>| v.iter().map(|x| format!("{x:.1}")).collect::<Vec<_>>().join(",");
        eprintln!("CENSUS t={:.0} team={} ours_up={}/{} theirs_up={}/{} ours_v=[{}] theirs_v=[{}]", self.clock, view.team, a.0, a.1, b.0, b.1, fmt(speeds(true)), fmt(speeds(false)));
    }

    /// `HIT_TRACE`: every hit on one of ours, against the grenade that
    /// went off nearest him this tick — how much warning its flight gave,
    /// how far off our forecast of it was, and whether he was running.
    fn hit_trace(&mut self, view: &InfantryView, prev: &[Nade], seen: &[bool]) {
        // Life lengths: when each man came (back) to life.
        for u in &view.units {
            let was = self.last_hp.get(&u.e).copied().unwrap_or(0.0);
            if u.body.alive && was <= 0.0 {
                self.born_at.insert(u.e, self.clock);
            }
            if !u.body.alive && was > 0.0 {
                let enemies = view.fighters.iter().filter(|f| f.team != view.team && f.alive && f.age < 3.0).map(|f| Vec2::new(f.pos.x - u.pos.x, f.pos.z - u.pos.z).length()).fold(f32::INFINITY, f32::min);
                let near = |team_us: bool| view.fighters.iter().filter(|f| f.alive && f.e != u.e && (f.team == view.team) == team_us && (team_us || f.age < 3.0) && Vec2::new(f.pos.x - u.pos.x, f.pos.z - u.pos.z).length() < 35.0).count();
                eprintln!(
                    "DEATH t={:.1} team={} e={} lived={:.1} nearest_enemy={:.0} enemies35={} mates35={}",
                    self.clock,
                    view.team,
                    u.e.index(),
                    self.clock - self.born_at.get(&u.e).copied().unwrap_or(0.0),
                    enemies,
                    near(false),
                    near(true)
                );
            }
        }
        let gone: Vec<&Nade> = prev.iter().zip(seen).filter(|(n, s)| !**s && n.fuse < view.dt * 3.0).map(|(n, _)| n).collect();
        for n in &gone {
            let near = |team_us: bool| {
                view.fighters
                    .iter()
                    .filter(|s| s.alive && (s.team == view.team) == team_us && s.age < 0.5)
                    .map(|s| s.pos.distance(n.pos))
                    .fold(f32::INFINITY, f32::min)
            };
            let around: Vec<String> = view
                .fighters
                .iter()
                .filter(|s| s.alive && s.team != view.team && s.age < 0.3 && s.pos.distance(n.pos) < 15.0)
                .map(|s| format!("{}:{:.1},{:.1},{:.1},{:.1},{:.1}", s.e.index(), s.pos.x, s.pos.z, s.vel.x, s.vel.z, s.pos.y - view.terrain.height_at(s.pos.x, s.pos.z)))
                .collect();
            eprintln!(
                "BURST t={:.2} team={} flight={:.2} pos=({:.1},{:.1}) enemy={:.1} own={:.1} around=[{}]",
                self.clock,
                view.team,
                self.clock - n.born,
                n.pos.x,
                n.pos.z,
                near(false),
                near(true),
                around.join(" ")
            );
        }
        for u in &view.units {
            let hp = if u.body.alive { u.body.hp } else { 0.0 };
            let before = self.last_hp.insert(u.e, hp).unwrap_or(hp);
            if before - hp < 4.0 || before <= 0.0 {
                continue;
            }
            let chest = u.pos + Vec3::Y * 0.9;
            let Some(n) = gone.iter().min_by(|a, b| a.pos.distance_squared(chest).total_cmp(&b.pos.distance_squared(chest))) else {
                eprintln!("HIT t={:.1} team={} e={} dmg={:.0} died={} (no burst seen)", self.clock, view.team, u.e.index(), before - hp, !u.body.alive);
                continue;
            };
            let err = |b: Option<Vec3>| b.map_or(-1.0, |b| b.distance(n.pos));
            let dodge = self.dodged.get(&u.e).filter(|d| self.clock - d.1 < 3.0);
            eprintln!(
                "HIT t={:.1} team={} e={} dmg={:.0} died={} d={:.1} warn={:.2} err_first={:.1} err_last={:.1} dodging={} dodge_err={:.1} speed={:.1}",
                self.clock,
                view.team,
                u.e.index(),
                before - hp,
                !u.body.alive,
                n.pos.distance(chest),
                self.clock - n.born,
                err(n.first),
                err(n.burst),
                dodge.is_some(),
                dodge.map_or(-1.0, |d| d.0.distance(n.pos)),
                Vec2::new(u.body.vel.x, u.body.vel.z).length()
            );
        }
    }

    pub fn orders(&mut self, view: &InfantryView, ctx: &mut InfantryCtx) -> InfantryOrders {
        let planner: Option<fn(&Board, &mut crate::core::rng::Rng) -> Vec<(Entity, Order)>> = match view.mode {
            _ if std::env::var("ANVIL_HOUSE").is_ok() => None,
            GameMode::Koth => Some(commander::koth),
            GameMode::Conquest => Some(commander::conquest),
            GameMode::Deathmatch => Some(commander::deathmatch),
            GameMode::Zombie => Some(commander::zombie),
            _ => None,
        };
        let assault = matches!(view.mode, GameMode::Assault) && std::env::var("ANVIL_HOUSE").is_err();
        if planner.is_none() && !assault {
            return self.house.infantry(view, ctx);
        }
        let bursts = self.track_grenades(view);
        // The house soldiers' bookkeeping (as `Classic::infantry` keeps it).
        let house = &mut self.house;
        house.bots.retain(|e, _| view.units.iter().any(|u| u.e == *e));
        house.orders.retain(|e, _| view.units.iter().any(|u| u.e == *e));
        for u in &view.units {
            let b = house.bots.entry(u.e).or_default();
            if u.body.alive && !b.was_alive {
                b.attack_angle = u.body.muster_angle;
            }
            b.was_alive = u.body.alive;
        }
        self.clock += view.dt;
        if assault {
            // Assault: the house commander's envelopment (for now), our
            // soldiers carrying it out, the house assault gun.
            let stations = house.stations.get_or_insert_with(|| view.stations.clone());
            house_commander::plan(&mut self.assault_timer, &mut house.orders, &house.bots, &mut house.focus, stations, view, ctx);
            // (`AS_ATTACK`, on: our own attack over the house's — no
            // staging, divers on the flag, the rest wrapping it; see
            // `commander::assault_attack`.)
            if view.team == 0 && super::knob(view.team, "AS_ATTACK", 1.0) > 0.0 {
                commander::assault_attack(view, &mut house.orders);
            }
            if view.team == 0 && super::knob(view.team, "AS_PULSE", 0.0) > 0.0 {
                commander::assault_pulse(view, &mut house.orders);
            }
            if view.team == 1 {
                commander::flag_guards(view, &mut house.orders, &mut self.guards);
                // Spread posts vs the sparring partner's attack, 9 seeds:
                // 5 defenses held (11 flags) where the house's posts held 3
                // (5 flags); the house's attack still never takes all 8.
                if super::knob(view.team, "AS_SPREAD", 1.0) > 0.0 {
                    commander::spread_defense(view, &mut house.orders, &self.guards, &*stations);
                }
            }
            if super::knob(view.team, "TRACE", 0.0) > 0.0 && self.clock - self.traced >= super::knob(view.team, "TRACE_EVERY", 10.0) {
                self.traced = self.clock;
                assault_trace(view, &house.orders, self.clock);
            }
            let fighters = soldier::think(&mut house.bots, &house.orders, &mut self.arm_wait, &mut self.dodged, &self.est, &mut self.healing, &mut self.cover, &self.nades, &mut self.pending, self.clock, &bursts, view, ctx);
            self.thrown = fighters.iter().filter_map(|(_, c)| c.throw.map(|t| t.origin)).collect();
            let mut hulls = super::gun::command(&mut self.guns, &house.focus, view);
            // TANK_CLUSTER: the gun's round goes where its blast does the
            // most among the defenders in the picture (lofted over cover),
            // not at one man's feet — the sparring partner's assault gun,
            // all area fire, killed 1.8 a round to the house gun's 1.0.
            if super::knob(view.team, "TANK_CLUSTER", 0.0) > 0.0 {
                use crate::core::config::{spec, tank as tcfg, GrenadeType};
                let shell = spec(GrenadeType::Shell);
                for (e, cmd) in hulls.iter_mut() {
                    let Some(h) = view.hulls.iter().find(|h| h.e == *e) else { continue };
                    let muzzle = h.pos + Vec3::Y * tcfg::TURRET;
                    let min = super::knob(view.team, "TANK_CLUSTER_MIN", 60.0);
                    if let Some((score, aim)) = soldier::cluster_aim(view, view.team, muzzle, tcfg::SHOT_SPEED, shell.power, shell.radius, (tcfg::RANGE_MIN, 400.0), false) {
                        if score >= min {
                            cmd.aim = crate::core::brain::Aim::Point(aim);
                            cmd.fire = true;
                            cmd.bombard = true;
                        }
                    }
                }
            }
            return InfantryOrders { fighters, hulls };
        }
        let Some(planner) = planner else { unreachable!() };
        self.timer -= view.dt;
        if self.timer <= 0.0 {
            self.timer = super::knob(view.team, "PLAN_EVERY", PLAN_EVERY);
            let board = Board {
                team: view.team,
                men: view
                    .units
                    .iter()
                    .filter(|u| u.body.alive)
                    .map(|u| (u.e, u.pos, house.orders.get(&u.e).copied().unwrap_or_default()))
                    .collect(),
                enemies: view.fighters.iter().filter(|s| s.team != view.team && s.alive).copied().collect(),
                mates: view.fighters.iter().filter(|s| s.team == view.team && s.alive).copied().collect(),
                view,
            };
            for (e, o) in planner(&board, ctx.rng) {
                house.orders.insert(e, o);
            }
            if super::knob(view.team, "TRACE", 0.0) > 0.0 && self.clock - self.traced >= super::knob(view.team, "TRACE_EVERY", 10.0) {
                self.traced = self.clock;
                trace(&board, &house.orders, self.clock);
            }
        }
        if let Some(k) = view.koth.filter(|k| k.owner == Some(view.team) && k.winner.is_none()) {
            if super::knob(view.team, "K_COVER", 0.0) > 0.0 {
                commander::cover(view, k.flag_pos, &mut house.orders);
            }
        }
        let fighters = soldier::think(&mut house.bots, &house.orders, &mut self.arm_wait, &mut self.dodged, &self.est, &mut self.healing, &mut self.cover, &self.nades, &mut self.pending, self.clock, &bursts, view, ctx);
            self.thrown = fighters.iter().filter_map(|(_, c)| c.throw.map(|t| t.origin)).collect();
        InfantryOrders { fighters, hulls: Vec::new() }
    }
}

/// Assault: where the side's men stand from the front flag, what they're
/// told, how close they crowd (`ANVIL_TRACE=1`).
fn assault_trace(view: &InfantryView, orders: &BTreeMap<Entity, Order>, clock: f32) {
    let Some(a) = view.assault else { return };
    let fp = a.flags[a.front.min(a.flags.len() - 1)].0;
    let men: Vec<(Entity, Vec3)> = view.units.iter().filter(|u| u.body.alive).map(|u| (u.e, u.pos)).collect();
    let mut d: Vec<f32> = men.iter().map(|m| Vec2::new(m.1.x - fp.x, m.1.z - fp.z).length()).collect();
    d.sort_by(|x, y| x.total_cmp(y));
    let q = |f: f32| d.get(((d.len() as f32 - 1.0) * f).round() as usize).copied().unwrap_or(0.0);
    let nn: f32 = men
        .iter()
        .map(|m| men.iter().filter(|o| o.0 != m.0).map(|o| o.1.distance(m.1)).fold(f32::INFINITY, f32::min))
        .filter(|x| x.is_finite())
        .sum::<f32>()
        / men.len().max(1) as f32;
    let crowd = men.iter().filter(|m| men.iter().filter(|o| o.0 != m.0 && o.1.distance(m.1) < 6.0).count() >= 3).count();
    let (mut hold, mut man, mut push, mut other) = (0, 0, 0, 0);
    for (e, _) in &men {
        match orders.get(e) {
            Some(Order::Hold { .. }) => hold += 1,
            Some(Order::Man { .. }) => man += 1,
            Some(Order::Push { .. }) => push += 1,
            _ => other += 1,
        }
    }
    let mut tod: Vec<f32> = men
        .iter()
        .filter_map(|(e, _)| match orders.get(e) {
            Some(Order::Push { to, .. }) | Some(Order::Hold { at: to }) | Some(Order::Stage { at: to }) => Some(Vec2::new(to.x - fp.x, to.z - fp.z).length()),
            _ => None,
        })
        .collect();
    tod.sort_by(|x, y| x.total_cmp(y));
    let tq = |f: f32| tod.get(((tod.len() as f32 - 1.0) * f).round() as usize).copied().unwrap_or(0.0);
    let foes: Vec<f32> = view.fighters.iter().filter(|s| s.team != view.team && s.alive).map(|s| Vec2::new(s.pos.x - fp.x, s.pos.z - fp.z).length()).collect();
    let foe_near = foes.iter().filter(|x| **x < 40.0).count();
    eprintln!(
        "ATRACE t={clock:>4.0} team={} front={} flag=({:.0},{:.0}) alive={:>2} flag-dist q10/50/90 {:.0}/{:.0}/{:.0} orders q10/50/90 {:.0}/{:.0}/{:.0} nn {:.1} crowd {} | hold={hold} man={man} push={push} other={other} | foes seen {} within 40m {}",
        view.team, a.front, fp.x, fp.z, men.len(), q(0.1), q(0.5), q(0.9), tq(0.1), tq(0.5), tq(0.9), nn, crowd, foes.len(), foe_near
    );
}

/// One line of the side's state: who's alive, what it holds, what it's
/// told to do (`ANVIL_TRACE=1`).
fn trace(b: &Board, orders: &BTreeMap<Entity, Order>, clock: f32) {
    let mut line = format!("TRACE t={clock:>4.0} team={} alive={:>2} seen={:>2}", b.team, b.men.len(), b.enemies.len());
    if let Some(c) = b.view.conquest {
        let own: String = c.points.iter().map(|p| match p.owner { Some(t) if t == b.team => 'O', Some(_) => 'x', None => '.' }).collect();
        line += &format!(" points={own} score={:.0}/{:.0}", c.score[b.team as usize], c.score[1 - b.team as usize]);
        if super::knob(b.team, "CQ_TRACE", 0.0) > 0.0 {
            // Per point: where, how far from our centre, ours within 12m / theirs seen within 12m.
            let centre = b.men.iter().fold(Vec3::ZERO, |a, m| a + m.1) / b.men.len().max(1) as f32;
            for (i, p) in c.points.iter().enumerate() {
                let ours = b.men.iter().filter(|m| Vec2::new(m.1.x - p.pos.x, m.1.z - p.pos.z).length() < 12.0).count();
                let theirs = b.enemies.iter().filter(|e| Vec2::new(e.pos.x - p.pos.x, e.pos.z - p.pos.z).length() < 12.0).count();
                let to: usize = orders.iter().filter(|(_, o)| matches!(o, Order::Push { to, .. } if Vec2::new(to.x - p.pos.x, to.z - p.pos.z).length() < 1.0)).count();
                line += &format!(" | p{i}({:.0},{:.0}) d{:.0} sent{to} {ours}v{theirs}", p.pos.x, p.pos.z, Vec2::new(p.pos.x - centre.x, p.pos.z - centre.z).length());
            }
        }
    }
    if let Some(k) = b.view.koth {
        let d: Vec<f32> = b.men.iter().map(|m| Vec2::new(m.1.x - k.flag_pos.x, m.1.z - k.flag_pos.z).length()).collect();
        let speed: Vec<f32> = b.view.units.iter().filter(|u| u.body.alive).map(|u| Vec2::new(u.body.vel.x, u.body.vel.z).length()).collect();
        let theirs = b.enemies.iter().map(|e| Vec2::new(e.pos.x - k.flag_pos.x, e.pos.z - k.flag_pos.z).length()).fold(f32::INFINITY, f32::min);
        if super::knob(b.team, "SIEGE_TRACE", 0.0) > 0.0 {
            let mut ours: Vec<f32> = d.clone();
            ours.sort_by(|a, b| a.total_cmp(b));
            let mut seen: Vec<(f32, f32)> = b.enemies.iter().map(|e| (Vec2::new(e.pos.x - k.flag_pos.x, e.pos.z - k.flag_pos.z).length(), e.age)).collect();
            seen.sort_by(|a, b| a.0.total_cmp(&b.0));
            let f = |v: &[f32]| v.iter().map(|x| format!("{x:.0}")).collect::<Vec<_>>().join(",");
            let g = |v: &[(f32, f32)]| v.iter().map(|x| format!("{:.0}{}", x.0, if x.1 > 0.5 { "'" } else { "" })).collect::<Vec<_>>().join(",");
            line += &format!(" wave {:.1} | ours [{}] theirs [{}]", k.wave_timer, f(&ours), g(&seen));
        }
        line += &format!(
            " flag: theirs {theirs:.0}m nearest {:.0}m mean {:.0}m owner {:?} | speed mean {:.1}",
            d.iter().copied().fold(f32::INFINITY, f32::min),
            d.iter().sum::<f32>() / d.len().max(1) as f32,
            k.owner,
            speed.iter().sum::<f32>() / speed.len().max(1) as f32
        );
    }
    let (mut hold, mut push, mut dive, mut other) = (0, 0, 0, 0);
    for (e, _, _) in &b.men {
        match orders.get(e) {
            Some(Order::Hold { .. }) => hold += 1,
            Some(Order::Push { dive: true, .. }) => dive += 1,
            Some(Order::Push { .. }) => push += 1,
            _ => other += 1,
        }
    }
    line += &format!(" hold={hold} dive={dive} push={push} other={other}");
    eprintln!("{line}");
}
