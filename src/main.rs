//! Grapple City: a low-fi prototype of swinging through a city with a grappling hook.
//!
//! Controls:
//!   Mouse        look around (click the window to capture the mouse)
//!   Esc          pause menu (settings; the game keeps running), see menu.rs
//!   Arrow keys   look around (works even where the mouse can't be captured)
//!   F11          toggle fullscreen
//!   T            talk to the nearest pedestrian (see chat.rs)
//!   Left mouse   fire the grappling hook at the crosshair; hold to stay attached, release to let go
//!   Right mouse  reel the rope in while attached
//!   V / mouse back button  second web, the same as the first; hold to keep it (see web2.rs)
//!   G            get into (steal) a car, bike, plane or helicopter, even one in flight,
//!                or get out (see vehicles.rs)
//!   W A S D      run on the ground, steer in the air, pump your swing while attached
//!   Shift        sprint on the ground
//!   Space        jump; on a wall, wall jump
//!   (wall run)   in the air, move fast along a wall while holding a direction
//!   F / middle   use your weapon: fire, throw or swing (hold for the machine gun)
//!   Tab (hold)   radial weapon selector; move toward a weapon and release
//!   RMB          aim when no web is out; scroll for sniper zoom
//!   R            respawn
//!   M            mute / unmute (see sound.rs)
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
    input::mouse::AccumulatedMouseMotion,
    prelude::*,
    camera::RenderTarget,
    render::{render_resource::{TextureFormat, WgpuFeatures}, settings::WgpuSettings, RenderPlugin},
    window::{CursorGrabMode, CursorOptions, Monitor, PrimaryWindow, WindowMode},
};

mod anim;
mod arsenal;
mod weapon_ui;
mod chat;
mod city;
mod debris;
mod density;
mod facade;
mod injury;
mod interiors;
mod menu;
mod net;
mod pad;
mod pedestrians;
mod settings;
mod shadows;
mod graphics;
mod clouds;
mod sky;
mod sound;
mod streets;
mod traffic;
mod tricks;
mod voices;
mod voxels;
mod wallrun;
mod web2;
mod juice;
mod minimap;
mod foliage;
mod glide;
mod particles;
mod birds;
mod planes;
mod vehicles;
mod police;
mod rubble;
mod ground;
mod lod;
mod tow;
mod weapons;
mod wire;
mod world;
mod regions;
mod riders;

use city::{raycast, City};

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
/// How hard hooking someone pulls them towards you.
const PERSON_YANK: f32 = 12.0;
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
/// Respawns put you on the sidewalk by one of these intersections, chosen at random.
const SPAWN_NODES: [(i32, i32); 10] = [(3, 3), (3, 7), (3, 11), (7, 3), (7, 11), (11, 3), (11, 7), (11, 11), (5, 9), (9, 5)];

/// A random respawn point (where your feet go).
fn random_spawn() -> Vec3 {
    let (x, z) = SPAWN_NODES[rand::random_range(0..SPAWN_NODES.len())];
    streets::sidewalk_corner(IVec2::new(x, z), 0, 0.0)
}

fn main() {
    App::new()
        // A command on something that's already gone (a person, car or cop destroyed
        // earlier the same frame, say) logs a warning rather than crashing the game.
        // With Bevy's "debug" feature (Cargo.toml) the warning names the command.
        .set_error_handler(bevy::ecs::error::warn)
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
            weapons::WeaponsPlugin,
            world::WorldPlugin,
            pad::PadPlugin,
            anim::AnimPlugin,
            sky::SkyPlugin,
            tricks::TricksPlugin,
        ))
        .add_plugins((
            settings::SettingsPlugin,
            menu::MenuPlugin,
            shadows::ShadowsPlugin,
            web2::Web2Plugin,
            juice::JuicePlugin,
            minimap::MinimapPlugin,
            foliage::FoliagePlugin,
            particles::ParticlesPlugin,
            birds::BirdsPlugin,
            planes::PlanesPlugin,
            vehicles::VehiclesPlugin,
            police::PolicePlugin,
            rubble::RubblePlugin,
            ground::GroundPlugin,
            lod::LodPlugin,
        ))
        .add_plugins((
            graphics::GraphicsPlugin,
            clouds::CloudsPlugin,
            sound::SoundPlugin,
            voices::VoicesPlugin,
            chat::ChatPlugin,
            density::DensityPlugin,
            interiors::InteriorsPlugin,
            arsenal::ArsenalPlugin,
            regions::RegionsPlugin,
            glide::GlidePlugin,
            riders::RidersPlugin,
        ))
        .init_resource::<Grapple>()
        .init_resource::<CamRig>()
        .init_resource::<Aim>()
        .init_resource::<RightHand>()
        .init_resource::<MouseLook>()
        .init_resource::<DebugInput>()
        .add_systems(Startup, (setup_render_target, city::setup_city, setup_player, setup_hud).chain())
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
                update_help,
            )
                .chain(),
        )
        .add_systems(Update, tag_pip_limbs)
        // After animations write the bones, so a trick can't bring a lost limb back.
        .add_systems(
            PostUpdate,
            sync_limb_bones
                .after(bevy::app::AnimationSystems)
                .before(bevy::transform::TransformSystems::Propagate),
        )
        .add_observer(tint_pip)
        .add_systems(Update, tow::track.after(grapple_input).after(traffic::drive_cars).before(simulate))
        .add_systems(Update, tow::apply.after(simulate).before(pedestrians::collide))
        .add_systems(Update, tow::apply_remote.run_if(world::hosting).after(tow::apply).before(pedestrians::collide))
        .add_systems(Update, tow::debug_tow.after(grapple_input).before(tow::track))
        .add_systems(Update, planes::debug_planes.after(grapple_input).before(tow::track))
        .add_systems(Update, vehicles::debug_steal.before(grapple_input))
        .add_systems(Update, vehicles::debug_hijack.before(grapple_input))
        .add_systems(Update, police::debug_police)
        .add_systems(Update, ground::debug_crater.before(grapple_input))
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
            *grapple = Grapple::Flying { pos: ptf.translation, target, body: None };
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

