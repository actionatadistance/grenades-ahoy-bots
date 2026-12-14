//! Quartz plays through the public brain interface. All memory is per side
//! and per match. Only the supplied observations and team RNG inform orders.

use bevy::prelude::*;

use super::{Brain, HullCmd, InfantryCtx, InfantryOrders, InfantryView, TanksView};
use crate::core::rng::Rng;

mod combat;
mod foot;
mod movement;
mod objectives;
mod path;
mod tanks;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub struct Quartz {
    infantry: foot::Squad,
    company: tanks::Company,
}

impl Brain for Quartz {
    fn name(&self) -> &'static str {
        "quartz"
    }

    fn infantry(&mut self, view: &InfantryView, ctx: &mut InfantryCtx) -> InfantryOrders {
        self.infantry.orders(view, ctx.rng)
    }

    fn tanks(&mut self, view: &TanksView, rng: &mut Rng) -> Vec<(Entity, HullCmd)> {
        self.company.orders(view, rng)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// All path lengths and steering decisions are on the horizontal plane.
fn flat(p: Vec3) -> Vec3 {
    Vec3::new(p.x, 0.0, p.z)
}

fn left(v: Vec3) -> Vec3 {
    Vec3::new(-v.z, 0.0, v.x)
}

fn bearing(v: Vec3) -> f32 {
    (-v.x).atan2(-v.z)
}
