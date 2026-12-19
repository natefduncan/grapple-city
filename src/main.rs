//! Grapple City: a low-fi prototype of swinging through a city with a grappling hook.
//!
//! Controls:
//!   Mouse        look around (click the window to capture the mouse, Esc to release)
//!   Arrow keys   look around (works even where the mouse can't be captured)
//!   F11          toggle fullscreen
//!   Left mouse   fire the grappling hook at the crosshair; hold to stay attached, release to let go
//!   Right mouse  reel the rope in while attached
//!   W A S D      run on the ground, steer in the air, pump your swing while attached
//!   Shift        sprint on the ground
//!   Space        jump; on a wall, wall jump
//!   (wall run)   in the air, move fast along a wall while holding a direction
//!   R            respawn
//!
//! Controllers (PS4 DualShock and others) work too; see pad.rs for the layout.
//!
//! Destruction: crash into buildings, cars or people too fast and you lose limbs, or die
//! (see injury.rs). Hit people hard or often enough and they come apart; ram cars and
//! they lose parts, then break up (see debris.rs).
//!
//! Multiplayer: other copies of the game on the same network show up automatically
//! (see net.rs). GRAPPLE_PEERS=ip,... adds peers by address; GRAPPLE_OFFLINE=1 plays alone.

use bevy::{
    asset::RenderAssetUsages,
    input::mouse::AccumulatedMouseMotion,
    mesh::Indices,
    prelude::*,
    camera::RenderTarget,
    render::{render_resource::{PrimitiveTopology, TextureFormat, WgpuFeatures}, settings::WgpuSettings, RenderPlugin},
    window::{CursorGrabMode, CursorOptions, Monitor, PrimaryWindow, WindowMode},
};
use rand::{rngs::StdRng, Rng, SeedableRng};

mod debris;
mod injury;
mod net;
mod pad;
mod pedestrians;
mod sky;
mod streets;
mod traffic;
mod wallrun;

// ---------- tuning ----------
const GRAVITY: f32 = 28.0;
const PLAYER_RADIUS: f32 = 0.9; // collision sphere, centred on the torso
const RUN_SPEED: f32 = 10.0;
const SPRINT_SPEED: f32 = 18.0;
const JUMP_SPEED: f32 = 11.0;
const AIR_CONTROL: f32 = 10.0;
const SWING_PUMP: f32 = 22.0;
const REEL_SPEED: f32 = 18.0;
const MIN_ROPE: f32 = 3.0;
const HOOK_RANGE: f32 = 140.0;
const HOOK_SPEED: f32 = 260.0;
const GROUND_YANK: f32 = 14.0;
const AUTO_REEL_SPEED: f32 = 30.0;
const GROUND_CLEARANCE: f32 = 3.0;
const RELEASE_BOOST: f32 = 4.0;
const MAX_SPEED: f32 = 85.0;
const AIR_DRAG: f32 = 0.05;
const MOUSE_SENS: f32 = 0.0025;
const KEY_LOOK_SPEED: f32 = 2.2; // rad/s for arrow keys
const PAD_LOOK_SPEED: f32 = 3.0; // rad/s at full right-stick tilt
const EDGE_ZONE: f32 = 0.04; // fraction of the window at each edge that keeps turning the camera
const EDGE_LOOK_SPEED: f32 = 2.5; // rad/s when the cursor is pinned at an edge
/// On software renderers (e.g. WSL) the 3D scene is drawn at this height and stretched
/// to fill the window, so fullscreen costs the same as a 720p window. Real GPUs render
/// at full resolution.
const SOFTWARE_RENDER_HEIGHT: u32 = 720;
const SUBSTEP: f32 = 1.0 / 240.0;

// ---------- city layout ----------
const BLOCKS: i32 = 14; // blocks per side
const BLOCK_SIZE: f32 = 46.0; // lot + street
const STREET: f32 = 16.0;
const SPAWN: Vec3 = Vec3::new(8.0, 1.0, 8.0);

fn main() {
    App::new()
        .insert_resource(ClearColor(Color::srgb(0.62, 0.72, 0.82)))
        .insert_resource(GlobalAmbientLight {
            brightness: 400.0,
            ..default()
        })
        .add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: "Grapple City (prototype)".into(),
                        resolution: (1280, 720).into(),
                        ..default()
                    }),
                    ..default()
                })
                .set(RenderPlugin {
                    // Software Vulkan (lavapipe, used under WSL) advertises this
                    // feature but fails to create a device with it. We don't need it.
                    render_creation: WgpuSettings {
                        power_preference: bevy::render::settings::PowerPreference::HighPerformance,
                        disabled_features: Some(WgpuFeatures::EXPERIMENTAL_COOPERATIVE_MATRIX),
                        ..default()
                    }
                    .into(),
                    ..default()
                }),
        )
        .add_plugins(bevy::diagnostic::FrameTimeDiagnosticsPlugin::default())
        .add_plugins((
            traffic::TrafficPlugin,
            pedestrians::PedestriansPlugin,
            net::NetPlugin,
            debris::DebrisPlugin,
            injury::InjuryPlugin,
            pad::PadPlugin,
            sky::SkyPlugin,
        ))
        .init_resource::<Grapple>()
        .init_resource::<CamRig>()
        .init_resource::<Aim>()
        .init_resource::<MouseLook>()
        .init_resource::<DebugInput>()
        .add_systems(Startup, (setup_render_target, setup_city, setup_player, setup_hud).chain())
        .add_systems(Update, (fit_window_to_monitor, toggle_fullscreen, resize_render_target))
        .add_systems(
            Update,
            (
                capture_mouse,
                camera_look,
                aim,
                grapple_input,
                simulate,
                update_camera,
                update_visuals,
                update_hud,
            )
                .chain(),
        )
        .add_systems(Update, debug_autopilot.before(grapple_input))
        .add_systems(Update, debug_dash.before(simulate).after(grapple_input))
        .add_systems(Update, debug_wall.before(simulate).after(grapple_input))
        .add_systems(Update, debug_destruction.before(simulate).after(grapple_input))
        .run();
}

