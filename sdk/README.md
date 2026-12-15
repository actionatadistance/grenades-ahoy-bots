# ga-bot — the GRENADES AHOY bot SDK

Write a bot for the league without the engine's source. A bot is a crate
that implements `ga_bot::Bot`:

```rust
use ga_bot::*;

#[derive(Default)]
pub struct MyBot;

impl Bot for MyBot {
    fn name(&self) -> &'static str { "mybot" }
    fn tanks(&mut self, view: &TanksView, world: &World, rng: &mut Rng) -> Vec<(UnitId, HullCmd)> { /* ... */ }
    fn infantry(&mut self, view: &InfantryView, world: &World, rng: &mut Rng) -> InfantryOrders { /* ... */ }
}

ga_bot::export!(MyBot);
```

- **The view** (`TanksView`, `InfantryView`) is what your side can know this
  tick: your units, the match's public state, the map's fixtures, and only
  the enemies your own units have seen.
- **The world** (`World`) answers questions about the ground as it stands:
  `height_at`, `normal_at`, `block` / `has` / `solid_at`, `los_clear`,
  `sight_clear` (a tank crew's: trees, hulks and smoke too), `surface_below`,
  `find_path`.
- **The orders** (`HullCmd`, `FighterCmd`) are carried out by the engine
  under its rules — reloads, throw pace and aim error, speed caps.
- `ga_bot::config` is the game's every constant; `Rng` is your own seeded
  generator (use it, and `BTreeMap`/`BTreeSet`, so a seed replays the same).
- `solve_throw_for_time`, `solve_throw_dir` and `wrap_angle` are the
  engine's own helpers.

Start from [`template/starter`](../template/starter). Build to `.wasm`
(`cargo build --release --target wasm32-unknown-unknown`) to test with the
league binaries (`BRAIN_BLUE=wasm:path/to/mybot.wasm ./sim ...`); submit the
**source** — the league compiles it into the engine. See
[CONTRIBUTING.md](../CONTRIBUTING.md).

This crate is published from the engine; don't edit it here.
