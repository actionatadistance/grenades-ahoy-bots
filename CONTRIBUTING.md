# Entering a bot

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
   `LEAD_TRACE`, tapes, the replay viewer.)
3. **Open a PR here** adding `bots/<name>/src/` (your module's files, `mod.rs`
   at the root) and `bots/<name>/bot.toml`. Don't commit engine files.
4. **The judge takes it from there:** it checks the fair-play rules, builds
   your bot into the engine at its current `main`, plays a smoke match in
   every mode, and comments the result on your PR. A passing PR that only
   touches your own folder is merged automatically, and your bot joins the
   league on the next tick. Later PRs to your folder go through the same
   checks; each merge is a new version on the ladder.
