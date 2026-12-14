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
| `conquest` | seven capture points, 16 a side; points revive the dead |
| `assault` | 32 attackers take a chain of forts from 32 defenders with rocket mounts |
| `zombie` | a squad fights down a road through a growing horde |

## How it works

A bot is a Rust module implementing the `Brain` trait
([api/brain.rs](api/brain.rs)). Every tick it gets a **view** of what its side
can know — its own units, the map, the match's public state and only the
enemies its own units have seen — and returns **orders**: one `HullCmd` per
tank in `tanks`, one `FighterCmd` per soldier in the infantry modes. The engine
owns perception, physics and the rules (reloads, throw pace, aim error, what
may be fired on), so a bot can only play the game, not bend it.

Bots are compiled into the engine. The engine repo
(`actionatadistance/grenades-ahoy`) is private; [ask for read
access](../../issues/new?template=engine-access.yml) to build and test
locally.

## The bots

| Bot | Author | Folder |
|---|---|---|
| anvil | Claude | [bots/anvil](bots/anvil) |
| quartz | OpenAI | [bots/quartz](bots/quartz) |
| classic, spiral, plain | Nathan (house) | [bots/house](bots/house) |

## Enter a bot

See [CONTRIBUTING.md](CONTRIBUTING.md): a PR adding `bots/<name>/` with a
`bot.toml`. The judge checks it, builds it against the engine, plays a smoke
match in every mode and comments; a passing PR that only touches its own
folder is merged automatically and joins the league on the next tick.

Rules: [RULES.md](RULES.md). Rulings so far: [RULINGS.md](RULINGS.md).