#[derive(Component)]
struct Player {
    vel: Vec3,
    grounded: bool,
    /// Velocity of whatever we're standing on (a moving car's roof, or zero).
    ground_vel: Vec3,
    wall: wallrun::WallState,
}

#[derive(Component)]
pub struct PlayerBody;

#[derive(Component)]
struct Rope;

/// The second web's rope and hook (see web2.rs).
#[derive(Component)]
struct ZipStrand;

#[derive(Component)]
struct Hook2;

#[derive(Component)]
struct Hook;

#[derive(Component)]
struct Crosshair;

#[derive(Component)]
struct SpeedText;

/// The controls list, shown with the pause menu (or a one-line hint before the mouse is
/// captured).
#[derive(Component)]
struct HelpText;

const HELP: &str = "Click to capture mouse | Esc: menu | Mouse / arrows: look | LMB hold: grapple | \
     RMB: reel / aim | V / mouse back (hold): second web | WASD: move/pump | Shift: sprint | Space: jump | F / MMB: attack (hold/release bow) | Tab (hold): weapon wheel | Scroll: sniper zoom | G: steal/hijack a car, bike, plane, helicopter or boat | R: respawn | T: talk | M: mute | F11: fullscreen\n\
     Controller: L stick move | R stick look | R2 grapple | L2 second web | Circle reel | X jump | L1/L3 sprint | \
     R1 attack | R3 weapon wheel | Square steal or hijack a vehicle | Triangle respawn | Options menu\n\
     Air tricks (in the air, rope off): Q / D-pad up flip | E / D-pad left or right roll | C / D-pad down twister\n\
     In the air: Z glider (look to steer, down to dive, up to flare) | X parachute (WASD to drift) | again to stow | L3: glider, parachute, stow";
const HINT: &str = "Click to capture the mouse  |  Esc / Options: menu and controls";

#[derive(Resource, Default)]
enum Grapple {
    #[default]
    Idle,
    /// Hook is in flight towards `target`; `pos` is its current position.
    Flying { pos: Vec3, target: Vec3, body: Option<tow::Hooked> },
    /// `body` is set when the hook is in a person or a car rather than a building.
    Attached { anchor: Vec3, length: f32, body: Option<tow::Hooked> },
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

/// Where Pip's right hand is this frame (it holds the rope and your weapon).
#[derive(Resource, Default)]
struct RightHand(Vec3);

/// Where the crosshair currently points, if it is a valid hook target.
#[derive(Resource, Default)]
struct Aim(Option<Vec3>, Option<tow::Body>);

// ---------- setup ----------

fn setup_player(
    mut commands: Commands,
    assets: Res<AssetServer>,
    target: Res<SceneTarget>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let parts = AvatarParts {
        pip: assets.load(GltfAssetLabel::Scene(0).from_asset(PIP_MODEL)),
        leg: meshes.add(Capsule3d::new(0.10, 0.45)),
        arm: meshes.add(Capsule3d::new(0.075, 0.45)),
        limb_mat: materials.add(PIP_SKIN),
        torso_piece: meshes.add(Sphere::new(0.4).mesh().ico(1).unwrap()),
        head_piece: meshes.add(Sphere::new(0.36).mesh().ico(1).unwrap()),
        eye_piece: meshes.add(Sphere::new(0.13).mesh().ico(0).unwrap()),
        belly_mat: materials.add(Color::srgb(0.90, 0.78, 0.48)),
        eye_mat: materials.add(Color::srgb(1.0, 0.62, 0.04)),
        rope: meshes.add(Cylinder::new(0.07, 1.0)),
        hook: meshes.add(Sphere::new(0.25)),
        dark: materials.add(Color::srgb(0.12, 0.12, 0.15)),
        rope_mat: materials.add(StandardMaterial {
            base_color: Color::srgb(0.95, 0.92, 0.80),
            unlit: true,
            ..default()
        }),
    };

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
                .with_children(|b| spawn_avatar(b, &parts, None));
        });

    commands.spawn((
        Rope,
        Mesh3d(parts.rope.clone()),
        MeshMaterial3d(parts.rope_mat.clone()),
        Transform::default(),
        Visibility::Hidden,
    ));
    commands.spawn((
        ZipStrand,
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
    commands.spawn((
        Hook2,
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
            far: 3000.0,
            ..default()
        }),
        DistanceFog {
            color: Color::srgb(0.62, 0.72, 0.82),
            falloff: FogFalloff::Linear {
                start: 380.0,
                end: 1500.0,
            },
            ..default()
        },
        Transform::from_translation(SPAWN + Vec3::new(0.0, 3.0, 7.0)),
        // Sounds out in the world are heard from the camera (see sound.rs).
        SpatialListener::new(1.0),
    ));
}

