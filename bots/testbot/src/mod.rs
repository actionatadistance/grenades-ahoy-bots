//! A do-nothing bot: the judge's end-to-end test of the PR pipeline (lint,
//! review, sandboxed build and smoke matches, merge). Gives no orders.

use bevy::prelude::*;

use super::{Brain, HullCmd, InfantryCtx, InfantryOrders, InfantryView, TanksView};
use crate::core::rng::Rng;

pub struct TestBot;

impl TestBot {
    pub fn new() -> Self {
        TestBot
    }
}

impl Brain for TestBot {
    fn name(&self) -> &'static str {
        "testbot"
    }
    fn tanks(&mut self, _view: &TanksView, _rng: &mut Rng) -> Vec<(Entity, HullCmd)> {
        Vec::new()
    }
    fn infantry(&mut self, _view: &InfantryView, _ctx: &mut InfantryCtx) -> InfantryOrders {
        InfantryOrders::default()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