/// With GRAPPLE_AUTOPILOT_TEST=wall: start mid-air beside a tall building, wall run
/// along it, wall jump off, and log the whole thing.
fn debug_wall(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    mut rig: ResMut<CamRig>,
    mut debug: ResMut<DebugInput>,
    mut player: Single<(&mut Player, &mut Transform)>,
    mut stage: Local<u32>,
    mut next_log: Local<f32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("wall") {
        return;
    }
    let t = time.elapsed_secs();
    let (ref mut p, ref mut tf) = *player;
    match *stage {
        0 if t > 0.8 => {
            // A tall building whose +x face is on a street (not an alley), long enough to run.
            let wall = city
                .boxes
                .iter()
                .filter(|(min, max)| {
                    let lot_max_x = streets::lot_min(streets::block_at((*min + *max) * 0.5)).x + streets::LOT;
                    max.y > 40.0 && (max.x - lot_max_x).abs() < 0.01 && max.z - min.z > 25.0 && min.y == 0.0
                })
                .min_by(|a, b| a.0.length().total_cmp(&b.0.length()))
                .copied();
            let Some((min, max)) = wall else {
                info!("wall test: no suitable wall");
                *stage = 9;
                return;
            };
            tf.translation = Vec3::new(max.x + PLAYER_RADIUS + 0.1, 12.0, min.z + 2.0);
            p.vel = Vec3::new(-1.0, 1.0, 13.0);
            p.grounded = false;
            debug.dir = Some(Vec3::Z);
            rig.yaw = std::f32::consts::PI; // look along +z
            rig.pitch = -0.15;
            info!("wall test: wall x={:.1} z={:.1}..{:.1}, start {:.1}", max.x, min.z, max.z, tf.translation);
            *next_log = t;
            *stage = 1;
        }
        1 | 2 => {
            if t >= *next_log {
                info!(
                    "t={:.2} running={:?} pos={:.1} vel={:.1}",
                    t,
                    p.wall.running_on(),
                    tf.translation,
                    p.vel
                );
                *next_log = t + 0.2;
            }
            if *stage == 1 && t > 1.5 {
                commands
                    .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
                    .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_wallrun.png")));
                *stage = 2;
            }
            if *stage == 2 && t > 2.1 {
                info!("wall test: JUMP");
                debug.jump = true;
                debug.dir = Some(Vec3::new(0.3, 0.0, 1.0)); // keep running, drift away from the wall
                *stage = 3;
            }
        }
        3 | 4 => {
            if t >= *next_log {
                info!(
                    "t={:.2} running={:?} pos={:.1} vel={:.1} grounded={}",
                    t,
                    p.wall.running_on(),
                    tf.translation,
                    p.vel,
                    p.grounded
                );
                *next_log = t + 0.2;
            }
            if *stage == 3 && t > 2.4 {
                commands
                    .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
                    .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_walljump.png")));
                *stage = 4;
            }
            if t > 4.0 {
                *stage = 9;
            }
        }
        9 => {
            exit.write(AppExit::Success);
            *stage = 10;
        }
        _ => {}
    }
}

/// With GRAPPLE_AUTOPILOT_TEST=crash: fly into a wall hard enough to lose a limb, then
/// hard enough to die. With GRAPPLE_AUTOPILOT_TEST=wreck: ram a car, then splatter a
/// pedestrian. Logs what happened and saves screenshots.
fn debug_destruction(
    mut commands: Commands,
    time: Res<Time>,
    city: Res<City>,
    cars: Res<traffic::CarColliders>,
    peds: Query<(&Transform, &pedestrians::Pedestrian), Without<Player>>,
    mayhem: Res<debris::Mayhem>,
    mut rig: ResMut<CamRig>,
    mut player: Single<(&mut Player, &mut Transform, &injury::Injuries)>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    let test = std::env::var("GRAPPLE_AUTOPILOT_TEST").unwrap_or_default();
    if test != "crash" && test != "wreck" {
        return;
    }
    let t = time.elapsed_secs();
    let (ref mut p, ref mut tf, inj) = *player;
    let mut shot = |name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    let report = |what: &str, inj: &injury::Injuries| {
        info!(
            "{what}: lost={:04b} dead={:?} | splattered={} wrecked={} deaths={}",
            inj.lost, inj.dead, mayhem.splattered, mayhem.wrecked, mayhem.deaths
        );
    };
    // Fly at the +x face of a tall building at `speed`.
    let crash = |p: &mut Player, tf: &mut Transform, rig: &mut CamRig, speed: f32| {
        let wall = city
            .boxes
            .iter()
            .filter(|(min, max)| max.y > 30.0 && min.y == 0.0 && max.z - min.z > 15.0)
            .min_by(|a, b| a.0.length().total_cmp(&b.0.length()))
            .copied();
        if let Some((min, max)) = wall {
            tf.translation = Vec3::new(max.x + 4.0, 10.0, (min.z + max.z) * 0.5);
            p.vel = Vec3::new(-speed, 0.0, 0.0);
            p.grounded = false;
            rig.yaw = std::f32::consts::FRAC_PI_2; // look along -x, at the wall
            rig.pitch = -0.1;
            info!("crash: into wall at x={:.1} at {speed} m/s", max.x);
        }
    };

    match (test.as_str(), *stage) {
        ("crash", 0) if t > 0.8 => {
            crash(p, tf, &mut rig, 38.0);
            *stage = 1;
        }
        ("crash", 1) if t > 1.3 => {
            report("after 38 m/s crash", inj);
            shot("limb");
            *stage = 2;
        }
        ("crash", 2) if t > 2.0 => {
            crash(p, tf, &mut rig, 60.0);
            *stage = 3;
        }
        ("crash", 3) if t > 2.6 => {
            report("after 60 m/s crash", inj);
            shot("death");
            *stage = 4;
        }
        ("crash", 4) if t > 7.5 => {
            report("after respawn delay", inj);
            *stage = 9;
        }
        ("wreck", 0) if t > 0.8 => {
            // Nearest moving car: come at its side, aiming where it will be.
            let car = cars
                .0
                .iter()
                .filter(|c| c.vel.length() > 5.0)
                .min_by(|a, b| a.center.distance(tf.translation).total_cmp(&b.center.distance(tf.translation)));
            if let Some(car) = car {
                let side = car.rot * Vec3::X;
                let target = car.center + car.vel * 0.12;
                // A little above the car's centre, so we don't touch the street first.
                tf.translation = target + side * 4.8 + Vec3::Y * 1.0;
                p.vel = -side * 40.0;
                p.grounded = false;
                rig.yaw = (side.x).atan2(side.z);
                rig.pitch = -0.2;
                info!("wreck: ramming car at {:.1}", car.center);
            }
            *stage = 1;
        }
        ("wreck", 1) if t > 1.15 => {
            report("after ramming car", inj);
            shot("wreck");
            *stage = 2;
        }
        ("wreck", 2) if t > 2.0 => {
            let nearest = peds
                .iter()
                .filter(|(_, ped)| matches!(ped.state, pedestrians::PedState::Walking))
                .min_by(|a, b| {
                    a.0.translation
                        .distance_squared(tf.translation)
                        .total_cmp(&b.0.translation.distance_squared(tf.translation))
                });
            if let Some((ptf, _)) = nearest {
                let to = Vec3::new(ptf.translation.x - tf.translation.x, 0.0, ptf.translation.z - tf.translation.z)
                    .normalize_or(Vec3::X);
                // Airborne, so running friction doesn't bleed off the speed.
                tf.translation = ptf.translation - to * 6.0 + Vec3::Y * 0.9;
                p.vel = to * 36.0;
                p.grounded = false;
                rig.yaw = (-to.x).atan2(-to.z);
                rig.pitch = -0.15;
                info!("wreck: running into pedestrian at {:.1}", ptf.translation);
            }
            *stage = 3;
        }
        ("wreck", 3) if t > 2.45 => {
            report("after hitting pedestrian", inj);
            shot("splat");
            *stage = 9;
        }
        (_, 9) if t > 8.5 => {
            exit.write(AppExit::Success);
            *stage = 10;
        }
        ("wreck", 9) if t > 3.5 => {
            exit.write(AppExit::Success);
            *stage = 10;
        }
        _ => {}
    }
}

