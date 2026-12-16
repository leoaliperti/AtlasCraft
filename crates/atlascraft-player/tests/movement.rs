//! Behaviour of the character on small maps built with the editing commands.

use atlascraft_core::{Command, Document, Mode as Paint, Shape, Solid, Stroke, Terrain};
use atlascraft_player::{Body, Collider, HEIGHT, Input, Mode, Player, Sea, Surface};
use glam::Vec3;

/// A strip of land 1 m cells wide, from x = 0, whose height is `profile(x)` for z in -8..=8.
fn strip(length: i32, profile: impl Fn(f32) -> f32) -> Document {
    let mut map = Document::default();
    for x in 0..=length {
        let x = f64::from(x);
        let stroke = Stroke {
            mode: Paint::Flatten,
            radius: 0.25,
            hardness: 1.0,
            shape: Shape::Square,
            strength: 1.0,
            points: vec![[x, -8.0], [x, 8.0]],
            height: Some(profile(x as f32)),
            continues: false,
        };
        assert!(map.execute(&Command::Stroke(stroke)).is_ok());
    }
    map
}

/// Looking along +X, towards the far end of a strip.
const EAST: f32 = 3.0 * std::f32::consts::FRAC_PI_2;

const AHEAD: Input = Input {
    forward: 1.0,
    right: 0.0,
    up: false,
    down: false,
    run: false,
    jump_presses: 0,
};

fn run(
    player: &mut Player,
    world: &(impl Collider + ?Sized),
    input: Input,
    seconds: f64,
    fps: f64,
) {
    for _ in 0..(seconds * fps).round() as u32 {
        player.update(world, &input, 1.0 / fps);
    }
}

fn start(terrain: &Terrain, x: f32) -> ([&dyn Collider; 2], Player) {
    static SEA: Sea = Sea;
    let world: [&dyn Collider; 2] = [terrain, &SEA];
    let player = Player::spawn(&world, x, 0.0, EAST);
    (world, player)
}

#[test]
fn walking_follows_gentle_ground_but_not_cliffs_or_steep_slopes() {
    let hill = strip(20, |x| 2.0 + (x - 5.0).clamp(0.0, 6.0) * 0.6);
    let (world, mut player) = start(hill.terrain(), 2.0);
    run(&mut player, &world, AHEAD, 3.0, 60.0);
    assert!(player.feet().x > 13.0, "{}", player.feet());
    assert!((player.feet().y - 5.6).abs() < 0.01, "{}", player.feet());
    assert!(player.is_grounded());

    for wall in [
        strip(20, |x| if x < 10.0 { 2.0 } else { 8.0 }),
        strip(20, |x| 2.0 + (x - 9.0).max(0.0) * 2.0),
    ] {
        let (world, mut player) = start(wall.terrain(), 3.0);
        run(&mut player, &world, AHEAD, 3.0, 60.0);
        assert!(
            player.feet().x < 10.0 && player.feet().y < 2.5,
            "{}",
            player.feet()
        );
        // Jumping at it does not get up either.
        run(&mut player, &world, Input { up: true, ..AHEAD }, 3.0, 60.0);
        assert!(player.feet().y < 3.5, "{}", player.feet());
    }
}

#[test]
fn a_steep_slope_cannot_be_stood_on() {
    let slope = strip(20, |x| 2.0 + (x - 5.0).clamp(0.0, 6.0) * 2.0);
    let (world, mut player) = start(slope.terrain(), 8.0);
    run(&mut player, &world, Input::default(), 3.0, 60.0);
    assert!(player.is_grounded());
    assert!(
        player.feet().x < 5.2 && player.feet().y < 2.1,
        "{}",
        player.feet()
    );
}

#[test]
fn a_jump_rises_and_lands_again_and_the_frame_rate_changes_nothing() {
    let flat = strip(30, |_| 3.0);
    let mut results = Vec::new();
    for fps in [20.0, 60.0, 240.0] {
        let (world, mut player) = start(flat.terrain(), 2.0);
        let tap = Input {
            jump_presses: 1,
            ..AHEAD
        };
        player.update(&world, &tap, 1.0 / fps);
        let mut top = 3.0_f32;
        for _ in 1..(2.0 * fps) as u32 {
            player.update(&world, &AHEAD, 1.0 / fps);
            top = top.max(player.feet().y);
        }
        assert!(top > 3.9 && top < 4.5, "{top}");
        assert!(player.is_grounded() && (player.feet().y - 3.0).abs() < 0.01);
        results.push(player.feet());
    }
    for other in &results[1..] {
        assert!(results[0].distance(*other) < 0.1, "{results:?}");
    }
}

#[test]
fn leaving_the_land_ends_on_the_surface_of_the_sea() {
    let island = strip(10, |x| if x < 8.0 { 30.0 } else { -20.0 });
    let (world, mut player) = start(island.terrain(), 2.0);
    run(&mut player, &world, AHEAD, 8.0, 60.0);
    assert!(player.feet().x > 12.0, "{}", player.feet());
    assert!(
        player.is_grounded() && player.feet().y == 0.0,
        "{}",
        player.feet()
    );
}