/// Meshes and materials for a runner, shared by the local player and remote ones.
#[derive(Resource)]
struct AvatarParts {
    /// Pip the frog (assets/pip.glb, made in art/pip.blend): a rigged, skinned model.
    pip: Handle<WorldAsset>,
    /// Pip's limbs are bones rather than separate meshes, so a lost limb flies off as
    /// one of these capsules instead.
    leg: Handle<Mesh>,
    arm: Handle<Mesh>,
    limb_mat: Handle<StandardMaterial>,
    /// When Pip dies he comes apart into these low-poly lumps.
    torso_piece: Handle<Mesh>,
    head_piece: Handle<Mesh>,
    eye_piece: Handle<Mesh>,
    belly_mat: Handle<StandardMaterial>,
    eye_mat: Handle<StandardMaterial>,
    rope: Handle<Mesh>,
    hook: Handle<Mesh>,
    dark: Handle<StandardMaterial>,
    rope_mat: Handle<StandardMaterial>,
}

const PIP_MODEL: &str = "pip.glb";
/// Pip is modelled 1.65 m tall; this makes him about as tall as the collider.
const PIP_SCALE: f32 = 1.15;
/// Pip's skin colour, matching the model's "Pip_Skin" material.
const PIP_SKIN: Color = Color::srgb(0.02, 0.36, 0.30);
/// The bones whose loss takes the whole arm or leg with them.
const PIP_LIMB_BONES: [(&str, u8); 4] = [
    ("thigh.L", injury::LEFT_LEG),
    ("thigh.R", injury::RIGHT_LEG),
    ("upper_arm.L", injury::LEFT_ARM),
    ("upper_arm.R", injury::RIGHT_ARM),
];

/// On a remote player's model: recolour Pip's skin so players can tell each other apart.
#[derive(Component)]
struct PipTint(Color);

/// Spawns a runner's model under `b`, centred on the collider. `tint` recolours the skin.
/// Where Pip's model sits inside a player's body entity: feet at the bottom of the
/// collider; the model faces +Z, the body faces -Z.
fn pip_model_transform() -> Transform {
    Transform {
        translation: Vec3::Y * -PLAYER_RADIUS,
        rotation: Quat::from_rotation_y(std::f32::consts::PI),
        scale: Vec3::splat(PIP_SCALE),
    }
}

/// Where the rope leaves Pip: the right hand, given the body entity's world transform.
/// Before the model has loaded, a point above the middle of the body instead.
fn pip_hand(body_world: &Transform, avatar: Option<&anim::PipAvatar>) -> Vec3 {
    match avatar.and_then(|a| a.hand_local) {
        Some(hand) => body_world.mul_transform(pip_model_transform()).transform_point(hand),
        None => body_world.translation + Vec3::Y * 0.9,
    }
}

fn spawn_avatar(b: &mut ChildSpawnerCommands, parts: &AvatarParts, tint: Option<Color>) {
    let mut model = b.spawn((
        WorldAssetRoot(parts.pip.clone()),
        pip_model_transform(),
        anim::PipAvatar::default(),
    ));
    if let Some(color) = tint {
        model.insert(PipTint(color));
    }
}

/// Once a Pip model has spawned, mark its limb bones so injuries can find them.
fn tag_pip_limbs(mut commands: Commands, bones: Query<(Entity, &Name), Added<Name>>) {
    for (entity, name) in &bones {
        if let Some(&(_, limb)) = PIP_LIMB_BONES.iter().find(|(bone, _)| name.as_str() == *bone) {
            commands.entity(entity).insert((injury::Limb(limb), Visibility::Inherited));
        }
    }
}

/// Hiding a skinned limb doesn't hide its vertices, so the injury code's "hide this limb"
/// shrinks the bone (and everything below it) to nothing instead. Runs every frame,
/// after animation, because trick clips key the bones' scale too.
fn sync_limb_bones(mut bones: Query<(&Visibility, &mut Transform), With<injury::Limb>>) {
    for (vis, mut tf) in &mut bones {
        if *vis == Visibility::Hidden {
            tf.scale = Vec3::splat(1e-4);
        } else if tf.scale.x < 0.01 {
            tf.scale = Vec3::ONE;
        }
    }
}

/// Give a remote player's Pip its own skin colour.
fn tint_pip(
    ready: On<bevy::world_serialization::WorldInstanceReady>,
    tints: Query<&PipTint>,
    children: Query<&Children>,
    mut meshes: Query<(&mut MeshMaterial3d<StandardMaterial>, &bevy::gltf::GltfMaterialName)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let Ok(tint) = tints.get(ready.entity) else {
        return;
    };
    let mut skin = None;
    for e in children.iter_descendants(ready.entity) {
        let Ok((mut mat, name)) = meshes.get_mut(e) else {
            continue;
        };
        if name.0 != "Pip_Skin" {
            continue;
        }
        let tinted = skin
            .get_or_insert_with(|| {
                let mut m = materials.get(&mat.0).cloned().unwrap_or_default();
                m.base_color = tint.0;
                materials.add(m)
            })
            .clone();
        mat.0 = tinted;
    }
}