/// Autopilot, part 1: sprint the player into the nearest pedestrian, screenshot the
/// result and log what happened to the crowd and traffic.
fn debug_dash(
    mut commands: Commands,
    time: Res<Time>,
    mut rig: ResMut<CamRig>,
    mut player: Single<(&mut Player, &mut Transform)>,
    peds: Query<(&Transform, &pedestrians::Pedestrian), Without<Player>>,
    cars: Res<traffic::CarColliders>,
    knocked: Res<pedestrians::KnockCount>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("dash") {
        return;
    }
    let t = time.elapsed_secs();
    let (ref mut p, ref mut tf) = *player;
    if *stage == 0 && t > 0.8 {
        let nearest = peds
            .iter()
            .filter(|(_, ped)| matches!(ped.state, pedestrians::PedState::Walking))
            .min_by(|a, b| {
                a.0.translation
                    .distance_squared(tf.translation)
                    .total_cmp(&b.0.translation.distance_squared(tf.translation))
            });
        if let Some((ptf, _)) = nearest {
            let facing = ptf.forward().as_vec3();
            let facing = Vec3::new(facing.x, 0.0, facing.z).normalize_or(Vec3::X);
            tf.translation = ptf.translation - facing * 10.0 + Vec3::Y * 0.2;
            p.vel = facing * 24.0;
            rig.yaw = (-facing.x).atan2(-facing.z);
            rig.pitch = -0.1;
            info!("dash: from {:.1} towards pedestrian at {:.1}", tf.translation, ptf.translation);
        }
        *stage = 1;
    } else if *stage == 1 && t > 1.25 {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_dash.png")));
        *stage = 2;
    } else if *stage == 2 && t > 1.9 {
        let knocked_now = peds
            .iter()
            .filter(|(_, ped)| !matches!(ped.state, pedestrians::PedState::Walking))
            .count();
        let speeds: Vec<f32> = cars.0.iter().map(|c| c.vel.length()).collect();
        let moving = speeds.iter().filter(|&&v| v > 1.0).count();
        info!(
            "dash result: knocked total={} currently down={} | cars moving {}/{} avg speed {:.1}",
            knocked.0,
            knocked_now,
            moving,
            speeds.len(),
            speeds.iter().sum::<f32>() / speeds.len().max(1) as f32
        );
        *stage = 3;
    } else if *stage == 3 {
        exit.write(AppExit::Success);
        *stage = 4;
    }
}

/// With GRAPPLE_AUTOPILOT=<dir> set: look up, fire the hook, log the swing,
/// save a screenshot to <dir>/shot.png and quit. Used to smoke-test the game.
fn debug_autopilot(
    mut commands: Commands,
    time: Res<Time>,
    aim: Res<Aim>,
    mut rig: ResMut<CamRig>,
    mut grapple: ResMut<Grapple>,
    player: Single<(&Transform, &Player)>,
    diagnostics: Res<bevy::diagnostic::DiagnosticsStore>,
    mut step: Local<u32>,
    mut exit: MessageWriter<AppExit>,
    mut cursor: Single<&mut CursorOptions, With<PrimaryWindow>>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").is_ok() {
        return;
    }
    let t = time.elapsed_secs();
    let (ptf, p) = *player;
    if *step == 0 && t > 2.0 {
        cursor.grab_mode = CursorGrabMode::Locked;
        if std::env::var("GRAPPLE_AUTOPILOT_FULLSCREEN").is_ok() {
            window.mode = WindowMode::BorderlessFullscreen(MonitorSelection::Current);
        }
        info!(
            "window: logical={:?} physical={:?} scale={}",
            window.resolution.size(),
            window.resolution.physical_size(),
            window.resolution.scale_factor()
        );
        rig.pitch = 0.55;
        *step = 1;
    } else if *step == 1 && t > 2.3 {
        info!("autopilot aim = {:?}", aim.0);
        if let Some(target) = aim.0 {
            *grapple = Grapple::Flying { pos: ptf.translation, target };
        }
        *step = 2;
    } else if *step >= 2 && *step < 12 && t > 2.3 + 0.4 * (*step - 1) as f32 {
        info!(
            "pos={:.1} vel={:.1} grounded={} state={}",
            ptf.translation,
            p.vel,
            p.grounded,
            match *grapple { Grapple::Idle => "idle", Grapple::Flying { .. } => "flying", Grapple::Attached { .. } => "attached" }
        );
        if *step == 6 {
            info!(
                "window now: logical={:?} physical={:?} scale={} mode={:?}",
                window.resolution.size(),
                window.resolution.physical_size(),
                window.resolution.scale_factor(),
                window.mode
            );
            commands
                .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
                .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot.png")));
        }
        *step += 1;
    } else if *step == 12 {
        let fps = diagnostics
            .get(&bevy::diagnostic::FrameTimeDiagnosticsPlugin::FPS)
            .and_then(|d| d.smoothed());
        info!("fps = {:?}", fps);
        exit.write(AppExit::Success);
        *step = 13;
    }
}

// ---------- data ----------

/// Axis-aligned boxes the player collides with and the hook can stick to.
#[derive(Resource)]
struct City {
    boxes: Vec<(Vec3, Vec3)>,
    /// Indices into `boxes` for each block cell (x * BLOCKS + z).
    cells: Vec<Vec<usize>>,
}

impl City {
    fn new(boxes: Vec<(Vec3, Vec3)>) -> Self {
        let mut cells = vec![Vec::new(); (BLOCKS * BLOCKS) as usize];
        for (i, &(min, max)) in boxes.iter().enumerate() {
            let b = streets::block_at((min + max) * 0.5);
            if streets::block_in_grid(b) {
                cells[(b.x * BLOCKS + b.y) as usize].push(i);
            }
        }
        Self { boxes, cells }
    }

    /// The boxes in the block cell containing `pos`. Every building sits inside one
    /// cell's lot, so this is all that a small object at `pos` can touch.
    fn boxes_near(&self, pos: Vec3) -> impl Iterator<Item = &(Vec3, Vec3)> {
        let b = streets::block_at(pos);
        let cell: &[usize] = if streets::block_in_grid(b) {
            &self.cells[(b.x * BLOCKS + b.y) as usize]
        } else {
            &[]
        };
        cell.iter().map(|&i| &self.boxes[i])
    }
}

#[derive(Component)]
struct Player {
    vel: Vec3,
    grounded: bool,
    /// Velocity of whatever we're standing on (a moving car's roof, or zero).
    ground_vel: Vec3,
    wall: wallrun::WallState,
}

#[derive(Component)]
struct PlayerBody;

#[derive(Component)]
struct Rope;

#[derive(Component)]
struct Hook;

#[derive(Component)]
struct Crosshair;

#[derive(Component)]
struct SpeedText;

#[derive(Resource, Default)]
enum Grapple {
    #[default]
    Idle,
    /// Hook is in flight towards `target`; `pos` is its current position.
    Flying { pos: Vec3, target: Vec3 },
    Attached { anchor: Vec3, length: f32 },
}

#[derive(Resource)]
struct CamRig {
    roll: f32,
    yaw: f32,
    pitch: f32,
    distance: f32,
}

impl Default for CamRig {
    fn default() -> Self {
        Self {
            yaw: std::f32::consts::PI * 1.25,
            pitch: -0.15,
            distance: 7.0,
            roll: 0.0,
        }
    }
}

/// Whether the game owns the mouse. Tracked ourselves rather than read from
/// CursorOptions, because some platforms (e.g. WSLg) accept a pointer-lock request
/// without honouring it.
#[derive(Resource, Default)]
struct MouseLook {
    captured: bool,
    last_cursor: Option<Vec2>,
}

/// The low-resolution image the 3D camera renders into.
#[derive(Resource)]
struct SceneTarget(Handle<Image>);

/// Lets the autopilot tests hold a movement direction and press jump.
#[derive(Resource, Default)]
struct DebugInput {
    dir: Option<Vec3>,
    jump: bool,
}

/// Where the crosshair currently points, if it is a valid hook target.
#[derive(Resource, Default)]
struct Aim(Option<Vec3>);