#[test]
fn two_quick_presses_fly_and_flying_stays_above_the_ground() {
    let hill = strip(30, |x| if x < 15.0 { 2.0 } else { 9.0 });
    let (world, mut player) = start(hill.terrain(), 2.0);
    let press = Input {
        jump_presses: 1,
        ..Input::default()
    };
    player.update(&world, &press, 0.1);
    player.update(&world, &press, 0.1);
    assert_eq!(player.mode(), Mode::Fly);

    // Descending stops at the ground, and the cliff is not flown through.
    let descend = Input {
        down: true,
        ..AHEAD
    };
    run(&mut player, &world, descend, 3.0, 60.0);
    assert!(
        player.feet().x < 15.0 && (player.feet().y - 2.0).abs() < 0.01,
        "{}",
        player.feet()
    );
    // Climbing first gets over it, and without gravity the height is kept.
    run(
        &mut player,
        &world,
        Input {
            up: true,
            ..Input::default()
        },
        1.0,
        60.0,
    );
    run(&mut player, &world, AHEAD, 1.0, 60.0);
    assert!(
        player.feet().x > 16.0 && player.feet().y > 13.0,
        "{}",
        player.feet()
    );

    // Slow presses do not switch back; quick ones do, and the character falls.
    player.update(&world, &press, 0.1);
    run(&mut player, &world, Input::default(), 1.0, 60.0);
    player.update(&world, &press, 0.1);
    assert_eq!(player.mode(), Mode::Fly);
    player.update(&world, &press, 0.1);
    assert_eq!(player.mode(), Mode::Walk);
    run(&mut player, &world, Input::default(), 2.0, 60.0);
    assert!(
        player.is_grounded() && (player.feet().y - 9.0).abs() < 0.01,
        "{}",
        player.feet()
    );
}

/// A slab in the air, as a placed object or the roof of a cave would be.
struct Slab {
    from_x: f32,
    bottom: f32,
    top: f32,
}

impl Collider for Slab {
    fn floor(&self, x: f32, _: f32, max_y: f32) -> Option<Surface> {
        (x >= self.from_x && self.top <= max_y).then_some(Surface {
            height: self.top,
            normal: Vec3::Y,
        })
    }

    fn ceiling(&self, x: f32, _: f32, min_y: f32) -> Option<f32> {
        (x >= self.from_x && self.bottom >= min_y).then_some(self.bottom)
    }

    fn blocks(&self, body: &Body) -> bool {
        body.feet.x + body.radius >= self.from_x
            && self.top > body.feet.y + body.step
            && self.bottom < body.feet.y + body.height
    }
}

#[test]
fn other_colliders_can_be_walked_under_and_bumped_into() {
    let flat = strip(20, |_| 1.0);
    // High enough to pass under, then too low.
    for (bottom, passes) in [(1.0 + HEIGHT + 0.5, true), (2.0, false)] {
        let slab = Slab {
            from_x: 8.0,
            bottom,
            top: bottom + 1.0,
        };
        let world: [&dyn Collider; 2] = [flat.terrain(), &slab];
        let mut player = Player::spawn(&[flat.terrain()], 2.0, 0.0, EAST);
        run(&mut player, &world, AHEAD, 3.0, 60.0);
        assert_eq!(player.feet().x > 9.0, passes, "{}", player.feet());
        assert!((player.feet().y - 1.0).abs() < 0.01, "{}", player.feet());
    }
}

#[test]
fn placed_objects_are_bumped_into_and_stood_on() {
    let flat = strip(20, |_| 1.0);
    let solids = [Solid {
        polygon: vec![[8.0, -4.0], [12.0, -4.0], [12.0, 4.0], [8.0, 4.0]],
        bottom: 1.0,
        top: 4.0,
    }];
    let world: [&dyn Collider; 2] = [flat.terrain(), &solids];
    let mut player = Player::spawn(&world[..1], 2.0, 0.0, EAST);
    run(&mut player, &world, AHEAD, 3.0, 60.0);
    assert!(
        player.feet().x < 8.0 && player.feet().x > 7.0,
        "{}",
        player.feet()
    );
    let on_top = Player::spawn(&world, 10.0, 0.0, EAST);
    assert_eq!(on_top.feet().y, 4.0);
}

#[test]
fn a_bridge_is_walked_over_instead_of_falling_in_the_river() {
    let mut map = Document::default();
    let ground = Stroke {
        mode: Paint::Flatten,
        radius: 60.0,
        hardness: 1.0,
        shape: Shape::Square,
        strength: 1.0,
        points: vec![[0.0, 0.0]],
        height: Some(4.0),
        continues: false,
    };
    assert!(map.execute(&Command::Stroke(ground)).is_ok());
    let river = Command::RiverAdd {
        points: vec![[0.0, -40.0], [0.0, 40.0]],
        width: 16.0,
        depth: 3.0,
    };
    assert!(map.execute(&river).is_ok());
    let road = serde_json::from_value(serde_json::json!(
        {"type": "road_draw", "points": [[-50.0, 0.0], [50.0, 0.0]]}
    ));
    assert!(road.is_ok_and(|road| map.execute(&road).is_ok()));
    let solids = map.solids();
    let solids = solids.as_slice();
    static SEA: Sea = Sea;
    let world: [&dyn Collider; 3] = [map.terrain(), &SEA, &solids];
    let mut player = Player::spawn(&world, -30.0, 0.0, EAST);
    let mut lowest = f32::MAX;
    for _ in 0..600 {
        player.update(&world, &AHEAD, 1.0 / 60.0);
        lowest = lowest.min(player.feet().y);
    }
    assert!(player.feet().x > 8.0, "{}", player.feet());
    assert!(lowest > 3.5, "fell to {lowest}");
}
