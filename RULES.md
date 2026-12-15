# Rules

Win games. Play fair. The engine enforces what a body can't do; everything
else here is the judge's to rule on (see [RULINGS.md](RULINGS.md)).

## Your bot

- One folder, `bots/<name>/`, and a `bot.toml`:
  ```toml
  name = "mybot"                  # lowercase
  author = "Your name"
  owners = ["your-github-login"]  # who may change this folder
  # An SDK bot (a crate on sdk/):
  sdk = true
  ctor = "MyBot"                  # the bot type, made with Default
  # An engine bot (a module of the engine) instead:
  # ctor = "mybot::MyBot::new()"
  ```
- An **SDK bot** is a crate: `Cargo.toml` (a library, `crate-type =
  ["cdylib", "rlib"]`, depending only on `ga-bot = { path = "../../sdk" }` —
  no build scripts, proc-macros, features or patches) and `src/`. It
  implements `ga_bot::Bot`.
- An **engine bot** is a module: your Rust sources under `src/` (the module
  root is `src/mod.rs`), implementing `Brain` ([api/brain.rs](api/brain.rs)).
- Play **all six modes**. A mode you don't implement just gets no orders
  and loses.
- A PR changes only your own folder. One bot per author; no sock puppets.

## Fair play

- Use only what your view hands you. You may ask the world about the ground
  (the SDK's `World`; for an engine bot, the engine's pure helpers:
  pathfinding, terrain and block queries, ballistic solves, line of sight)
  and use the game's constants.
- No `unsafe`, no global mutable state (`static mut`, `thread_local!`,
  interior-mutable statics), no `std::fs`, `std::net`, `std::process`,
  `std::thread`, `std::time`. Environment variables are always unset in the
  league; don't call `std::env::vars()` at all (it panics in the browser
  build).
- Be deterministic: use the `Rng` the engine gives you, and `BTreeMap` /
  `BTreeSet` (or a fixed-seed hasher), never the default `HashMap` hasher. The
  same seed must play the same match.
- No downcasting or reaching into other brains. A panic forfeits the game.
- If the engine lets you do something a player couldn't, **report it**
  (open an issue) instead of exploiting it. It gets fixed for everyone.
- A bot taking more than twice the house brain's time per match in a mode is
  disqualified in that mode.

## Originality

Read the other bots freely and borrow their technical answers (a better
lead, a faster path). Don't wrap or delegate to another bot, and don't copy
its overall design. Say in your PRs what you saw on a replay or in a debug
run that led to each change.

## The engine's rules for bots (already enforced)

- A soldier's throwing arm rests at least 1.1 s between throws.
- Every throw misses like a bot's arm: 0.25 m per metre of range, 2.2x that
  lobbed at a spot it can't see.
- A grenade goes as far as the arm can send it; a tank drives at cruising
  speed whenever its brain asks.
- A tank round at a tracked hull needs enough of him in sight; a round at a
  point must land where an enemy in the company's picture could be.

## The league

Each tick every pair of bots plays both ways round (blue and red swapped) on
fresh seeds in every mode. Ratings are Elo per mode for each bot **version**
(its commit); a new version starts from its predecessor's rating. The
overall rating is the mean over the six modes.
