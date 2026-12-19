//! Air tricks: three goofy animations made in Blender (art/pip.blend) and shipped in
//! assets/pip.glb. You can only pull one off in mid-air with no rope out and no wall
//! under your feet, and only one at a time.
//!
//!   Q / Square    Lily Pad Flip    tucked front flip that ends in a ta-da
//!   E / Circle    Starfish Roll    splayed-out barrel roll, flutter-kicking
//!   F / R1        Tadpole Twister  double pirouette, flapping like a bird
//!
//! Land mid-trick and Pip rushes through the rest of it.

use bevy::{gltf::Gltf, prelude::*};

use crate::{injury::Injuries, is_under, pad::Pad, Grapple, Player, PlayerBody, PIP_MODEL};

/// (glTF animation name, what the HUD shouts, keyboard key)
pub const TRICKS: [(&str, &str, KeyCode); 3] = [
    ("LilyPadFlip", "LILY PAD FLIP!", KeyCode::KeyQ),
    ("StarfishRoll", "STARFISH ROLL!", KeyCode::KeyE),
    ("TadpoleTwister", "TADPOLE TWISTER!", KeyCode::KeyF),
];
/// How much faster the rest of a trick plays if you land in the middle of it.
const LANDING_RUSH: f32 = 3.0;
/// How long the trick's name stays on screen.
const BANNER_TIME: f32 = 1.4;

pub struct TricksPlugin;

impl Plugin for TricksPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TrickState>()
            .add_systems(Startup, load_tricks)
            .add_systems(Update, (build_graph, attach_graph, do_tricks).chain().after(crate::simulate))
            .add_systems(Update, debug_tricks.before(do_tricks).after(crate::simulate));
    }
}

/// Pip's glTF, and once it's loaded, an animation graph with one node per trick.
#[derive(Resource)]
struct TrickClips {
    gltf: Handle<Gltf>,
    graph: Option<Handle<AnimationGraph>>,
    nodes: Vec<AnimationNodeIndex>,
    failed: bool,
}