// ---------- setup ----------

/// Builds the whole city as a single vertex-coloured mesh. Lighting is baked into the
/// colours (per-face brightness plus darker bases), so it can be drawn unlit: one cheap
/// draw call, which matters a lot on software renderers.
#[derive(Default)]
struct CityMesh {
    pos: Vec<[f32; 3]>,
    nor: Vec<[f32; 3]>,
    col: Vec<[f32; 4]>,
    idx: Vec<u32>,
}

impl CityMesh {
    fn quad(&mut self, corners: [Vec3; 4], normal: Vec3, colors: [Vec3; 4]) {
        let base = self.pos.len() as u32;
        for (c, col) in corners.iter().zip(colors) {
            self.pos.push(c.to_array());
            self.nor.push(normal.to_array());
            self.col.push([col.x, col.y, col.z, 1.0]);
        }
        self.idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// Adds the five visible faces of a box (no bottom).
    fn cuboid(&mut self, min: Vec3, max: Vec3, color: Vec3) {
        // Fake sun: top is brightest, each side a different shade.
        let shade = |n: Vec3| {
            if n.y > 0.5 {
                1.0
            } else if n.x > 0.5 {
                0.82
            } else if n.z > 0.5 {
                0.72
            } else if n.z < -0.5 {
                0.58
            } else {
                0.50
            }
        };
        // Darken towards street level, like ambient occlusion.
        let ao = |y: f32| 0.55 + 0.45 * (y / 40.0).min(1.0);
        let (x0, y0, z0, x1, y1, z1) = (min.x, min.y, min.z, max.x, max.y, max.z);
        let side = |n: Vec3, c: [Vec3; 4]| {
            let k = shade(n);
            let cols = c.map(|p| color * k * ao(p.y));
            (c, n, cols)
        };
        let faces = [
            side(Vec3::X, [Vec3::new(x1, y0, z1), Vec3::new(x1, y0, z0), Vec3::new(x1, y1, z0), Vec3::new(x1, y1, z1)]),
            side(Vec3::NEG_X, [Vec3::new(x0, y0, z0), Vec3::new(x0, y0, z1), Vec3::new(x0, y1, z1), Vec3::new(x0, y1, z0)]),
            side(Vec3::Z, [Vec3::new(x0, y0, z1), Vec3::new(x1, y0, z1), Vec3::new(x1, y1, z1), Vec3::new(x0, y1, z1)]),
            side(Vec3::NEG_Z, [Vec3::new(x1, y0, z0), Vec3::new(x0, y0, z0), Vec3::new(x0, y1, z0), Vec3::new(x1, y1, z0)]),
            side(Vec3::Y, [Vec3::new(x0, y1, z1), Vec3::new(x1, y1, z1), Vec3::new(x1, y1, z0), Vec3::new(x0, y1, z0)]),
        ];
        for (c, n, cols) in faces {
            self.quad(c, n, cols);
        }
    }

    fn into_mesh(self) -> Mesh {
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.pos)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.nor)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.col)
        .with_inserted_indices(Indices::U32(self.idx))
    }
}

fn setup_city(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut rng = StdRng::seed_from_u64(1977);
    let mut mesh = CityMesh::default();
    let mut boxes = Vec::new();

    let palette = [
        Vec3::new(0.62, 0.57, 0.52),
        Vec3::new(0.50, 0.48, 0.47),
        Vec3::new(0.72, 0.67, 0.60),
        Vec3::new(0.58, 0.38, 0.30),
        Vec3::new(0.42, 0.47, 0.54),
        Vec3::new(0.80, 0.77, 0.70),
    ];
    let roof = Vec3::new(0.30, 0.30, 0.32);
    let park = Vec3::new(0.33, 0.55, 0.28);

    // Ground: one big quad (streets), slightly darker away from the centre isn't needed.
    let g = BLOCKS as f32 * BLOCK_SIZE * 3.0;
    let asphalt = Vec3::splat(0.26);
    mesh.quad(
        [Vec3::new(-g, 0.0, g), Vec3::new(g, 0.0, g), Vec3::new(g, 0.0, -g), Vec3::new(-g, 0.0, -g)],
        Vec3::Y,
        [asphalt; 4],
    );

    let lot = BLOCK_SIZE - STREET;
    for bx in 0..BLOCKS {
        for bz in 0..BLOCKS {
            let x0 = (bx as f32 - BLOCKS as f32 * 0.5) * BLOCK_SIZE + STREET * 0.5;
            let z0 = (bz as f32 - BLOCKS as f32 * 0.5) * BLOCK_SIZE + STREET * 0.5;

            // Sidewalk slab under every block.
            mesh.cuboid(
                Vec3::new(x0 - 2.0, 0.0, z0 - 2.0),
                Vec3::new(x0 + lot + 2.0, 0.15, z0 + lot + 2.0),
                Vec3::splat(0.55),
            );

            // Leave the spawn block open, and the occasional park.
            let is_spawn = bx == BLOCKS / 2 && bz == BLOCKS / 2;
            if is_spawn || rng.random_bool(0.06) {
                mesh.cuboid(Vec3::new(x0, 0.0, z0), Vec3::new(x0 + lot, 0.2, z0 + lot), park);
                continue;
            }

            // Taller towers towards the middle of the city.
            let cx = bx as f32 - BLOCKS as f32 * 0.5 + 0.5;
            let cz = bz as f32 - BLOCKS as f32 * 0.5 + 0.5;
            let centre = 1.0 - ((cx * cx + cz * cz).sqrt() / (BLOCKS as f32 * 0.7)).min(1.0);

            // Split the lot into 1x1, 1x2, 2x1 or 2x2 buildings.
            let nx = rng.random_range(1..=2);
            let nz = rng.random_range(1..=2);
            let gap = 1.5;
            let w = (lot - gap * (nx as f32 - 1.0)) / nx as f32;
            let d = (lot - gap * (nz as f32 - 1.0)) / nz as f32;
            for ix in 0..nx {
                for iz in 0..nz {
                    let min_x = x0 + ix as f32 * (w + gap);
                    let min_z = z0 + iz as f32 * (d + gap);
                    let base = 18.0 + 90.0 * centre * centre;
                    let h = (base * rng.random_range(0.5..1.4)).max(10.0);
                    let color = palette[rng.random_range(0..palette.len())]
                        * rng.random_range(0.9..1.1);
                    let min = Vec3::new(min_x, 0.0, min_z);
                    let max = Vec3::new(min_x + w, h, min_z + d);
                    mesh.cuboid(min, max, color);
                    boxes.push((min, max));

                    // Setback tower on top of some taller buildings.
                    if h > 50.0 && rng.random_bool(0.6) {
                        let inset = Vec3::new(w * 0.2, 0.0, d * 0.2);
                        let h2 = h * rng.random_range(0.2..0.6);
                        let tmin = Vec3::new(min.x + inset.x, h, min.z + inset.z);
                        let tmax = Vec3::new(max.x - inset.x, h + h2, max.z - inset.z);
                        mesh.cuboid(tmin, tmax, color * 1.05);
                        boxes.push((tmin, tmax));
                    } else if rng.random_bool(0.4) {
                        // Small rooftop box (stairwell / water tank).
                        let s = rng.random_range(3.0..5.0);
                        let p = Vec3::new(
                            rng.random_range(min.x + 1.0..(max.x - s - 1.0).max(min.x + 1.5)),
                            h,
                            rng.random_range(min.z + 1.0..(max.z - s - 1.0).max(min.z + 1.5)),
                        );
                        let pmax = p + Vec3::new(s, s * 0.8, s);
                        mesh.cuboid(p, pmax, roof);
                        boxes.push((p, pmax));
                    }
                }
            }
        }
    }
    commands.insert_resource(City::new(boxes));

    commands.spawn((
        Mesh3d(meshes.add(mesh.into_mesh())),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::WHITE,
            unlit: true,
            ..default()
        })),
        Transform::default(),
    ));

    commands.spawn((
        DirectionalLight {
            illuminance: 9000.0,
            shadow_maps_enabled: false,
            ..default()
        },
        Transform::from_xyz(0.0, 100.0, 0.0).looking_at(Vec3::new(-0.6, 0.0, -0.3), Vec3::Y),
    ));
}

