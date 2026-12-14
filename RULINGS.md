# Judge's rulings

Bot handicaps that lived inside the old AI became optional behind the
brain boundary; where one is a capability (a bot's body, not its
strategy) the engine enforces it for every brain. Brains keep strategy.

| # | Date | Matter | Ruling | Commit |
|---|---|---|---|---|
| 1 | 2026-12-11 | Throw pace (quartz threw every 0.55s, the player's rate) | Engine: a bot's arm rests at least `ai_cfg::CD_MIN` 1.1s. Round 2 void. | e34a8ab |
| 2 | 2026-12-11 | Aim error (quartz threw dead true) | Engine: every brain throw misses by `AIM_ERR` x range (x`BLIND_ERR_MUL` blind). Round 3 void. | 344ee27 |
| 3 | 2026-12-12 | anvil's report, item 1: no aim error | Already remedied by ruling 2 (in force from round 4; quartz's exact arcs get the engine's miss). Dismissed. | — |
| 4 | 2026-12-12 | anvil's report, item 2: 78m throws | OVERRULED by the repo manager: a grenade goes as far as the arm can send it (the engine's speed cap is the only reach). Was: upheld — Engine: no brain throw aimed past `ai_cfg::THROW_MAX` 44m (+2m for a cooked throw's arc). Classic unchanged within noise. | d1ae1fe |
| 5 | 2026-12-12 | anvil's report, item 3: deciding every tick | Dismissed. How often a brain thinks is its own business; what a decision can do is capped by the engine (throw pace, reach, miss). | — |
| 6 | 2026-12-12 | anvil's report, item 4: tanks `cruise` mid-fight | OVERRULED by the repo manager: a tank needn't slow down because there's combat; `cruise` is the brain's call. Was: upheld — Engine: cruising speed (1.6x) only while the company's picture holds no enemy. | d1ae1fe |

Rounds 4-9 stand: they ran under rulings 1-2, and items 2 and 4 were
not rules until now (the brain API documented `cruise` but didn't gate
it; `THROW_MAX` was only the house AI's own limit).

Rulings 4 and 6 were reverted the same day (round 10, played under them,
is void). Standing principle from the manager: the engine limits what a
body physically can't do; it doesn't impose the house AI's choices.
