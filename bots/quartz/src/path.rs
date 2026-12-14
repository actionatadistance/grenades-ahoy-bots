//! Local, bounded detours. A runner usually changes objectives long before
//! crossing a town. Find the next few corners and leave the rest of the
//! route for later, especially when a moving destination is inside a wall.

use std::{cmp::Reverse, collections::BinaryHeap};

use bevy::prelude::*;

use crate::core::{blocks::BlockStore, terrain::Terrain};

const RADIUS: i32 = 32;
const WIDTH: usize = (RADIUS * 2 + 1) as usize;
const UNKNOWN: u16 = u16::MAX;
const OPEN: u16 = UNKNOWN - 1;
const WALL: u16 = UNKNOWN - 2;

#[derive(Clone, Copy)]
struct Cell {
    cost: u16,
    parent: u16,
}

struct Grid<'a> {
    origin: IVec2,
    terrain: &'a Terrain,
    blocks: &'a BlockStore,
    cells: Vec<Cell>,
}

impl Grid<'_> {
    fn point(&self, i: usize) -> IVec2 {
        self.origin + IVec2::new((i % WIDTH) as i32, (i / WIDTH) as i32)
    }

    fn open(&mut self, i: usize) -> bool {
        if self.cells[i].cost == UNKNOWN {
            let IVec2 { x, y: z } = self.point(i);
            let level = self.terrain.height_at(x as f32 + 0.5, z as f32 + 0.5);
            let floor = (level + 0.35).floor() as i32;
            let blocked = self.blocks.has(x, floor + 1, z)
                || (self.blocks.has(x, floor, z) && self.blocks.has(x, floor + 2, z));
            self.cells[i].cost = if blocked { WALL } else { OPEN };
        }
        self.cells[i].cost != WALL
    }

    /// Leave room on both sides before skipping a corner.
    fn clear(&mut self, from: Vec2, to: Vec2) -> bool {
        let line = to - from;
        let count = (line.length() * 2.5).ceil() as usize;
        let side = line.normalize_or_zero().perp() * 0.36;
        (1..=count).all(|k| {
            let p = from + line * (k as f32 / count as f32);
            [p + side, p - side].into_iter().all(|q| {
                let local = q.floor().as_ivec2() - self.origin;
                local.min_element() >= 0
                    && local.max_element() < WIDTH as i32
                    && self.open(local.y as usize * WIDTH + local.x as usize)
            })
        })
    }
}

/// Return a stack of waypoints, nearest last. A weighted search favours
/// reaching a usable exit over finding the shortest possible path.
pub fn detour(terrain: &Terrain, blocks: &BlockStore, from: Vec3, goal: Vec3) -> Vec<Vec3> {
    let start = from.xz().floor().as_ivec2();
    let end = goal.xz().floor().as_ivec2();
    let mut grid = Grid {
        origin: start - IVec2::splat(RADIUS),
        terrain,
        blocks,
        cells: vec![
            Cell {
                cost: UNKNOWN,
                parent: 0
            };
            WIDTH * WIDTH
        ],
    };
    let estimate = |p: IVec2| {
        let d = (p - end).abs();
        10 * d.max_element() + 4 * d.min_element()
    };
    let first = WIDTH * WIDTH / 2;
    let mut best = (estimate(start), first);
    grid.cells[first].cost = 0;
    let mut queue = BinaryHeap::new();
    queue.push(Reverse((5 * best.0, best.0, first)));
    let limit = terrain.half() as i32 - 1;
    for _ in 0..512 {
        let Some(Reverse((rank, h, i))) = queue.pop() else {
            break;
        };
        let cost = grid.cells[i].cost;
        if rank != 4 * i32::from(cost) + 5 * h {
            continue;
        }
        if h < best.0 {
            best = (h, i);
        }
        let p = grid.point(i);
        if h == 0 || (p - start).abs().max_element() == RADIUS {
            break;
        }
        let w = WIDTH as isize;
        for (dx, dz) in [
            (1, 0),
            (0, w),
            (-1, 0),
            (0, -w),
            (1, w),
            (1, -w),
            (-1, w),
            (-1, -w),
        ] {
            let j = i.wrapping_add_signed(dx + dz);
            let diag = dx != 0 && dz != 0;
            let next = cost + if diag { 14 } else { 10 };
            if next >= grid.cells[j].cost || !grid.open(j) {
                continue;
            }
            if diag && (!grid.open(i.wrapping_add_signed(dx)) || !grid.open(i.wrapping_add_signed(dz))) {
                continue;
            }
            let q = grid.point(j);
            if q.abs().max_element() > limit {
                continue;
            }
            grid.cells[j] = Cell {
                cost: next,
                parent: i as u16,
            };
            let h = estimate(q);
            queue.push(Reverse((4 * i32::from(next) + 5 * h, h, j)));
        }
    }
    let mut trail = Vec::new();
    let mut i = best.1;
    while i != first {
        trail.push(grid.point(i).as_vec2() + Vec2::splat(0.5));
        i = grid.cells[i].parent as usize;
    }
    let mut here = from.xz();
    let mut corners = Vec::new();
    while !trail.is_empty() {
        // Search forward from here, so a blind corner doesn't force
        // checking the entire length of the street behind it.
        let mut k = trail.len() - 1;
        while k > 0 && grid.clear(here, trail[k - 1]) {
            k -= 1;
        }
        here = trail[k];
        corners.push(Vec3::new(here.x, 0., here.y));
        trail.truncate(k);
    }
    corners.reverse();
    corners
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::blocks::BlockMat;

    #[test]
    fn a_wall_with_one_gap_gets_a_short_detour() {
        let mut blocks = BlockStore::default();
        let wall = (-12..=12)
            .filter(|&z| z != 4)
            .map(|z| ((0, 1, z), BlockMat::Brick))
            .collect();
        blocks.add_grouped(&wall, 1);
        let terrain = Terrain::new(128, 1.);
        let start = Vec3::new(-8.5, 0., 0.5);
        let goal = Vec3::new(8.5, 0., 0.5);
        let corners = detour(&terrain, &blocks, start, goal);
        assert_eq!(corners[0], goal);
        assert!(corners.len() <= 6);
        let mut prev = start;
        for p in corners.into_iter().rev() {
            for i in 0..=100 {
                assert!(!blocks.solid_at(prev.lerp(p, i as f32 / 100.) + Vec3::Y * 1.5));
            }
            prev = p;
        }
    }

    #[test]
    fn route_stops_at_the_edge_of_the_local_grid() {
        let terrain = Terrain::new(256, 1.);
        let blocks = BlockStore::default();
        let start = Vec3::new(-0.5, 0., 0.5);
        for dir in [Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z, Vec3::X + Vec3::Z] {
            assert_eq!(
                detour(&terrain, &blocks, start, start + dir * 100.),
                vec![start + dir * RADIUS as f32]
            );
        }
    }
}