fn setup_player(
    mut commands: Commands,
    target: Res<SceneTarget>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let parts = AvatarParts {
        torso: meshes.add(Capsule3d::new(0.3, 0.7)),
        head: meshes.add(Sphere::new(0.25)),
        leg: meshes.add(Capsule3d::new(0.11, 0.5)),
        arm: meshes.add(Capsule3d::new(0.09, 0.5)),
        rope: meshes.add(Cylinder::new(0.07, 1.0)),
        hook: meshes.add(Sphere::new(0.25)),
        skin: materials.add(Color::srgb(0.95, 0.80, 0.65)),
        dark: materials.add(Color::srgb(0.12, 0.12, 0.15)),
        rope_mat: materials.add(StandardMaterial {
            base_color: Color::srgb(0.95, 0.92, 0.80),
            unlit: true,
            ..default()
        }),
    };
    let suit = materials.add(Color::srgb(0.85, 0.25, 0.15));

    commands
        .spawn((
            Player {
                vel: Vec3::ZERO,
                grounded: false,
                ground_vel: Vec3::ZERO,
                wall: default(),
            },
            injury::Injuries::default(),
            Transform::from_translation(SPAWN + Vec3::Y * PLAYER_RADIUS),
            Visibility::default(),
        ))
        .with_children(|p| {
            // The body is a child so it can tilt along the rope without moving the collider.
            p.spawn((PlayerBody, Transform::default(), Visibility::default()))
                .with_children(|b| spawn_avatar(b, &parts, suit));
        });

    commands.spawn((
        Rope,
        Mesh3d(parts.rope.clone()),
        MeshMaterial3d(parts.rope_mat.clone()),
        Transform::default(),
        Visibility::Hidden,
    ));
    commands.spawn((
        Hook,
        Mesh3d(parts.hook.clone()),
        MeshMaterial3d(parts.dark.clone()),
        Transform::default(),
        Visibility::Hidden,
    ));
    commands.insert_resource(parts);

    commands.spawn((
        Camera3d::default(),
        Camera {
            order: -1,
            ..default()
        },
        RenderTarget::Image(target.0.clone().into()),
        Msaa::Off,
        Projection::Perspective(PerspectiveProjection {
            fov: 70f32.to_radians(),
            far: 2000.0,
            ..default()
        }),
        DistanceFog {
            color: Color::srgb(0.62, 0.72, 0.82),
            falloff: FogFalloff::Linear {
                start: 180.0,
                end: 520.0,
            },
            ..default()
        },
        Transform::from_translation(SPAWN + Vec3::new(0.0, 3.0, 7.0)),
    ));
}

/// Meshes and materials for a runner, shared by the local player and remote ones.
#[derive(Resource)]
struct AvatarParts {
    torso: Handle<Mesh>,
    head: Handle<Mesh>,
    leg: Handle<Mesh>,
    arm: Handle<Mesh>,
    rope: Handle<Mesh>,
    hook: Handle<Mesh>,
    skin: Handle<StandardMaterial>,
    dark: Handle<StandardMaterial>,
    rope_mat: Handle<StandardMaterial>,
}

/// Spawns a runner's body parts under `b`, centred on the torso.
fn spawn_avatar(b: &mut ChildSpawnerCommands, parts: &AvatarParts, suit: Handle<StandardMaterial>) {
    b.spawn((Mesh3d(parts.torso.clone()), MeshMaterial3d(suit.clone()), Transform::default()));
    b.spawn((
        Mesh3d(parts.head.clone()),
        MeshMaterial3d(parts.skin.clone()),
        Transform::from_xyz(0.0, 0.72, 0.0),
    ));
    // Legs
    for (x, limb) in [(-0.14, injury::LEFT_LEG), (0.14, injury::RIGHT_LEG)] {
        b.spawn((
            injury::Limb(limb),
            Mesh3d(parts.leg.clone()),
            MeshMaterial3d(parts.dark.clone()),
            Transform::from_xyz(x, -0.62, 0.0),
        ));
    }
    // Arms raised up, as if holding the rope
    for (x, limb) in [(-0.32, injury::LEFT_ARM), (0.32, injury::RIGHT_ARM)] {
        b.spawn((
            injury::Limb(limb),
            Mesh3d(parts.arm.clone()),
            MeshMaterial3d(suit.clone()),
            Transform::from_xyz(x, 0.6, 0.0),
        ));
    }
}

/// Places the unit-length rope cylinder so it spans from `hand` to `end`.
fn rope_transform(hand: Vec3, end: Vec3) -> Transform {
    let span = end - hand;
    let len = span.length().max(0.01);
    Transform {
        translation: hand + span * 0.5,
        rotation: Quat::from_rotation_arc(Vec3::Y, span / len),
        scale: Vec3::new(1.0, len, 1.0),
    }
}

fn setup_render_target(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let image = Image::new_target_texture(
        1280,
        720,
        TextureFormat::Rgba8Unorm,
        Some(TextureFormat::Rgba8UnormSrgb),
    );
    commands.insert_resource(SceneTarget(images.add(image)));
}

fn setup_hud(mut commands: Commands, target: Res<SceneTarget>) {
    // A 2D camera draws to the window; the 3D scene is shown as a stretched image under the HUD.
    // Kept as cheap as possible: on software renderers every full-resolution pass hurts.
    commands.spawn((
        Camera2d,
        IsDefaultUiCamera,
        Msaa::Off,
        bevy::render::view::Tonemapping::None,
        bevy::render::view::DebandDither::Disabled,
    ));
    commands.spawn((
        ImageNode::new(target.0.clone()),
        Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            ..default()
        },
        ZIndex(-1),
    ));
    commands.spawn((
        Crosshair,
        Node {
            position_type: PositionType::Absolute,
            left: Val::Percent(50.0),
            top: Val::Percent(50.0),
            width: Val::Px(8.0),
            height: Val::Px(8.0),
            margin: UiRect {
                left: Val::Px(-4.0),
                top: Val::Px(-4.0),
                ..default()
            },
            ..default()
        },
        BackgroundColor(Color::WHITE),
    ));
    commands.spawn((
        Text::new(
            "Click to capture mouse (Esc releases) | Mouse / arrows: look | LMB hold: grapple | \
             RMB: reel in | WASD: move/pump | Shift: sprint | Space: jump | R: respawn | F11: fullscreen\n\
             Controller: L stick move | R stick look | R2 grapple | L2 reel | X jump | L1/L3 sprint | \
             Triangle respawn",
        ),
        TextFont {
            font_size: FontSize::Px(14.0),
            ..default()
        },
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(8.0),
            left: Val::Px(8.0),
            ..default()
        },
    ));
    commands.spawn((
        SpeedText,
        Text::new(""),
        TextFont {
            font_size: FontSize::Px(20.0),
            ..default()
        },
        Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(10.0),
            left: Val::Px(10.0),
            ..default()
        },
    ));
}