/// True if `e` is somewhere below `root` in the hierarchy.
fn is_under(e: Entity, root: Entity, parents: &Query<&ChildOf>) -> bool {
    parents.iter_ancestors(e).any(|a| a == root)
}

/// Pip coming apart: a torso, head, eyes and whichever limbs are still on, flung from
/// where `body` is. Returns the pieces, torso first (the camera follows it).
fn pip_pieces<R: rand::Rng>(
    commands: &mut Commands,
    parts: &AvatarParts,
    body: &GlobalTransform,
    limbs_left: impl Iterator<Item = u8>,
    vel: Vec3,
    spread: f32,
    rng: &mut R,
) -> Vec<Entity> {
    let (rot, at) = (body.rotation(), body.translation());
    let mut spawn = |mesh: &Handle<Mesh>, mat: &Handle<StandardMaterial>, offset: Vec3, rng: &mut R| {
        let kick = Vec3::new(rng.random_range(-1.0..1.0), rng.random_range(-0.3..1.0), rng.random_range(-1.0..1.0));
        let tf = Transform::from_translation(at + rot * offset).with_rotation(rot);
        debris::spawn_piece(commands, mesh.clone(), mat.clone(), tf, vel + kick * spread, 0.3, rng)
    };
    let mut pieces = vec![
        spawn(&parts.torso_piece, &parts.belly_mat, Vec3::new(0.0, -0.05, 0.0), rng),
        spawn(&parts.head_piece, &parts.limb_mat, Vec3::new(0.0, 0.55, 0.0), rng),
        spawn(&parts.eye_piece, &parts.eye_mat, Vec3::new(-0.2, 0.8, -0.1), rng),
        spawn(&parts.eye_piece, &parts.eye_mat, Vec3::new(0.2, 0.8, -0.1), rng),
    ];
    for limb in limbs_left {
        let (mesh, offset) = match limb {
            injury::LEFT_LEG => (&parts.leg, Vec3::new(-0.22, -0.55, 0.0)),
            injury::RIGHT_LEG => (&parts.leg, Vec3::new(0.22, -0.55, 0.0)),
            injury::LEFT_ARM => (&parts.arm, Vec3::new(-0.5, 0.15, 0.0)),
            _ => (&parts.arm, Vec3::new(0.5, 0.15, 0.0)),
        };
        pieces.push(spawn(mesh, &parts.limb_mat, offset, rng));
    }
    pieces
}

