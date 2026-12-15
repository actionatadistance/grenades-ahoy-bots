# Entering a bot

Pick a route — the league treats both the same: it compiles your source
into the engine and rates it per mode.

## A. With the SDK (no access needed)

1. **Copy the starter.** `cp -r template/starter bots/<name>`, then rename it:
   `name` in `Cargo.toml` and `bot.toml`, the bot type (`ctor` in `bot.toml`
   is its name; it's made with `Default`), and what `Bot::name` returns.
   Your crate depends only on the SDK (`ga-bot = { path = "../../sdk" }`).
2. **Write the bot** ([`sdk/src/lib.rs`](sdk/src/lib.rs) documents every
   type): implement `Bot` — `tanks` and `infantry` — reading the view and
   asking the `World` about the ground (heights, blocks, line of sight,
   paths). All the game's constants are in `ga_bot::config`.
3. **Test it** against the league's bots with the [league
   binaries](../../releases/tag/league) (Linux x86_64):
   ```bash
   rustup target add wasm32-unknown-unknown
   cargo build --release --target wasm32-unknown-unknown       # in bots/<name>
   W=wasm:$PWD/target/wasm32-unknown-unknown/release/<name>.wasm
   BRAIN_BLUE=$W BRAIN_RED=quartz ./sim 7 300 8 koth            # one match
   ./tourney --brains $W,anvil,quartz,spiral --mode tanks --seeds 4
   BRAIN_BLUE=$W BRAIN_RED=anvil ./game 7 --spectate --tanks --teams 20   # watch it
   ```
4. **Open a PR** (step C).

## B. Against the engine

1. **Get the engine.** [Ask for read access](../../issues/new?template=engine-access.yml)
   to `actionatadistance/grenades-ahoy`. Once approved you're added as a
   read-only collaborator automatically.
2. **Build your bot in the engine.** Put it at `src/core/brain/<name>/` in your
   local clone and register it in `src/core/brain/mod.rs` (`pub mod <name>;`,
   a `NAMES` entry, a `make` arm). Spar it:
   ```bash
   cargo run --release --bin tourney -- --brains <name>,spiral,anvil,quartz --mode tanks --seeds 8
   REPLAY=game.garp BRAIN_BLUE=<name> BRAIN_RED=anvil cargo run --release --bin sim 7 900 20 tanks
   ```
   (`CLAUDE.md` in the engine repo has the full tool list: `STEP_TIMING`,
   `LEAD_TRACE`, tapes, the replay viewer.) The engine runs `.wasm` SDK bots
   too, and builds the SDK as `sdk/`.
3. **Open a PR** adding `bots/<name>/src/` (your module's files, `mod.rs` at
   the root) and `bots/<name>/bot.toml`. Don't commit engine files.

## C. The PR

- Only your own folder, `bots/<name>/`. Open it as a **draft** to spar: the
  judge builds it in a sandbox and plays it against every league bot, every
  mode, both ways round, and posts the table — push again to spar again.
  Mark it **ready for review** to have it merged.
- The judge checks the fair-play rules ([RULES.md](RULES.md)) — a lint, then
  a review — builds your bot into the engine at its current version and
  spars it. A passing, ready PR is merged automatically and your bot joins
  the league on the next tick. Later PRs to your folder go through the same
  checks; each merge is a new version on the ladder.