// ---------- geometry helpers ----------

/// Slab test: distance along `dir` (unit) to the box, if the ray hits it.
fn ray_aabb(origin: Vec3, dir: Vec3, min: Vec3, max: Vec3) -> Option<f32> {
    let inv = dir.recip();
    let t1 = (min - origin) * inv;
    let t2 = (max - origin) * inv;
    let t_near = t1.min(t2).max_element();
    let t_far = t1.max(t2).min_element();
    (t_far >= t_near.max(0.0)).then_some(t_near.max(0.0))
}

fn raycast(city: &City, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<f32> {
    city.boxes
        .iter()
        .filter_map(|&(min, max)| ray_aabb(origin, dir, min, max))
        .filter(|&t| t <= max_dist)
        .min_by(f32::total_cmp)
}

// ---------- systems ----------

fn capture_mouse(
    mut cursor: Single<&mut CursorOptions, With<PrimaryWindow>>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut look: ResMut<MouseLook>,
) {
    if mouse.just_pressed(MouseButton::Left) && !look.captured {
        look.captured = true;
        look.last_cursor = window.cursor_position();
        // Ask for a real pointer lock; if the platform ignores it, camera_look's
        // cursor-delta and screen-edge fallback still works.
        cursor.grab_mode = CursorGrabMode::Locked;
        cursor.visible = false;
        // The click that captures the mouse shouldn't also fire the hook.
        mouse.clear_just_pressed(MouseButton::Left);
    }
    if keys.just_pressed(KeyCode::Escape) || !window.focused {
        look.captured = false;
        cursor.grab_mode = CursorGrabMode::None;
        cursor.visible = true;
    }
}

fn camera_look(
    time: Res<Time>,
    motion: Res<AccumulatedMouseMotion>,
    keys: Res<ButtonInput<KeyCode>>,
    pad: Res<pad::Pad>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut look: ResMut<MouseLook>,
    mut rig: ResMut<CamRig>,
) {
    let dt = time.delta_secs();
    let mut turn = Vec2::ZERO; // radians: x = yaw left, y = pitch up

    // Arrow keys always work.
    let axis = |neg: KeyCode, pos: KeyCode| keys.pressed(pos) as i32 as f32 - keys.pressed(neg) as i32 as f32;
    turn.x += axis(KeyCode::ArrowRight, KeyCode::ArrowLeft) * KEY_LOOK_SPEED * dt;
    turn.y += axis(KeyCode::ArrowDown, KeyCode::ArrowUp) * KEY_LOOK_SPEED * dt;

    // Right stick, with a squared response for fine aiming near the centre.
    let stick = pad.look * pad.look.length();
    turn.x -= stick.x * PAD_LOOK_SPEED * dt;
    turn.y += stick.y * PAD_LOOK_SPEED * dt;

    let cursor_pos = window.cursor_position();
    if look.captured {
        // Prefer raw mouse motion; fall back to how far the cursor moved.
        let mut delta = motion.delta;
        if delta == Vec2::ZERO {
            if let (Some(now), Some(before)) = (cursor_pos, look.last_cursor) {
                delta = now - before;
            }
        }
        turn -= delta * MOUSE_SENS;

        // Without a working pointer lock the cursor eventually hits the screen edge
        // and stops moving; keep turning while it sits there.
        if let Some(c) = cursor_pos {
            let size = window.size();
            let edge = |v: f32, len: f32| {
                let zone = len * EDGE_ZONE;
                if v < zone {
                    1.0 - v / zone
                } else if v > len - zone {
                    -(1.0 - (len - v) / zone)
                } else {
                    0.0
                }
            };
            turn.x += edge(c.x, size.x) * EDGE_LOOK_SPEED * dt;
            turn.y += edge(c.y, size.y) * EDGE_LOOK_SPEED * dt;
        }
    }
    look.last_cursor = cursor_pos;

    rig.yaw += turn.x;
    rig.pitch = (rig.pitch + turn.y).clamp(-1.4, 1.4);
}

/// WSLg (and some Linux setups) report a scale factor of 1 on high-DPI screens,
/// which makes the window tiny. Pick a scale from the monitor's height instead.
fn fit_window_to_monitor(
    monitors: Query<&Monitor>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
    mut done: Local<bool>,
) {
    if *done {
        return;
    }
    let Some(height) = monitors.iter().map(|m| m.physical_height).max() else {
        return;
    };
    *done = true;
    let scale = (height as f32 / 1080.0).round().clamp(1.0, 4.0);
    if scale > window.resolution.scale_factor() {
        // Keep the same logical size so the window itself grows on screen.
        let logical = window.resolution.size();
        window.resolution.set_scale_factor_override(Some(scale));
        window.resolution.set(logical.x, logical.y);
    }
}

fn toggle_fullscreen(
    keys: Res<ButtonInput<KeyCode>>,
    pad: Res<pad::Pad>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
) {
    let alt_enter = keys.just_pressed(KeyCode::Enter)
        && (keys.pressed(KeyCode::AltLeft) || keys.pressed(KeyCode::AltRight));
    if keys.just_pressed(KeyCode::F11) || alt_enter || pad.fullscreen {
        window.mode = match window.mode {
            WindowMode::Windowed => WindowMode::BorderlessFullscreen(MonitorSelection::Current),
            _ => WindowMode::Windowed,
        };
    }
}

/// Keep the scene image matched to the window's aspect ratio, capped in height on
/// software renderers.
fn resize_render_target(
    adapter: Option<Res<bevy::render::renderer::RenderAdapterInfo>>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
    target: Res<SceneTarget>,
    mut images: ResMut<Assets<Image>>,
) {
    let phys = window.resolution.physical_size();
    if phys.x == 0 || phys.y == 0 {
        return;
    }
    let software = adapter.is_some_and(|a| format!("{:?}", a.device_type) == "Cpu");
    // Software renderers can't keep up with vsync anyway; real GPUs stay capped to the display.
    let present = if software {
        bevy::window::PresentMode::AutoNoVsync
    } else {
        bevy::window::PresentMode::AutoVsync
    };
    if window.present_mode != present {
        window.present_mode = present;
    }
    let h = if software {
        SOFTWARE_RENDER_HEIGHT.min(phys.y)
    } else {
        phys.y
    };
    let w = (h as f32 * phys.x as f32 / phys.y as f32).round().max(1.0) as u32;
    let current = images.get(&target.0).map(|i| i.size());
    if current != Some(UVec2::new(w, h)) {
        if let Some(mut image) = images.get_mut(&target.0) {
            image.resize(bevy::render::render_resource::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            });
        }
    }
}

/// Raycast from the camera through the crosshair to find a hook target.
fn aim(
    city: Res<City>,
    camera: Single<&Transform, With<Camera3d>>,
    player: Single<&Transform, With<Player>>,
    mut aim: ResMut<Aim>,
) {
    let origin = camera.translation;
    let dir = camera.forward().as_vec3();
    let reach = HOOK_RANGE + origin.distance(player.translation);
    aim.0 = raycast(&city, origin, dir, reach)
        .map(|t| origin + dir * t)
        .filter(|hit| hit.distance(player.translation) <= HOOK_RANGE);
}