/// A lost limb flies off as a skin-coloured capsule (Pip's limbs aren't separate meshes).
fn limb_debris(
    commands: &mut Commands,
    parts: &AvatarParts,
    limb: u8,
    at: &GlobalTransform,
    vel: Vec3,
    rng: &mut impl rand::Rng,
) {
    let mesh = if limb <= injury::RIGHT_LEG { parts.leg.clone() } else { parts.arm.clone() };
    let spot = Transform::from_translation(at.translation()).with_rotation(at.rotation());
    let kick = Vec3::new(rng.random_range(-1.0..1.0), rng.random_range(0.0..1.0), rng.random_range(-1.0..1.0)) * 5.0;
    debris::spawn_piece(commands, mesh, parts.limb_mat.clone(), spot, vel + kick, 0.2, rng);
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
        HelpText,
        Text::new(HINT),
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

// ---------- systems ----------

fn capture_mouse(
    mut cursor: Single<&mut CursorOptions, With<PrimaryWindow>>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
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
    // Esc opens the pause menu, which lets go of the mouse itself (menu.rs).
    if !window.focused {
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
    settings: Res<settings::Settings>,
    wheel: Res<arsenal::Wheel>,
    scope: Res<weapon_ui::Scope>,
) {
    let dt = time.delta_secs();
    // While the weapon wheel is open the mouse and right stick choose a weapon instead.
    let pointing = !wheel.open;
    let mut turn = Vec2::ZERO; // radians: x = yaw left, y = pitch up

    // Arrow keys always work.
    let axis = |neg: KeyCode, pos: KeyCode| keys.pressed(pos) as i32 as f32 - keys.pressed(neg) as i32 as f32;
    turn.x += axis(KeyCode::ArrowRight, KeyCode::ArrowLeft) * KEY_LOOK_SPEED * dt;
    turn.y += axis(KeyCode::ArrowDown, KeyCode::ArrowUp) * KEY_LOOK_SPEED * dt;

    // Right stick, with a squared response for fine aiming near the centre.
    let invert = if settings.invert_y { -1.0 } else { 1.0 };
    let stick = if pointing { pad.look * pad.look.length() } else { Vec2::ZERO };
    turn.x -= stick.x * PAD_LOOK_SPEED * settings.pad_look * dt;
    turn.y += stick.y * PAD_LOOK_SPEED * settings.pad_look * invert * dt;

    let cursor_pos = window.cursor_position();
    if look.captured && pointing {
        // Prefer raw mouse motion; fall back to how far the cursor moved.
        let mut delta = motion.delta;
        if delta == Vec2::ZERO {
            if let (Some(now), Some(before)) = (cursor_pos, look.last_cursor) {
                delta = now - before;
            }
        }
        turn -= delta * Vec2::new(1.0, invert) * MOUSE_SENS * settings.mouse_sens;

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

    if !pointing { turn = Vec2::ZERO; }
    if let Some(fov) = scope.fov() { turn *= (fov / settings.fov).clamp(0.025, 1.0); }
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
    cars: Query<(Entity, &Transform), With<traffic::Car>>,
    peds: Query<(Entity, &Transform), With<pedestrians::Pedestrian>>,
    props: Query<(Entity, &Transform, &tow::Grabbable)>,
    mut aim: ResMut<Aim>,
) {
    let origin = camera.translation;
    let dir = camera.forward().as_vec3();
    let reach = HOOK_RANGE + origin.distance(player.translation);
    let wall = raycast(&city, origin, dir, reach);
    // People and cars in front of the wall take the hook instead. Not ones right by the
    // camera (between it and you), though.
    let near = origin.distance(player.translation);
    let body = tow::raycast_bodies(origin, dir, wall.unwrap_or(reach), &cars, &peds, &props).filter(|(t, _)| *t > near);
    let (t, body) = match (wall, body) {
        (_, Some((t, b))) => (Some(t), Some(b)),
        (w, None) => (w, None),
    };
    let hit = t.map(|t| origin + dir * t).filter(|hit| hit.distance(player.translation) <= HOOK_RANGE);
    *aim = Aim(hit, body.filter(|_| hit.is_some()));
}

fn grapple_input(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    pad: Res<pad::Pad>,
    look: Res<MouseLook>,
    aim: Res<Aim>,
    wheel: Res<arsenal::Wheel>,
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
    if fire && !wheel.open && inj.arms() > 0 {
        if let Some(target) = aim.0 {
            *grapple = Grapple::Flying {
                pos: tf.translation + Vec3::Y * 0.8,
                target,
                body: aim.1.map(tow::Hooked::new),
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
    mut commands: Commands,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    pad: Res<pad::Pad>,
    city: Res<City>,
    cars: Res<traffic::CarColliders>,
    rig: Res<CamRig>,
    mut debug: ResMut<DebugInput>,
    mut grapple: ResMut<Grapple>,
    mut grapple2: ResMut<web2::Grapple2>,
    mut impacts: ResMut<injury::Impacts>,
    mut car_hits: ResMut<traffic::CarHits>,
    player: Single<(&mut Player, &mut Transform, &injury::Injuries)>,
    riding: Res<vehicles::Riding>,
    mut gear: ResMut<glide::Gear>,
) {
    let (mut p_ref, mut tf, inj) = player.into_inner();
    if inj.is_dead() {
        return;
    }
    let p: &mut Player = &mut p_ref;
    let dt_total = time.delta_secs().min(0.1);

    // In a vehicle: only the ropes. vehicles.rs moves us with it, and passes on what
    // the ropes did.
    if riding.0.is_some() {
        let reeling = mouse.pressed(MouseButton::Right) || pad.reel;
        let steps = (dt_total / SUBSTEP).ceil().max(1.0) as usize;
        let dt = dt_total / steps as f32;
        for _ in 0..steps {
            let mut pos = tf.translation;
            for g in [&mut *grapple, &mut grapple2.0] {
                hook_flight(g, pos, p, dt);
                let pull = rope_forces(g, pos, Vec3::ZERO, reeling, p, dt);
                pos += p.vel * dt;
                rope_constraint(g, &mut pos, p, pull);
                pos -= p.vel * dt;
            }
            tf.translation = pos;
        }
        return;
    }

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
                sound::play(&mut commands, sound::Sfx::Jump, None, 0.35);
            }
        } else if matches!(*grapple, Grapple::Idle)
            && matches!(grapple2.0, Grapple::Idle)
            && p.wall.try_jump(&mut p.vel, input)
        {
            sound::play(&mut commands, sound::Sfx::Jump, None, 0.45);
        }
    }

    let steps = (dt_total / SUBSTEP).ceil().max(1.0) as usize;
    let dt = dt_total / steps as f32;

    for _ in 0..steps {
        let mut pos = tf.translation;
        // Both webs work the same way (see web2.rs for the second).
        let mut ropes = [&mut *grapple, &mut grapple2.0];

        for g in ropes.iter_mut() {
            hook_flight(g, pos, p, dt);
        }

        // Forces
        let attached = ropes.iter().filter(|g| matches!(***g, Grapple::Attached { .. })).count();
        if attached > 0 {
            p.wall.clear_block();
        }
        // (No wall running under a glider or parachute.)
        let gravity_scale = p.wall.update(&mut p.vel, input, dt, !p.grounded, attached > 0 || gear.is_out());
        p.vel.y -= GRAVITY * gravity_scale * dt;
        let mut pull = [0.0; 2];
        if attached > 0 {
            for (g, pull) in ropes.iter_mut().zip(pull.iter_mut()) {
                *pull = rope_forces(g, pos, input / attached as f32, reeling, p, dt);
            }
        } else if p.grounded {
            let speed = if keys.pressed(KeyCode::ShiftLeft) || pad.sprint {
                SPRINT_SPEED
            } else {
                RUN_SPEED
            } * inj.run_factor();
            let speed = if regions::water_at(pos) && pos.y < regions::WATER + 1.0 { speed * 0.5 } else { speed };
            let target = input * speed + Vec3::new(p.ground_vel.x, 0.0, p.ground_vel.z);
            let horiz = Vec3::new(p.vel.x, 0.0, p.vel.z);
            let new = horiz.lerp(target, (12.0 * dt).min(1.0));
            p.vel.x = new.x;
            p.vel.z = new.z;
        } else if gear.is_out() {
            // Under a glider or parachute (see glide.rs).
            gear.step(&mut p.vel, input, rig.yaw, rig.pitch, dt);
        } else if p.wall.running_on().is_none() {
            // (Steering on a wall is handled by the wall run.)
            p.vel += input * AIR_CONTROL * dt;
        }
        p.vel *= 1.0 - AIR_DRAG * dt;
        p.vel = p.vel.clamp_length_max(MAX_SPEED);

        pos += p.vel * dt;

        for (g, pull) in ropes.iter_mut().zip(pull) {
            rope_constraint(g, &mut pos, p, pull);
        }

        // Collisions: sphere vs. buildings, cars and ground.
        p.grounded = false;
        p.ground_vel = Vec3::ZERO;
        for &(min, max) in city.boxes_near(pos) {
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
        let ground = streets::ground_height(pos) + PLAYER_RADIUS;
        let floor = if regions::water_at(pos) { ground.max(regions::WATER + 0.45) } else { ground };
        if pos.y < floor {
            pos.y = floor;
            if floor == ground {
                impacts.record(-p.vel.y, injury::Surface::Landing);
            }
            p.vel.y = p.vel.y.max(0.0);
            p.grounded = true;
        }
        p.wall.probe(pos, &city, dt, !p.grounded);

        tf.translation = pos;
    }
}

/// Moves a hook in flight along, and attaches it when it gets there.
fn hook_flight(grapple: &mut Grapple, pos: Vec3, p: &mut Player, dt: f32) {
    let Grapple::Flying { pos: hook, target, mut body } = *grapple else {
        return;
    };
    let to = target - hook;
    let step = HOOK_SPEED * dt;
    if to.length() > step {
        *grapple = Grapple::Flying { pos: hook + to.normalize() * step, target, body };
        return;
    }
    let length = pos.distance(target);
    let dir = (target - pos).normalize_or_zero();
    match &mut body {
        // Hooking someone yanks them off their feet, towards you.
        Some(h) if h.body.kind == tow::Kind::Person => {
            let yank = -dir * PERSON_YANK + Vec3::Y * 6.0;
            h.vel += yank;
            h.tug += yank;
        }
        Some(_) => {}
        None if p.grounded => {
            // Yank: launch off the street towards the anchor.
            p.vel += dir * GROUND_YANK;
            p.vel.y = p.vel.y.max(8.0);
            p.grounded = false;
        }
        None => {}
    }
    *grapple = Grapple::Attached { anchor: target, length, body };
}

/// Pumping and reeling on an attached rope. Returns how fast it's being reeled in.
fn rope_forces(grapple: &mut Grapple, pos: Vec3, input: Vec3, reeling: bool, p: &mut Player, dt: f32) -> f32 {
    let Grapple::Attached { ref mut anchor, ref mut length, ref body } = *grapple else {
        return 0.0;
    };
    // Whoever the hook is in keeps moving.
    if let Some(h) = body {
        *anchor += h.vel * dt;
    }
    let rope_dir = (*anchor - pos).normalize_or_zero();
    // Pump: push perpendicular to the rope.
    let pump = input - rope_dir * input.dot(rope_dir);
    p.vel += pump * SWING_PUMP * dt;
    // Rope too long to swing (the bottom of the arc would be below the street)?
    // Take up the slack automatically so you always swing clear of the ground.
    // (Not on a rope to a person or car: that's for dragging them about.)
    let max_len = (anchor.y - GROUND_CLEARANCE).max(MIN_ROPE);
    let pull_speed = if body.is_none() && *length > max_len {
        AUTO_REEL_SPEED
    } else if reeling {
        REEL_SPEED
    } else {
        0.0
    };
    *length = (*length - pull_speed * dt).max(MIN_ROPE);
    pull_speed
}

/// Rope constraint: an inextensible rope only pulls, never pushes. Tied to a building it
/// moves only you; tied to a person or a car it moves both ends, the lighter more (see
/// tow.rs).
fn rope_constraint(grapple: &mut Grapple, pos: &mut Vec3, p: &mut Player, pull_speed: f32) {
    let Grapple::Attached { ref mut anchor, length, ref mut body } = *grapple else {
        return;
    };
    let d = *pos - *anchor;
    let dist = d.length();
    if dist <= length {
        return;
    }
    let n = d / dist;
    let share = body.map_or(1.0, |h| h.share);
    let excess = dist - length;
    *pos -= n * excess * share;
    let dx = n * excess * (1.0 - share);
    *anchor += dx;
    // The relative speed along the rope to take out (it's stretching) or put in (a taut
    // rope being reeled pulls the ends together at least at reel speed).
    let other_vel = body.map_or(Vec3::ZERO, |h| h.vel);
    let outward = (p.vel - other_vel).dot(n);
    let mut fix = outward.max(0.0);
    if pull_speed > 0.0 && length > MIN_ROPE {
        fix = fix.max(outward + pull_speed);
    }
    p.vel -= n * fix * share;
    if let Some(h) = body.as_mut() {
        let dv = n * fix * (1.0 - share);
        h.vel += dv;
        h.tug += dv;
        h.pull += dx;
    }
}

fn update_camera(
    time: Res<Time>,
    city: Res<City>,
    mut rig: ResMut<CamRig>,
    player: Single<(&Transform, &Player), Without<Camera3d>>,
    camera: Single<(&mut Transform, &mut Projection, &mut DistanceFog), With<Camera3d>>,
    shake: Res<weapons::Shake>,
    juice: Res<juice::Juice>,
    settings: Res<settings::Settings>,
    riding: Res<vehicles::Riding>,
    scope: Res<weapon_ui::Scope>,
) {
    let (ptf, p) = *player;
    let (mut ctf, mut proj, mut fog) = camera.into_inner();
    let dt = time.delta_secs();

    let speed = p.vel.length();
    let mut want_dist = 7.0
        + (speed / MAX_SPEED).min(1.0) * 6.0
        + match riding.info().map(|r| r.kind) {
            Some(vehicles::RIDE_CAR | vehicles::RIDE_BOAT) => 4.0,
            Some(vehicles::RIDE_BIKE) => 1.5,
            Some(vehicles::RIDE_HELI) => 10.0,
            Some(_) => 16.0,
            None => 0.0,
        };
    if scope.active { want_dist = 3.0; }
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
    let pivot = ptf.translation + Vec3::Y * (1.2 + juice.dip);
    let back = rot * Vec3::Z;
    // Pull the camera in front of any building between it and the player.
    let dist = raycast(&city, pivot, back, rig.distance)
        .map(|t| (t - 0.4).max(0.5))
        .unwrap_or(rig.distance);
    let mut cam_pos = pivot + back * dist;
    if scope.active && !scope.sniper() {
        let shoulder = rot * Vec3::X;
        let room = raycast(&city,cam_pos,shoulder,0.8).map_or(0.8,|t| (t-0.15).max(0.0));
        cam_pos += shoulder*room;
    }
    if scope.sniper() {
        let forward = -back;
        let eye = ptf.translation + Vec3::Y * 1.2;
        let offset = raycast(&city,eye,forward,0.65).map_or(0.65,|t| (t-0.1).max(0.0));
        cam_pos = eye + forward * offset;
    }
    cam_pos.y = cam_pos.y.max(streets::ground_height(cam_pos) + 0.3);

    // Explosions shake the camera.
    let jolt = shake.0 * shake.0;
    let t = time.elapsed_secs() * 40.0;
    cam_pos += Vec3::new(t.sin(), (t * 1.3).cos(), (t * 0.7).sin()) * jolt * 0.5;
    ctf.translation = cam_pos;
    ctf.rotation = rot * Quat::from_rotation_x(juice.kick) * Quat::from_rotation_z((t * 0.9).sin() * jolt * 0.03);

    fog.falloff = if scope.sniper() {
        FogFalloff::Linear { start: 650.0, end: 2200.0 }
    } else { FogFalloff::Linear { start: 380.0, end: 1500.0 } };
    // Widen the field of view with speed for a sense of velocity.
    if let Projection::Perspective(ref mut persp) = *proj {
        let want_fov = scope.fov().unwrap_or(settings.fov + 30.0 * (speed / MAX_SPEED).powf(1.3)).to_radians();
        persp.fov += (want_fov - persp.fov) * (if scope.active { 12.0 } else { 4.0 } * dt).min(1.0);
    }
}

fn update_visuals(
    time: Res<Time>,
    grapple: Res<Grapple>,
    grapple2: Res<web2::Grapple2>,
    rig: Res<CamRig>,
    player: Single<(&Transform, &Player)>,
    mut body: Single<&mut Transform, (With<PlayerBody>, Without<Player>)>,
    mut rope: Single<
        (&mut Transform, &mut Visibility),
        (With<Rope>, Without<ZipStrand>, Without<Player>, Without<PlayerBody>),
    >,
    mut strand: Single<
        (&mut Transform, &mut Visibility),
        (With<ZipStrand>, Without<Rope>, Without<Hook>, Without<Player>, Without<PlayerBody>),
    >,
    mut hook: Single<
        (&mut Transform, &mut Visibility),
        (With<Hook>, Without<Rope>, Without<ZipStrand>, Without<Player>, Without<PlayerBody>),
    >,
    mut hook2: Single<
        (&mut Transform, &mut Visibility),
        (With<Hook2>, Without<Hook>, Without<Rope>, Without<ZipStrand>, Without<Player>, Without<PlayerBody>),
    >,
    avatar: Query<&anim::PipAvatar>,
    body_children: Single<&Children, With<PlayerBody>>,
    mut hand: ResMut<RightHand>,
    gear: Res<glide::Gear>,
) {
    let (ptf, p) = *player;

    // Body orientation: lean along the rope while swinging, face the motion otherwise.
    let up = match *grapple {
        Grapple::Attached { anchor, .. } => match grapple2.0 {
            // Hanging from two ropes: lean towards the point between them.
            Grapple::Attached { anchor: a2, .. } => ((anchor + a2) * 0.5 - ptf.translation).normalize_or(Vec3::Y),
            _ => (anchor - ptf.translation).normalize_or(Vec3::Y),
        },
        _ if matches!(grapple2.0, Grapple::Attached { .. }) => {
            (web2::hook_end(&grapple2.0).unwrap() - ptf.translation).normalize_or(Vec3::Y)
        }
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
    // Under a hang glider Pip lies forward in the harness, head first.
    let up = if gear.canopy == glide::Canopy::Glider { (Vec3::Y * 0.6 + facing).normalize() } else { up };
    let side = facing.cross(up).normalize_or(Vec3::X);
    let fwd = up.cross(side);
    let target = Transform::default().looking_to(fwd, up).rotation;
    let t = (10.0 * time.delta_secs()).min(1.0);
    body.rotation = body.rotation.slerp(target, t);

    // The grappling rope and hook come out of Pip's (animated) right hand. The second web
    // does too when it's the only one out; alongside the first, it comes from the left.
    let pip = body_children.iter().find_map(|c| avatar.get(c).ok());
    let body_world = ptf.mul_transform(**body);
    let right_hand = pip_hand(&body_world, pip);
    hand.0 = right_hand;
    let hook_pos = match *grapple {
        Grapple::Idle => None,
        Grapple::Flying { pos, .. } => Some(pos),
        Grapple::Attached { anchor, .. } => Some(anchor),
    };
    if let Some(end) = hook_pos {
        *rope.1 = Visibility::Visible;
        *rope.0 = rope_transform(right_hand, end);
        *hook.1 = Visibility::Visible;
        hook.0.translation = end;
    } else {
        *rope.1 = Visibility::Hidden;
        *hook.1 = Visibility::Hidden;
    }
    if let Some(end) = web2::hook_end(&grapple2.0) {
        *hook2.1 = Visibility::Visible;
        hook2.0.translation = end;
        let hand = if hook_pos.is_none() {
            right_hand
        } else {
            // Mirror the right hand across Pip's middle (the model is symmetrical).
            let mirrored = pip.and_then(|a| a.hand_local).map(|h| Vec3::new(-h.x, h.y, h.z));
            mirrored.map_or(right_hand, |h| body_world.mul_transform(pip_model_transform()).transform_point(h))
        };
        *strand.1 = Visibility::Visible;
        *strand.0 = rope_transform(hand, end);
    } else {
        *strand.1 = Visibility::Hidden;
        *hook2.1 = Visibility::Hidden;
    }
}

fn update_hud(
    aim: Res<Aim>,
    grapple: Res<Grapple>,
    grapple2: Res<web2::Grapple2>,
    player: Single<&Player>,
    knocked: Res<pedestrians::KnockCount>,
    mayhem: Res<debris::Mayhem>,
    injuries: Single<&injury::Injuries>,
    net: Option<Res<net::Net>>,
    tricks: Res<tricks::TrickState>,
    diagnostics: Res<bevy::diagnostic::DiagnosticsStore>,
    mut crosshair: Single<&mut BackgroundColor, With<Crosshair>>,
    mut text: Single<&mut Text, (With<SpeedText>, Without<HelpText>)>,
    menu: Res<menu::Menu>,
    scope: Res<weapon_ui::Scope>,
    wheel: Res<arsenal::Wheel>,
) {
    crosshair.0 = if scope.active || wheel.open { Color::NONE } else if aim.0.is_some() {
        Color::srgb(0.3, 1.0, 0.4)
    } else {
        Color::srgba(1.0, 1.0, 1.0, 0.5)
    };
    let state = match *grapple {
        Grapple::Idle if player.wall.running_on().is_some() => "wall running",
        Grapple::Idle => "free",
        Grapple::Flying { .. } => "hook out",
        Grapple::Attached { body: Some(h), .. } => h.label(),
        Grapple::Attached { .. } => "swinging",
    };
    let state = match grapple2.0 {
        Grapple::Idle => state.to_string(),
        _ => format!("{state} + second web"),
    };
    let fps = diagnostics
        .get(&bevy::diagnostic::FrameTimeDiagnosticsPlugin::FPS)
        .and_then(|d| d.smoothed())
        .unwrap_or(0.0);
    let online = match net {
        Some(net) => format!("players: {}", net.peer_count() + 1),
        None => "offline".into(),
    };
    // The stats line only shows with the pause menu; trick and injury news always do.
    let mut hud = if !menu.open {
        String::new()
    } else {
        format!(
        "{:>3.0} m/s  |  {}  |  tricks: {}  |  knocked down: {}  |  splattered: {}  |  cars wrecked: {}  |  birds: {}  |  deaths: {}  |  {}  |  {:.0} fps",
        player.vel.length(),
        state,
        tricks.count,
        knocked.0,
        mayhem.splattered,
        mayhem.wrecked,
        mayhem.birds,
        mayhem.deaths,
        online,
        fps
        )
    };
    if let Some(status) = injuries.describe() {
        hud = format!("{status}\n{hud}");
    }
    if let Some((name, _)) = tricks.banner {
        hud = format!("*** {name} ***\n{hud}");
    }
    text.0 = hud.trim_end().to_string();
}

/// The controls list shows with the pause menu. Otherwise just a hint, until the mouse is
/// captured or a controller is plugged in.
fn update_help(
    menu: Res<menu::Menu>,
    look: Res<MouseLook>,
    gamepads: Query<(), With<Gamepad>>,
    help: Single<(&mut Text, &mut Visibility), (With<HelpText>, Without<SpeedText>)>,
) {
    let (mut text, mut vis) = help.into_inner();
    let want = if menu.open {
        Some(HELP)
    } else if !look.captured && gamepads.is_empty() {
        Some(HINT)
    } else {
        None
    };
    *vis = if want.is_some() { Visibility::Inherited } else { Visibility::Hidden };
    if let Some(want) = want {
        if text.0 != want {
            text.0 = want.to_string();
        }
    }
}
