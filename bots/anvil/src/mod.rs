//! ANVIL: a competition brain. The tank company is its own
//! (`anvil::tanks`); the infantry modes start out on the house infantry
//! (`classic::Classic`) and are replaced mode by mode as replays show
//! where it loses.

use bevy::prelude::*;

use super::{Brain, HullCmd, InfantryCtx, InfantryOrders, InfantryView, TanksView};
use crate::core::rng::Rng;

pub mod arm;
pub mod commander;
pub mod gun;
pub mod infantry;
pub mod route;
pub mod soldier;
pub mod tanks;

/// A tuning override, read once from the environment: `ANVIL_<NAME>`,
/// or for one side only `ANVIL_B_<NAME>` / `ANVIL_R_<NAME>` (so anvil
/// can play a variant of itself). How A/B runs try a change without a
/// rebuild.
pub fn knob(team: u8, name: &str, default: f32) -> f32 {
    static KNOBS: std::sync::OnceLock<Vec<(String, f32)>> = std::sync::OnceLock::new();
    let all = KNOBS.get_or_init(|| std::env::vars().filter_map(|(k, v)| Some((k.strip_prefix("ANVIL_")?.to_string(), v.parse().ok()?))).collect());
    let side = format!("{}_{name}", if team == 0 { "B" } else { "R" });
    let find = |k: &str| all.iter().find(|(n, _)| n == k).map(|(_, v)| *v);
    find(&side).or_else(|| find(name)).unwrap_or(default)
}

pub struct Anvil {
    company: tanks::Company,
    infantry: infantry::Infantry,
}

impl Anvil {
    pub fn new() -> Self {
        Self { company: tanks::Company::default(), infantry: infantry::Infantry::default() }
    }
}

impl Brain for Anvil {
    fn name(&self) -> &'static str {
        "anvil"
    }
    fn tanks(&mut self, view: &TanksView, rng: &mut Rng) -> Vec<(Entity, HullCmd)> {
        self.company.orders(view, rng)
    }
    fn infantry(&mut self, view: &InfantryView, ctx: &mut InfantryCtx) -> InfantryOrders {
        self.infantry.orders(view, ctx)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