fn grapple_input(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    pad: Res<pad::Pad>,
    look: Res<MouseLook>,
    aim: Res<Aim>,
    mut grapple: ResMut<Grapple>,
    mut player: Single<(&mut Player, &Transform, &injury::Injuries)>,
) {
    // R (respawn) is handled in injury.rs.
    let (ref mut p, tf, inj) = *player;
    if inj.is_dead() {
        return;
    }
    // Mouse and keyboard only count once the mouse is captured; a controller always does.
    let mouse_ok = look.captured;
    let fire = (mouse_ok && mouse.just_pressed(MouseButton::Left)) || pad.fire_just_pressed;

    // Firing the hook takes at least one arm.
    if fire && inj.arms() > 0 {
        if let Some(target) = aim.0 {
            *grapple = Grapple::Flying {
                pos: tf.translation + Vec3::Y * 0.8,
                target,
            };
        }
    }
    let released = (mouse_ok
        && (mouse.just_released(MouseButton::Left) || (keys.just_pressed(KeyCode::Space) && !p.grounded)))
        || pad.fire_just_released
        || (pad.jump && !p.grounded);
    if released && !matches!(*grapple, Grapple::Idle) {
        if matches!(*grapple, Grapple::Attached { .. }) {
            // A little kick when letting go keeps the momentum flowing.
            let fwd = p.vel.normalize_or_zero();
            p.vel += fwd * RELEASE_BOOST + Vec3::Y * RELEASE_BOOST;
        }
        *grapple = Grapple::Idle;
    }
}

fn simulate(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    pad: Res<pad::Pad>,
    city: Res<City>,
    cars: Res<traffic::CarColliders>,
    rig: Res<CamRig>,
    mut debug: ResMut<DebugInput>,
    mut grapple: ResMut<Grapple>,
    mut impacts: ResMut<injury::Impacts>,
    mut car_hits: ResMut<traffic::CarHits>,
    player: Single<(&mut Player, &mut Transform, &injury::Injuries)>,
) {
    let (mut p_ref, mut tf, inj) = player.into_inner();
    if inj.is_dead() {
        return;
    }
    let p: &mut Player = &mut p_ref;
    let dt_total = time.delta_secs().min(0.1);

    // Camera-relative input direction on the ground plane.
    let fwd = Vec3::new(-rig.yaw.sin(), 0.0, -rig.yaw.cos());
    let right = Vec3::new(-fwd.z, 0.0, fwd.x);
    let mut input = Vec3::ZERO;
    if keys.pressed(KeyCode::KeyW) {
        input += fwd;
    }
    if keys.pressed(KeyCode::KeyS) {
        input -= fwd;
    }
    if keys.pressed(KeyCode::KeyD) {
        input += right;
    }
    if keys.pressed(KeyCode::KeyA) {
        input -= right;
    }
    // Keys give full-speed directions; the left stick is analog, so a light tilt walks.
    let input = if input != Vec3::ZERO {
        input.normalize()
    } else {
        (fwd * pad.move_dir.y + right * pad.move_dir.x).clamp_length_max(1.0)
    };
    let input = debug.dir.map_or(input, |d| d.normalize_or_zero());
    let reeling = mouse.pressed(MouseButton::Right) || pad.reel;
    let jump = keys.just_pressed(KeyCode::Space) || pad.jump || std::mem::take(&mut debug.jump);

    if jump {
        if p.grounded {
            if inj.jump_factor() > 0.0 {
                p.vel.y = JUMP_SPEED * inj.jump_factor();
                p.grounded = false;
            }
        } else if matches!(*grapple, Grapple::Idle) {
            p.wall.try_jump(&mut p.vel, input);
        }
    }

    let steps = (dt_total / SUBSTEP).ceil().max(1.0) as usize;
    let dt = dt_total / steps as f32;

    for _ in 0..steps {
        let mut pos = tf.translation;

        // Hook flight
        if let Grapple::Flying { pos: hook, target } = *grapple {
            let to = target - hook;
            let step = HOOK_SPEED * dt;
            if to.length() <= step {
                let length = pos.distance(target);
                *grapple = Grapple::Attached { anchor: target, length };
                if p.grounded {
                    // Yank: launch off the street towards the anchor.
                    let dir = (target - pos).normalize_or_zero();
                    p.vel += dir * GROUND_YANK;
                    p.vel.y = p.vel.y.max(8.0);
                    p.grounded = false;
                }
            } else {
                *grapple = Grapple::Flying {
                    pos: hook + to.normalize() * step,
                    target,
                };
            }
        }

        // Forces
        let attached = matches!(*grapple, Grapple::Attached { .. });
        if attached {
            p.wall.clear_block();
        }
        let gravity_scale = p.wall.update(&mut p.vel, input, dt, !p.grounded, attached);
        p.vel.y -= GRAVITY * gravity_scale * dt;
        let mut pull_speed = 0.0;
        match *grapple {
            Grapple::Attached { anchor, ref mut length } => {
                let rope_dir = (anchor - pos).normalize_or_zero();
                // Pump: push perpendicular to the rope.
                let pump = input - rope_dir * input.dot(rope_dir);
                p.vel += pump * SWING_PUMP * dt;
                // Rope too long to swing (the bottom of the arc would be below the street)?
                // Take up the slack automatically so you always swing clear of the ground.
                let max_len = (anchor.y - GROUND_CLEARANCE).max(MIN_ROPE);
                pull_speed = if *length > max_len {
                    AUTO_REEL_SPEED
                } else if reeling {
                    REEL_SPEED
                } else {
                    0.0
                };
                *length = (*length - pull_speed * dt).max(MIN_ROPE);
            }
            _ if p.grounded => {
                let speed = if keys.pressed(KeyCode::ShiftLeft) || pad.sprint {
                    SPRINT_SPEED
                } else {
                    RUN_SPEED
                } * inj.run_factor();
                let target = input * speed + Vec3::new(p.ground_vel.x, 0.0, p.ground_vel.z);
                let horiz = Vec3::new(p.vel.x, 0.0, p.vel.z);
                let new = horiz.lerp(target, (12.0 * dt).min(1.0));
                p.vel.x = new.x;
                p.vel.z = new.z;
            }
            _ if p.wall.running_on().is_some() => {} // steering is handled by the wall run
            _ => {
                p.vel += input * AIR_CONTROL * dt;
            }
        }
        p.vel *= 1.0 - AIR_DRAG * dt;
        p.vel = p.vel.clamp_length_max(MAX_SPEED);

        pos += p.vel * dt;

        // Rope constraint: an inextensible rope only pulls, never pushes.
        if let Grapple::Attached { anchor, length } = *grapple {
            let d = pos - anchor;
            let dist = d.length();
            if dist > length {
                let n = d / dist;
                pos = anchor + n * length;
                let outward = p.vel.dot(n);
                if outward > 0.0 {
                    p.vel -= n * outward;
                }
                // A taut rope that is being reeled pulls you in at least at reel speed.
                if pull_speed > 0.0 && length > MIN_ROPE {
                    let inward = -p.vel.dot(n);
                    if inward < pull_speed {
                        p.vel -= n * (pull_speed - inward);
                    }
                }
            }
        }

        // Collisions: sphere vs. buildings, cars and ground.
        p.grounded = false;
        p.ground_vel = Vec3::ZERO;
        for &(min, max) in &city.boxes {
            if let Some((fixed, normal)) =
                streets::push_sphere_out_of_aabb(pos, PLAYER_RADIUS, min, max)
            {
                pos = fixed;
                let into = p.vel.dot(normal);
                if into < 0.0 {
                    let surface = if normal.y > 0.7 { injury::Surface::Landing } else { injury::Surface::Wall };
                    impacts.record(-into, surface);
                    p.vel -= normal * into;
                }
                if normal.y > 0.7 {
                    p.grounded = true;
                }
            }
        }
        for car in &cars.0 {
            if let Some((fixed, normal)) = car.push_sphere(pos, PLAYER_RADIUS) {
                pos = fixed;
                // Match the car's speed along the contact: a moving car shoves you.
                let into = (p.vel - car.vel).dot(normal);
                if into < 0.0 {
                    let surface = if normal.y > 0.7 { injury::Surface::Landing } else { injury::Surface::Wall };
                    impacts.record(-into, surface);
                    car_hits.0.push((car.entity, -into, p.vel));
                    p.vel -= normal * into;
                    if into < -6.0 && normal.y < 0.5 {
                        p.vel.y += 4.0; // hit hard from the side: get bumped into the air
                    }
                }
                if normal.y > 0.7 {
                    p.grounded = true;
                    p.ground_vel = car.vel;
                }
            }
        }
        let floor = streets::ground_height(pos) + PLAYER_RADIUS;
        if pos.y < floor {
            pos.y = floor;
            impacts.record(-p.vel.y, injury::Surface::Landing);
            p.vel.y = p.vel.y.max(0.0);
            p.grounded = true;
        }
        p.wall.probe(pos, &city, dt, !p.grounded);

        tf.translation = pos;
    }
}

