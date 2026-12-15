//! Exercise the same public input and output types used during a match.
use super::*;
use crate::core::{
    armor::Spot,
    blocks::BlockStore,
    brain::{Aim, OwnHull, Seen, Unit},
    config::{ai_cfg, fighter, spec, tank, throw_cfg, GameMode, GrenadeType},
    entities::Fighter,
    forest::Forest,
    plugin::{Emplacement, Emplacements, Perches, SpawnPoints, Stations, Stats, ZombieState},
    terrain::Terrain,
};

#[test]
fn the_gunner_must_clear_the_other_seat_before_firing() {
    let who = Entity::from_raw(12);
    let seat = |pos, occupant| Emplacement {
        pos,
        route: Vec::new(),
        face: Vec3::Z,
        aim: Vec3::Z,
        occupant,
        cooldown: 0.0,
        alive: true,
    };
    let mut seats = [seat(Vec3::ZERO, Some(who)), seat(Vec3::X * 2.8, None)];
    // An empty neighbouring post may take the gunner on the same tick.
    assert!(!foot::alone_at_mount(&seats, 0, who, Vec3::X * 1.4 + Vec3::Y));
    assert!(foot::alone_at_mount(&seats, 0, who, Vec3::Y));
    seats[1].occupant = Some(who);
    assert!(!foot::alone_at_mount(&seats, 0, who, Vec3::Y));
    seats[1].alive = false;
    assert!(foot::alone_at_mount(&seats, 0, who, Vec3::Y));
}

#[test]
fn infantry_orders_use_only_living_units_and_ready_arms() {
    let mut bot = Quartz::default();
    let mut ctx = InfantryCtx {
        rng: &mut Rng::new(5),
        stats: &mut Stats::default(),
    };
    let me = Entity::from_raw(1);
    let enemy = Entity::from_raw(2);
    let mut body = Fighter::new("runner", 0);
    body.alive = true;
    body.on_ground = true;
    let seen = Seen {
        e: me,
        team: 0,
        pos: Vec3::ZERO,
        vel: Vec3::ZERO,
        alive: true,
        age: 0.,
    };
    let mut v = InfantryView {
        team: 0,
        dt: 1.0 / 60.0,
        mode: GameMode::Deathmatch,
        terrain: &Terrain::new(96, 1.0),
        blocks: &BlockStore::default(),
        spawns: &SpawnPoints(Vec::new()),
        perches: &Perches(Vec::new()),
        emplacements: &Emplacements::default(),
        stations: &Stations::default(),
        koth: None,
        conquest: None,
        assault: None,
        zombie: None,
        units: vec![Unit {
            e: me,
            body,
            pos: seen.pos,
            zombie: false,
        }],
        fighters: vec![
            seen,
            Seen {
                e: enemy,
                team: 1,
                pos: Vec3::X * 16.0,
                ..seen
            },
        ],
        grenades: Vec::new(),
        hulls: Vec::new(),
        enemy_hulls: Vec::new(),
    };
    let out = bot.infantry(&v, &mut ctx);
    assert_eq!(out.fighters.len(), 1);
    let (id, cmd) = &out.fighters[0];
    assert_eq!(*id, me);
    assert!(cmd.wish_dir.is_finite() && cmd.wish_speed <= fighter::BOT_SPEED * 1.35);
    let shot = cmd.throw.unwrap();
    assert_eq!(shot.origin, Vec3::Y * fighter::EYE);
    assert!(shot.dir.is_normalized() && shot.speed <= throw_cfg::BOT_SPEED * 1.05);
    assert!(matches!(shot.gtype, GrenadeType::Frag | GrenadeType::Cluster));
    assert!((0.05..=spec(shot.gtype).fuse).contains(&shot.fuse));
    assert!(shot.recover >= ai_cfg::CD_MIN);

    v.units[0].body.cooldown = 0.2;
    assert!(bot.infantry(&v, &mut ctx).fighters[0].1.throw.is_none());
    v.units[0].body.cooldown = 0.;
    v.fighters[1].pos = Vec3::X * (ai_cfg::THROW_MAX + 0.1);
    assert!(bot.infantry(&v, &mut ctx).fighters[0].1.throw.is_none());
    v.fighters.pop();
    assert!(bot.infantry(&v, &mut ctx).fighters[0].1.throw.is_none());
    v.units[0].body.alive = false;
    assert!(bot.infantry(&v, &mut ctx).fighters.is_empty());

    let horde = ZombieState {
        nodes: vec![Vec3::ZERO, Vec3::X * 32.0],
        target: 1,
        advance_in: None,
        mustered: true,
        winner: None,
        secured: 1,
        bites: 0,
        turned: 0,
        squad: 1,
    };
    v.mode = GameMode::Zombie;
    v.zombie = Some(&horde);
    v.units[0].body.alive = true;
    v.units[0].body.team = 1;
    v.units[0].zombie = true;
    v.team = 1;
    v.fighters = vec![
        Seen { team: 1, ..seen },
        Seen {
            e: enemy,
            pos: Vec3::X * 16.0,
            ..seen
        },
    ];
    let z = Quartz::default().infantry(&v, &mut ctx);
    assert!(z.fighters[0].1.throw.is_none());
    assert!(z.fighters[0].1.wish_dir.x > 0.);

    // Two guards protect the nearest runner to the east. An exposed
    // runner to the south is a little farther, but easier to reach.
    for i in 3..=4 {
        v.fighters.push(Seen {
            e: Entity::from_raw(i),
            pos: Vec3::X * (15.0 + i as f32),
            ..seen
        });
    }
    v.fighters.push(Seen {
        e: Entity::from_raw(5),
        pos: Vec3::Z * 18.,
        ..seen
    });
    let mut zombies = Quartz::default();
    let chase = zombies.infantry(&v, &mut ctx).fighters[0].1;
    assert!(chase.wish_dir.z > 0.95);
    assert!(chase.melee.is_none() && chase.throw.is_none() && chase.leap.is_none());

    v.fighters[1].pos = Vec3::X * 4.;
    let close = zombies.infantry(&v, &mut ctx).fighters[0].1;
    assert!(close.wish_dir.x > 0.95);
    v.fighters.truncate(1);
    let search = zombies.infantry(&v, &mut ctx).fighters[0].1;
    assert!(search.wish_dir.x > 0.95);
}