#[derive(Resource, Default)]
pub struct TrickState {
    active: Option<AnimationNodeIndex>,
    /// The latest trick's name and how long it has left on screen.
    pub banner: Option<(&'static str, f32)>,
    pub count: u32,
    /// A trick asked for by the autopilot test, as if its button were pressed.
    request: Option<usize>,
}

fn load_tricks(mut commands: Commands, assets: Res<AssetServer>) {
    commands.insert_resource(TrickClips {
        gltf: assets.load(PIP_MODEL),
        graph: None,
        nodes: Vec::new(),
        failed: false,
    });
}

fn build_graph(mut clips: ResMut<TrickClips>, gltfs: Res<Assets<Gltf>>, mut graphs: ResMut<Assets<AnimationGraph>>) {
    if clips.graph.is_some() || clips.failed {
        return;
    }
    let Some(gltf) = gltfs.get(&clips.gltf) else {
        return;
    };
    let found: Option<Vec<Handle<AnimationClip>>> =
        TRICKS.iter().map(|(name, ..)| gltf.named_animations.get(*name).cloned()).collect();
    let Some(found) = found else {
        warn!("tricks: {PIP_MODEL} is missing some of {:?}; tricks are off", TRICKS.map(|t| t.0));
        clips.failed = true;
        return;
    };
    let (graph, nodes) = AnimationGraph::from_clips(found);
    clips.graph = Some(graphs.add(graph));
    clips.nodes = nodes;
}

/// Every Pip (local or remote) gets the trick graph on its animation player.
fn attach_graph(
    mut commands: Commands,
    clips: Res<TrickClips>,
    players: Query<Entity, (With<AnimationPlayer>, Without<AnimationGraphHandle>)>,
) {
    let Some(graph) = &clips.graph else {
        return;
    };
    for e in &players {
        commands.entity(e).insert(AnimationGraphHandle(graph.clone()));
    }
}

fn do_tricks(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    pad: Res<Pad>,
    grapple: Res<Grapple>,
    clips: Res<TrickClips>,
    mut state: ResMut<TrickState>,
    player: Single<(&Player, &Injuries)>,
    body: Single<Entity, With<PlayerBody>>,
    parents: Query<&ChildOf>,
    mut anim_players: Query<(Entity, &mut AnimationPlayer)>,
) {
    if let Some((_, t)) = state.banner.as_mut() {
        *t -= time.delta_secs();
        if *t <= 0.0 {
            state.banner = None;
        }
    }
    let (p, inj) = *player;
    let Some((_, mut anim)) = anim_players.iter_mut().find(|(e, _)| is_under(*e, *body, &parents)) else {
        return;
    };

    // A trick in progress: finish it, or hurry it along if we've landed.
    if let Some(node) = state.active {
        match anim.animation_mut(node) {
            Some(a) if !a.is_finished() => {
                if p.grounded {
                    a.set_speed(LANDING_RUSH);
                }
                return;
            }
            _ => state.active = None,
        }
    }

    let requested = state.request.take();
    let wanted = (0..TRICKS.len()).find(|&i| keys.just_pressed(TRICKS[i].2) || pad.trick[i] || requested == Some(i));
    let Some(i) = wanted else {
        return;
    };
    let in_the_air = !p.grounded && p.wall.running_on().is_none();
    let not_webbing = matches!(*grapple, Grapple::Idle);
    if !in_the_air || !not_webbing || inj.is_dead() || i >= clips.nodes.len() {
        return;
    }
    anim.stop_all();
    anim.start(clips.nodes[i]);
    state.active = Some(clips.nodes[i]);
    state.banner = Some((TRICKS[i].1, BANNER_TIME));
    state.count += 1;
    info!("trick: {}", TRICKS[i].0);
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=tricks: launch into the air and do
/// each trick, saving <dir>/shot_trick<N>.png mid-trick; then lose an arm and flip again
/// (shot_trick_noarm.png) to check the missing arm stays gone.
fn debug_tricks(
    mut commands: Commands,
    time: Res<Time>,
    mut state: ResMut<TrickState>,
    mut rig: ResMut<crate::CamRig>,
    player: Single<(&mut Player, &mut Transform, &mut Injuries)>,
    limbs: Query<(&crate::injury::Limb, &mut Visibility)>,
    mut stage: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("tricks") {
        return;
    }
    let (mut p, mut tf, mut inj) = player.into_inner();
    let t = time.elapsed_secs();
    let mut shot = |name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    // Each round: launch at 1.0 + 2.2n s, trick 0.15 s later, photo 0.35 s into it.
    let round = |n: u32| 1.0 + 2.2 * n as f32;
    let n = *stage / 3;
    if n > 3 {
        if t > round(4) {
            info!("tricks test done: count={}", state.count);
            exit.write(AppExit::Success);
        }
        return;
    }
    match *stage % 3 {
        0 if t > round(n) => {
            if n == 3 {
                // Lose the left arm the way injuries do, then flip with one arm.
                inj.lost |= 1 << crate::injury::LEFT_ARM;
                limbs.into_iter().filter(|(l, _)| l.0 == crate::injury::LEFT_ARM).for_each(|(_, mut v)| *v = Visibility::Hidden);
            }
            tf.translation = crate::SPAWN + Vec3::Y * 12.0;
            p.vel = Vec3::new(0.0, 14.0, 0.0);
            p.grounded = false;
            rig.yaw = 0.4;
            rig.pitch = 0.05;
            *stage += 1;
        }
        1 if t > round(n) + 0.15 => {
            state.request = Some(if n == 3 { 0 } else { n as usize });
            *stage += 1;
        }
        2 if t > round(n) + 0.5 => {
            info!("tricks test: round {n}, active={}", state.active.is_some());
            shot(&if n == 3 { "trick_noarm".to_string() } else { format!("trick{n}") });
            *stage += 1;
        }
        _ => {}
    }
}
