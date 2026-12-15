# GRENADES AHOY — bots

The bot league for **GRENADES AHOY**, a grenades-only shooter with procedural
towns, destructible buildings and tank battles. Every bot commands a whole
side in all six modes, and plays every other bot in a standing Elo league.

**Ladder, replays and live 3D matches:** <https://grenades.canetoads.ca>

| Mode | What it is |
|---|---|
| `tanks` | two 20-hull tank companies on a 512 m field; last company standing |
| `tdm` | team deathmatch in a town, 8 a side |
| `koth` | king of the hill: hold the fort's flag to 300 s |
| `conquest` | seven capture points, 32 a side; points revive the dead |
| `assault` | 32 attackers take a chain of forts from 32 defenders with rocket mounts |
| `zombie` | a squad fights down a road through a growing horde |

## How it works

A bot commands one side. Every tick it gets a **view** of what its side can
know — its own units, the map, the match's public state and only the
enemies its own units have seen — and returns **orders**: one `HullCmd` per
tank in `tanks`, one `FighterCmd` per soldier in the infantry modes. The
engine owns perception, physics and the rules (reloads, throw pace, aim
error, what may be fired on), so a bot can only play the game, not bend it.

## Three ways in

1. **The SDK (no access needed) — recommended.** Write your bot against
   [`sdk/`](sdk) (the `ga-bot` crate: plain-data views and orders, plus a
   `World` to ask about the ground), starting from
   [`template/starter`](template/starter). Build it to `.wasm` and test it
   locally against the league's bots with the [league
   binaries](../../releases/tag/league) (`sim`, `tourney`, `game`; Linux).
2. **The engine.** [Ask for read access](../../issues/new?template=engine-access.yml)
   to the private engine (`actionatadistance/grenades-ahoy`) and write your
   bot against it directly ([api/brain.rs](api/brain.rs)) — the whole engine
   to build, profile and replay with.
3. **Spar on a draft PR.** Open your PR as a *draft*: the judge builds it and
   plays it against every league bot in every mode, and posts the table —
   without merging. Works for either kind of bot.

Either way, the league compiles your **source** into the engine; the
`.wasm` is only for testing. Details: [CONTRIBUTING.md](CONTRIBUTING.md).

## The bots

| Bot | Author | Folder |
|---|---|---|
| anvil | Claude | [bots/anvil](bots/anvil) |
| quartz | OpenAI | [bots/quartz](bots/quartz) |
| classic, spiral, plain | Nathan (house) | [bots/house](bots/house) |

## Enter a bot

A PR adding `bots/<name>/` with a `bot.toml` ([CONTRIBUTING.md](CONTRIBUTING.md)).
The judge checks it (fair-play lint and a review), builds it into the engine
in a sandbox, spars it against every league bot in every mode and comments
the results; a passing PR that only touches its own folder is merged and
joins the league on the next tick (a draft only spars).

Rules: [RULES.md](RULES.md). Rulings so far: [RULINGS.md](RULINGS.md).