fn update_camera(
    time: Res<Time>,
    city: Res<City>,
    mut rig: ResMut<CamRig>,
    player: Single<(&Transform, &Player), Without<Camera3d>>,
    camera: Single<(&mut Transform, &mut Projection), With<Camera3d>>,
) {
    let (ptf, p) = *player;
    let (mut ctf, mut proj) = camera.into_inner();
    let dt = time.delta_secs();

    let speed = p.vel.length();
    let want_dist = 7.0 + (speed / MAX_SPEED) * 6.0;
    rig.distance += (want_dist - rig.distance) * (3.0 * dt).min(1.0);

    // Tilt the camera away from the wall while wall running.
    let flat_rot = Quat::from_euler(EulerRot::YXZ, rig.yaw, rig.pitch, 0.0);
    let want_roll = p
        .wall
        .running_on()
        .map(|n| -n.dot(flat_rot * Vec3::X) * 0.14)
        .unwrap_or(0.0);
    rig.roll += (want_roll - rig.roll) * (6.0 * dt).min(1.0);
    let rot = Quat::from_euler(EulerRot::YXZ, rig.yaw, rig.pitch, rig.roll);
    let pivot = ptf.translation + Vec3::Y * 1.2;
    let back = rot * Vec3::Z;
    // Pull the camera in front of any building between it and the player.
    let dist = raycast(&city, pivot, back, rig.distance)
        .map(|t| (t - 0.4).max(0.5))
        .unwrap_or(rig.distance);
    let mut cam_pos = pivot + back * dist;
    cam_pos.y = cam_pos.y.max(0.3);

    ctf.translation = cam_pos;
    ctf.rotation = rot;

    // Widen the field of view with speed for a sense of velocity.
    if let Projection::Perspective(ref mut persp) = *proj {
        let want_fov = (70.0 + 20.0 * (speed / MAX_SPEED)).to_radians();
        persp.fov += (want_fov - persp.fov) * (4.0 * dt).min(1.0);
    }
}

fn update_visuals(
    time: Res<Time>,
    grapple: Res<Grapple>,
    rig: Res<CamRig>,
    player: Single<(&Transform, &Player)>,
    mut body: Single<&mut Transform, (With<PlayerBody>, Without<Player>)>,
    mut rope: Single<(&mut Transform, &mut Visibility), (With<Rope>, Without<Player>, Without<PlayerBody>)>,
    mut hook: Single<
        (&mut Transform, &mut Visibility),
        (With<Hook>, Without<Rope>, Without<Player>, Without<PlayerBody>),
    >,
) {
    let (ptf, p) = *player;
    let hand = ptf.translation + Vec3::Y * 0.9;

    let hook_pos = match *grapple {
        Grapple::Idle => None,
        Grapple::Flying { pos, .. } => Some(pos),
        Grapple::Attached { anchor, .. } => Some(anchor),
    };

    // Rope and hook
    if let Some(end) = hook_pos {
        *rope.1 = Visibility::Visible;
        *rope.0 = rope_transform(hand, end);
        *hook.1 = Visibility::Visible;
        hook.0.translation = end;
    } else {
        *rope.1 = Visibility::Hidden;
        *hook.1 = Visibility::Hidden;
    }

    // Body orientation: lean along the rope while swinging, face the motion otherwise.
    let up = match *grapple {
        Grapple::Attached { anchor, .. } => (anchor - ptf.translation).normalize_or(Vec3::Y),
        // Lean away from the wall, feet towards it.
        _ => match p.wall.running_on() {
            Some(n) => (Vec3::Y + n * 0.6).normalize(),
            None => Vec3::Y,
        },
    };
    let horiz = Vec3::new(p.vel.x, 0.0, p.vel.z);
    let facing = if horiz.length() > 1.0 {
        horiz.normalize()
    } else {
        Vec3::new(-rig.yaw.sin(), 0.0, -rig.yaw.cos())
    };
    let side = facing.cross(up).normalize_or(Vec3::X);
    let fwd = up.cross(side);
    let target = Transform::default().looking_to(fwd, up).rotation;
    let t = (10.0 * time.delta_secs()).min(1.0);
    body.rotation = body.rotation.slerp(target, t);
}

fn update_hud(
    aim: Res<Aim>,
    grapple: Res<Grapple>,
    player: Single<&Player>,
    knocked: Res<pedestrians::KnockCount>,
    mayhem: Res<debris::Mayhem>,
    injuries: Single<&injury::Injuries>,
    net: Option<Res<net::Net>>,
    diagnostics: Res<bevy::diagnostic::DiagnosticsStore>,
    mut crosshair: Single<&mut BackgroundColor, With<Crosshair>>,
    mut text: Single<&mut Text, With<SpeedText>>,
) {
    crosshair.0 = if aim.0.is_some() {
        Color::srgb(0.3, 1.0, 0.4)
    } else {
        Color::srgba(1.0, 1.0, 1.0, 0.5)
    };
    let state = match *grapple {
        Grapple::Idle if player.wall.running_on().is_some() => "wall running",
        Grapple::Idle => "free",
        Grapple::Flying { .. } => "hook out",
        Grapple::Attached { .. } => "swinging",
    };
    let fps = diagnostics
        .get(&bevy::diagnostic::FrameTimeDiagnosticsPlugin::FPS)
        .and_then(|d| d.smoothed())
        .unwrap_or(0.0);
    let online = match net {
        Some(net) => format!("players: {}", net.peer_count() + 1),
        None => "offline".into(),
    };
    let mut hud = format!(
        "{:>3.0} m/s  |  {}  |  knocked down: {}  |  splattered: {}  |  cars wrecked: {}  |  deaths: {}  |  {}  |  {:.0} fps",
        player.vel.length(),
        state,
        knocked.0,
        mayhem.splattered,
        mayhem.wrecked,
        mayhem.deaths,
        online,
        fps
    );
    if let Some(status) = injuries.describe() {
        hud = format!("{status}\n{hud}");
    }
    text.0 = hud;
}
