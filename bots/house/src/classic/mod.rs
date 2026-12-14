//! The CLASSIC brain: the tank company's field (`brain::tanks::Field`)
//! and the infantry's commander and executor — the AI the game grew up
//! with. The commander turns the mode's state into an order per soldier
//! (`commander`); each soldier carries his out with his own reflexes
//! (`executor`); how a side fights is tuned in `prefs`.

use std::collections::BTreeMap;

use bevy::prelude::*;

use super::tanks::Field;
use super::{Brain, HullCmd, InfantryCtx, InfantryOrders, InfantryView, Overlay, TanksView};
use crate::core::plugin::Stations;
use crate::core::rng::Rng;

pub mod assault_gun;
pub mod commander;
pub mod executor;
pub mod prefs;

pub use commander::Order;

pub struct Classic {
    field: Field,
    /// Each soldier's memory and current order.
    pub bots: BTreeMap<Entity, Bot>,
    pub orders: BTreeMap<Entity, Order>,
    /// Countdown to the commander's next plan.
    command_timer: f32,
    /// The commander's boards: the main effort it has called (assault
    /// attackers; the assault gun supports it), and who holds which of
    /// the map's defensive posts (assault defenders).
    pub focus: AttackFocus,
    pub stations: Option<Stations>,
    /// The assault gun's memory, per hull.
    guns: BTreeMap<Entity, assault_gun::GunMem>,
}

impl Classic {
    pub fn new(field: Field) -> Self {
        Self {
            field,
            bots: BTreeMap::new(),
            orders: BTreeMap::new(),
            command_timer: 0.0,
            focus: AttackFocus::default(),
            stations: None,
            guns: BTreeMap::new(),
        }
    }
}

/// The blue commander's current main effort (assault): where the
/// infantry is massing, and whether a general assault has been called
/// (fire superiority achieved — convert it NOW). Auxiliary assets (the
/// tank) position to SUPPORT this — infantry doctrine leads.
#[derive(Default)]
pub struct AttackFocus {
    pub point: Option<Vec3>,
    pub general_assault: bool,
    /// Seconds of committed general assault remaining. A trigger arms
    /// this; while it burns, the assault stays called even if the
    /// trigger condition flickers off — half-pressed assaults that
    /// reverse mid-dive read as (and are) indecision.
    pub hold: f32,
    /// The defensive line is actually broken (flag bare or garrison
    /// nearly wiped) — the armor's cue to close. Infantry mass
    /// superiority alone is NOT this: it sends infantry, not the tank.
    pub line_broken: bool,
}



impl Brain for Classic {
    fn name(&self) -> &'static str {
        self.field.name()
    }
    fn tanks(&mut self, view: &TanksView, rng: &mut Rng) -> Vec<(Entity, HullCmd)> {
        self.field.tanks(view, rng)
    }
    fn overlay(&self) -> Option<&Overlay> {
        self.field.overlay()
    }
    fn infantry(&mut self, view: &InfantryView, ctx: &mut InfantryCtx) -> InfantryOrders {
        // Soldiers who left the side (eaten and turned) are forgotten; a
        // new one starts from nothing; one back from the dead runs out
        // on the lane he mustered in.
        self.bots.retain(|e, _| view.units.iter().any(|u| u.e == *e));
        self.orders.retain(|e, _| view.units.iter().any(|u| u.e == *e));
        for u in &view.units {
            let b = self.bots.entry(u.e).or_default();
            if u.body.alive && !b.was_alive {
                b.attack_angle = u.body.muster_angle;
            }
            b.was_alive = u.body.alive;
        }
        let stations = self.stations.get_or_insert_with(|| view.stations.clone());
        {
            let _t = bevy::log::info_span!("classic: commander").entered();
            commander::plan(&mut self.command_timer, &mut self.orders, &self.bots, &mut self.focus, stations, view, ctx);
        }
        let fighters = {
            let _t = bevy::log::info_span!("classic: executor").entered();
            executor::think(&mut self.bots, &self.orders, view, ctx)
        };
        let hulls = {
            let _t = bevy::log::info_span!("classic: assault gun").entered();
            assault_gun::command(&mut self.guns, &self.focus, view)
        };
        InfantryOrders { fighters, hulls }
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// What the classic brain remembers about one of its soldiers.
#[derive(Default)]
pub struct Bot {
    pub think: f32,
    pub move_target: Option<Vec3>,
    pub stuck: f32,
    /// Where `stuck` started counting: stuck is measured by ground
    /// covered, not speed (a bot jittering against a wall moves fast and
    /// gets nowhere).
    pub stuck_from: Vec3,
    /// Progress clock toward the current move target: time since the
    /// bot last got a metre closer to `goal` (best so far `goal_best`).
    /// Wandering a rubble pit covers ground without making any.
    pub goal: Vec3,
    pub goal_best: f32,
    pub no_progress: f32,
    /// True while an enemy is in sight range — faces the enemy instead of
    /// the direction of travel.
    pub engaged: bool,
    /// Pitch the bot is laying its look on (the arc of the throw it is
    /// lining up); `f.pitch` eases toward it every tick.
    pub look_pitch: f32,
    /// An enemy is inside throwing range and a throw is being lined up —
    /// the rig's wind-up pose keys off this.
    pub lining_up: bool,
    /// Committed wall-detour heading and time remaining. Committing to a
    /// side (instead of re-deciding every tick) is what makes bots slide
    /// along walls to openings instead of jittering into them.
    pub detour_dir: Vec3,
    pub detour_time: f32,
    /// Preferred detour side (+1/-1), sticky across detours.
    pub detour_sign: f32,
    /// Planned way round a wall (`nav::find_path`) toward `path_goal`;
    /// replanned at most every `path_cd`.
    pub path: Vec<Vec3>,
    pub path_goal: Vec3,
    pub path_cd: f32,
    /// Zombie drawn to the living from beyond `AGGRO`: walks, not runs.
    pub shamble: bool,
    /// Zombie temperament, rolled on its first think: climbers take to
    /// the roofs to wait for the squad (`zombie::CLIMBERS`).
    pub climber: Option<bool>,
    /// Vantage route being followed (door -> stairs -> roof), current
    /// waypoint index, and how long to hold the roof once there.
    pub route: Vec<Vec3>,
    pub route_step: usize,
    pub perch_hold: f32,
    /// Seconds since the route was adopted — routes EXPIRE (26s normal,
    /// 45s manning) so a wedged climb can never own a bot forever.
    pub route_age: f32,
    /// True while the route leads to a rocket mount: crewing under fire
    /// is the job, so incoming splash doesn't abandon the climb.
    pub manning: bool,
    /// Cooldown for melee strikes (punching out windows in the way).
    pub melee_cd: f32,
    /// Seconds without gaining ground or engaging an enemy, and the spot
    /// progress is measured from. See `ai_cfg::FUTILITY_FUSE`.
    pub futility: f32,
    pub futility_anchor: Option<Vec3>,
    /// Assault attacker's angle of attack (radians, ±60° off the
    /// approach axis), rolled fresh each spawn: the man runs out on this
    /// bearing and only curves onto the flag as he closes, so a wave
    /// approaches as a dispersed fan instead of a column.
    pub attack_angle: f32,
    /// Alive at the last think (a respawn rolls a fresh `attack_angle`).
    pub was_alive: bool,
}
