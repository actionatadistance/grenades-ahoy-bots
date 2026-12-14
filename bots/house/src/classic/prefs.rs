//! Per-side, per-mode AI strategy preferences — the adversarial tuning
//! surface.
//!
//! Everything here is STRATEGY: how a side fights, spreads, uses the
//! map, and shapes its objective play. Capability constants that keep
//! the fight fair (aim error, sight range, throw physics, think rates,
//! fear response) live in `config::ai_cfg` and are NOT tunable per side.
//!
//! # The adversarial contract
//!
//! Two tuning agents iterate on assault mode against each other:
//!
//! - The ATTACK agent owns `ASSAULT_ATTACK` and nothing else.
//! - The DEFENSE agent owns `ASSAULT_DEFENSE` and nothing else.
//! - `BASELINE` and all game code are the referee's (off limits to both).
//! - Verdicts come from `cargo run --bin sim <seed> 480 18 assault`
//!   across seeds {7, 42, 99} — captures, kills, rockets, and the
//!   timeline table are the replay record.
//!
//! Keep values sane: these are preferences, not cheats. If a value only
//! works by breaking the simulation (spacing 0, lob_range 1000), the
//! referee reverts it.

use crate::core::config::GameMode;

#[derive(Clone, Copy, Debug)]
pub struct AiPrefs {
    /// Preferred engagement band (m): hold between these distances.
    pub pref_min: f32,
    pub pref_max: f32,
    /// Without line of sight, still lob blind inside this range (m).
    pub lob_range: f32,
    /// Chance a throw is a cluster grenade instead of a frag.
    pub cluster_chance: f32,
    /// Chance to use a high mortar arc even with line of sight.
    pub high_arc_chance: f32,
    /// While cooldown exceeds this, retreat to cover instead of dueling.
    pub hide_after_throw: f32,
    /// Chance per think to fight ON the objective instead of for position.
    pub push_when_ready: f32,
    /// Keep at least this far from teammates (one grenade, one victim).
    pub spacing: f32,
    /// Max steering weight of the spread-out impulse.
    pub spacing_push: f32,
    /// Chance per idle think to climb to a rooftop vantage.
    pub perch_chance: f32,
    /// Chance per think for a defender to head for an unmanned rocket
    /// mount (attack side never mans defender mounts; value unused).
    pub man_mount_chance: f32,
    /// Assault attack: fraction of objective picks that press the flag
    /// directly; the rest form a flanking envelope.
    pub direct_ratio: f32,
    /// Assault attack: lateral half-width of the flanking envelope (m).
    pub flank_spread: f32,
    /// Assault attack: envelope depth relative to the flag along the
    /// approach axis (m; negative = past the flag).
    pub approach_min: f32,
    pub approach_max: f32,
    /// Assault defense: how far in front of the flag the line holds (m).
    pub hold_min: f32,
    pub hold_max: f32,
    /// Assault defense: lateral half-width of the holding line (m).
    pub hold_spread: f32,
    /// Objective focus: an enemy who is farther from my objective than I
    /// am is "behind the push" — only engage them within this range
    /// (self-defense); beyond it, keep moving on the objective instead
    /// of turning back to chase. 100 = chase anyone (old behavior).
    pub chase_behind_range: f32,
}

/// The referee's baseline: every mode and side starts here.
pub const BASELINE: AiPrefs = AiPrefs {
    pref_min: 11.0,
    pref_max: 22.0,
    lob_range: 30.0,
    cluster_chance: 0.12,
    high_arc_chance: 0.3,
    hide_after_throw: 0.5,
    push_when_ready: 0.4,
    spacing: 7.0,
    spacing_push: 0.75,
    perch_chance: 0.05,
    man_mount_chance: 0.15,
    direct_ratio: 0.45,
    flank_spread: 20.0,
    approach_min: -4.0,
    approach_max: 12.0,
    hold_min: 8.0,
    hold_max: 24.0,
    hold_spread: 11.0,
    chase_behind_range: 100.0,
};

// ====================================================================
// ADVERSARIAL TUNING SURFACE — attack agent edits ASSAULT_ATTACK only,
// defense agent edits ASSAULT_DEFENSE only.
// ====================================================================

pub const ASSAULT_ATTACK: AiPrefs = AiPrefs {
    // Aggression package: attackers must OUT-KILL the defender respawn
    // waves, not trade evenly from a polite envelope. Fight close (a
    // shorter throw is a surer kill), spend less time hiding between
    // throws, and wrap the envelope past the flag so respawning
    // defenders walk into the line instead of reinforcing behind it.
    pref_min: 8.0,
    pref_max: 16.0,
    hide_after_throw: 0.3,
    direct_ratio: 0.15,
    flank_spread: 38.0,
    approach_min: -12.0,
    approach_max: 4.0,
    push_when_ready: 0.8,
    chase_behind_range: 16.0,
    ..BASELINE
};

pub const ASSAULT_DEFENSE: AiPrefs = AiPrefs {
    // Reserve holds a wider, deeper band across the fort frontage (4-22m
    // out, ±26m lateral) rather than knotting on the flag — so the
    // defenders cover the buildings and approaches instead of clumping
    // into one grenade magnet, without spreading so thin they abandon
    // the guns.
    hold_min: 4.0,
    hold_max: 22.0,
    hold_spread: 26.0,
    man_mount_chance: 0.4,
    cluster_chance: 0.25,
    ..BASELINE
};

/// Zombie-mode survivors: a tight squad (the node is only secured with
/// everyone inside its radius — summed separation at 7m pushed the ring
/// back out of it), throwing close.
pub const SURVIVORS: AiPrefs = AiPrefs {
    spacing: 2.0,
    // The roofs are the horde's: a man up there is out of the squad.
    perch_chance: 0.0,
    pref_min: 8.0,
    pref_max: 18.0,
    ..BASELINE
};

/// The horde: packs loosely, never throws (the executor skips combat).
pub const HORDE: AiPrefs = AiPrefs {
    spacing: 1.2,
    ..BASELINE
};

pub fn prefs(mode: GameMode, team: u8) -> &'static AiPrefs {
    match (mode, team) {
        (GameMode::Zombie, 0) => &SURVIVORS,
        (GameMode::Zombie, _) => &HORDE,
        (GameMode::Assault, 0) => &ASSAULT_ATTACK,
        (GameMode::Assault, _) => &ASSAULT_DEFENSE,
        _ => &BASELINE,
    }
}
