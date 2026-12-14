//! ANVIL's ROUTES: A* over 1m columns like the engine's planner (a
//! column is walkable where a man stands on the ground or one block up),
//! but stepping up onto a block costs what it costs on the ground. The
//! fighter glides up a knee-high block — unless it sits at chest height
//! off a slope, and then it stops him dead: on the KOTH race tape the
//! runners stalled a second at each garden wall and at the fort's outer
//! ring a few paces from the street gap, while the other side ran the
//! street in. The engine's planner counts the step as free and string-
//! pulls straight over it.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use bevy::prelude::*;

use crate::core::blocks::{BlockStore, FastMap};
use crate::core::terrain::Terrain;

/// Expansions per plan (a 120m run through a town fits).
const BUDGET: usize = 24000;

/// Standing level in column (ix, iz) and whether it's on a block, if a
/// man fits there.
fn stand(terrain: &Terrain, blocks: &BlockStore, ix: i32, iz: i32) -> Option<(i32, bool)> {
    let g = (terrain.height_at(ix as f32 + 0.5, iz as f32 + 0.5) + 0.35).floor() as i32;
    let up = blocks.has(ix, g, iz);
    let s = if up { g + 1 } else { g };
    (!blocks.has(ix, s, iz) && !blocks.has(ix, s + 1, iz)).then_some((s, up))
}

/// The straight walk from `a` to `b` stays on open ground: walkable
/// columns a body's width either side, none of them up on a block
/// (unless `a` already is).
fn level_line(terrain: &Terrain, blocks: &BlockStore, a: Vec2, b: Vec2) -> bool {
    let d = b - a;
    let len = d.length();
    if len < 1e-3 {
        return true;
    }
    let start_up = stand(terrain, blocks, a.x.floor() as i32, a.y.floor() as i32).is_some_and(|s| s.1);
    let side = Vec2::new(-d.y, d.x) / len * 0.35;
    let steps = (len / 0.4).ceil() as i32;
    (1..=steps).all(|i| {
        let p = a + d * (i as f32 / steps as f32);
        [side, -side].iter().all(|o| {
            let q = p + *o;
            stand(terrain, blocks, q.x.floor() as i32, q.y.floor() as i32).is_some_and(|s| start_up || !s.1)
        })
    })
}

/// Waypoints from `from` toward `to`; `step` is the cost of stepping up
/// onto a block in tenths of a metre of running. Like the engine's: if
/// the goal can't be reached, the way to the closest point found; `None`
/// when that's no closer than where we stand.
pub fn plan(terrain: &Terrain, blocks: &BlockStore, from: Vec3, to: Vec3, step: u32) -> Option<Vec<Vec3>> {
    let lim = (terrain.half() - 1.0) as i32;
    let start = (from.x.floor() as i32, from.z.floor() as i32);
    let goal = (to.x.floor() as i32, to.z.floor() as i32);
    let h = |c: (i32, i32)| {
        let (dx, dz) = ((c.0 - goal.0).abs(), (c.1 - goal.1).abs());
        (10 * dx.max(dz) + 4 * dx.min(dz)) as u32
    };
    let mut memo: FastMap<(i32, i32), Option<(i32, bool)>> = FastMap::default();
    let mut at = |c: (i32, i32)| *memo.entry(c).or_insert_with(|| stand(terrain, blocks, c.0, c.1));
    let mut came: FastMap<(i32, i32), (i32, i32)> = FastMap::default();
    let mut cost: FastMap<(i32, i32), u32> = FastMap::default();
    let mut open = BinaryHeap::new();
    cost.insert(start, 0);
    open.push(Reverse((h(start), 0u32, start)));
    let mut best = (h(start), start);
    let mut expanded = 0;
    while let Some(Reverse((_, g, c))) = open.pop() {
        if cost.get(&c).is_some_and(|&k| k < g) {
            continue;
        }
        if c == goal {
            best = (0, c);
            break;
        }
        if h(c) < best.0 {
            best = (h(c), c);
        }
        expanded += 1;
        if expanded > BUDGET {
            break;
        }
        let here = at(c);
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
            let n = (c.0 + dx, c.1 + dz);
            if n.0.abs() > lim || n.1.abs() > lim {
                continue;
            }
            let Some((lvl, up)) = at(n) else { continue };
            // No cutting corners past a wall.
            if dx != 0 && dz != 0 && (at((c.0 + dx, c.1)).is_none() || at((c.0, c.1 + dz)).is_none()) {
                continue;
            }
            let climb = up && here.is_none_or(|(l, u)| !u || lvl > l);
            let ng = g + if dx != 0 && dz != 0 { 14 } else { 10 } + if climb { step } else { 0 };
            if cost.get(&n).is_none_or(|&k| ng < k) {
                cost.insert(n, ng);
                came.insert(n, c);
                open.push(Reverse((ng + h(n), ng, n)));
            }
        }
    }
    if best.1 == start || best.0 + 20 >= h(start) {
        return None;
    }
    let mut cells = vec![best.1];
    while let Some(&p) = came.get(cells.last().unwrap()) {
        cells.push(p);
    }
    cells.reverse();
    // String-pull: keep only the corners a level straight walk can't skip.
    let centre = |c: (i32, i32)| Vec2::new(c.0 as f32 + 0.5, c.1 as f32 + 0.5);
    let mut out = Vec::new();
    let mut at = Vec2::new(from.x, from.z);
    let mut i = 0;
    while i + 1 < cells.len() {
        let mut j = (cells.len() - 1).min(i + 40);
        while j > i + 1 && !level_line(terrain, blocks, at, centre(cells[j])) {
            j -= 1;
        }
        at = centre(cells[j]);
        out.push(Vec3::new(at.x, 0.0, at.y));
        i = j;
    }
    Some(out)
}