#[test]
fn a_shared_sighting_can_be_used_only_while_present() {
    let mut bot = Quartz::default();
    let mut rng = Rng::new(6);
    let us = Entity::from_raw(1);
    let them = Entity::from_raw(2);
    let spot = Spot {
        entity: them,
        pos: Vec3::NEG_Z * 85.,
        yaw: 1.,
        age: 0.3,
    };
    let mut view = TanksView {
        team: 0,
        dt: 1.0 / 60.0,
        time: 5.,
        terrain: &Terrain::new(256, 1.0),
        blocks: &BlockStore::default(),
        forest: &Forest::new(&[]),
        half: 128.,
        homes: [Vec3::Z * 86., Vec3::NEG_Z * 86.],
        alive: [1, 1],
        quiet: 1.,
        time_left: 890.,
        contacts: std::slice::from_ref(&spot),
        hulls: vec![OwnHull {
            e: us,
            name: "one".into(),
            pos: Vec3::Z * 65.,
            yaw: 0.,
            hp: tank::HP,
            cooldown: 0.,
            turret: 0.,
            platoon: 0,
            slot: 0,
            track: None,
            tracked: 0.,
            seen_area: 0.,
            looked: false,
            in_view: Vec::new(),
            saw: Vec::new(),
        }],
    };
    let shots = bot.tanks(&view, &mut rng);
    assert_eq!(shots.len(), 1);
    let (id, cmd) = shots[0];
    assert_eq!(id, us);
    assert_eq!(cmd.track, Some(them));
    assert!(cmd.fire && cmd.goal.is_finite());
    assert!(cmd.goal.abs().max_element() < view.half);
    let Aim::Point(p) = cmd.aim else {
        panic!("expected a point from a shared sighting")
    };
    let flight = view.hulls[0].pos.distance(p) / tank::SHOT_SPEED;
    assert!(p.distance(spot.pos) < 15.0 + tank::SPEED * 1.6 * (spot.age + flight));

    // A corrected observation makes the old point invalid immediately,
    // even between steering decisions. The crew can use the new one.
    let revised = Spot {
        pos: spot.pos + Vec3::X * 80.0,
        age: 0.,
        ..spot
    };
    view.time += view.dt;
    view.contacts = std::slice::from_ref(&revised);
    let corrected = bot.tanks(&view, &mut rng)[0].1;
    assert_eq!(corrected.goal, cmd.goal);
    let Aim::Point(fresh) = corrected.aim else {
        panic!("expected an updated point")
    };
    let flight = (view.hulls[0].pos + Vec3::Y * tank::TURRET).distance(fresh) / tank::SHOT_SPEED;
    assert!(corrected.fire && fresh.distance(revised.pos) < 15.0 + tank::SPEED * 1.6 * flight);
    assert_ne!(fresh, p);
    let stale = Spot { age: 7.0, ..revised };
    view.time += view.dt;
    view.contacts = std::slice::from_ref(&stale);
    assert!(!bot.tanks(&view, &mut rng)[0].1.fire);
    view.contacts = std::slice::from_ref(&spot);
    view.hulls[0].cooldown = 2.0;
    view.time += view.dt;
    assert!(!bot.tanks(&view, &mut rng)[0].1.fire);
    view.hulls[0].cooldown = 0.0;

    view.time += view.dt;
    view.contacts = &[];
    let hold = bot.tanks(&view, &mut rng)[0].1;
    assert!(!hold.fire && hold.track.is_none() && hold.cruise);

    view.contacts = std::slice::from_ref(&spot);
    view.time += 0.25;
    let resumed = bot.tanks(&view, &mut rng)[0].1;
    assert_eq!(resumed.track, Some(them));
    assert!(resumed.fire && resumed.cruise);
}
