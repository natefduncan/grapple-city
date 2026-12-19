//! Pip's movement animations: idle, run, sprint, fall and swing, cross-faded according to
//! what each Pip (yours or another player's) is doing. The clips live in assets/pip.glb;
//! they're keyframed by the `pip_locomotion.py` script saved inside art/pip.blend.
//! Air tricks (tricks.rs) play over these and hand control back when they finish.

use std::{collections::HashMap, time::Duration};

use bevy::{gltf::Gltf, prelude::*, transform::TransformSystems};

use crate::{net::RemotePlayer, Grapple, Player, PlayerBody, PIP_MODEL, RUN_SPEED, SPRINT_SPEED};

/// Every clip the game uses; the build stops animating if pip.glb lacks any of them.
const CLIPS: [&str; 8] = ["Idle", "Run", "Sprint", "Fall", "Swing", "LilyPadFlip", "StarfishRoll", "TadpoleTwister"];
/// How long one movement clip takes to fade into the next.
const FADE: Duration = Duration::from_millis(180);
/// Ground speed at which the run turns into the windmilling sprint.
const SPRINT_FROM: f32 = (RUN_SPEED + SPRINT_SPEED) * 0.5;

pub struct AnimPlugin;

impl Plugin for AnimPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, load_clips)
            .add_systems(
                Update,
                (build_graph, attach, find_hands, pick_moves, drive)
                    .chain()
                    .after(crate::simulate),
            )
            .add_systems(Update, debug_anims.before(crate::simulate))
            .add_systems(PostUpdate, track_hands.after(TransformSystems::Propagate));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Move {
    #[default]
    Idle,
    Run,
    Sprint,
    Fall,
    Swing,
}

impl Move {
    fn clip(self) -> &'static str {
        match self {
            Move::Idle => "Idle",
            Move::Run => "Run",
            Move::Sprint => "Sprint",
            Move::Fall => "Fall",
            Move::Swing => "Swing",
        }
    }
}

/// Pip's glTF, and once it's loaded, one animation graph with a node per clip.
#[derive(Resource)]
pub struct PipClips {
    gltf: Handle<Gltf>,
    graph: Option<Handle<AnimationGraph>>,
    nodes: HashMap<&'static str, AnimationNodeIndex>,
    failed: bool,
}

impl PipClips {
    pub fn node(&self, clip: &str) -> Option<AnimationNodeIndex> {
        self.nodes.get(clip).copied()
    }
}

/// On every Pip model's root entity (spawn_avatar adds it).
#[derive(Component, Default)]
pub struct PipAvatar {
    want: Move,
    /// Playback speed for `want`: runs speed up with ground speed, falls with fall speed.
    speed: f32,
    hand: Option<Entity>,
    /// Where the right hand was after last frame's animation, in the model's own space.
    /// The rope comes out of here.
    pub hand_local: Option<Vec3>,
}

/// On each Pip's AnimationPlayer: the model it animates and what it's playing.
#[derive(Component)]
pub struct PipAnimator {
    pub avatar: Entity,
    playing: Option<Move>,
    /// A trick in progress (tricks.rs sets this); movement waits until it's done.
    pub trick: Option<AnimationNodeIndex>,
}

fn load_clips(mut commands: Commands, assets: Res<AssetServer>) {
    commands.insert_resource(PipClips {
        gltf: assets.load(PIP_MODEL),
        graph: None,
        nodes: HashMap::new(),
        failed: false,
    });
}

fn build_graph(mut clips: ResMut<PipClips>, gltfs: Res<Assets<Gltf>>, mut graphs: ResMut<Assets<AnimationGraph>>) {
    if clips.graph.is_some() || clips.failed {
        return;
    }
    let Some(gltf) = gltfs.get(&clips.gltf) else {
        return;
    };
    let found: Option<Vec<Handle<AnimationClip>>> =
        CLIPS.iter().map(|name| gltf.named_animations.get(*name).cloned()).collect();
    let Some(found) = found else {
        warn!("anim: {PIP_MODEL} is missing some of {CLIPS:?}; Pip won't animate");
        clips.failed = true;
        return;
    };
    let (graph, nodes) = AnimationGraph::from_clips(found);
    clips.graph = Some(graphs.add(graph));
    clips.nodes = CLIPS.into_iter().zip(nodes).collect();
}

fn avatar_of(e: Entity, parents: &Query<&ChildOf>, avatars: &Query<(), With<PipAvatar>>) -> Option<Entity> {
    parents.iter_ancestors(e).find(|a| avatars.contains(*a))
}

/// Give every Pip's animation player the graph, a transition tracker and a PipAnimator.
pub fn attach(
    mut commands: Commands,
    clips: Res<PipClips>,
    players: Query<Entity, (With<AnimationPlayer>, Without<PipAnimator>, Without<crate::pedestrians::PedAnim>)>,
    parents: Query<&ChildOf>,
    avatars: Query<(), With<PipAvatar>>,
) {
    let Some(graph) = &clips.graph else {
        return;
    };
    for e in &players {
        let Some(avatar) = avatar_of(e, &parents, &avatars) else {
            continue;
        };
        commands.entity(e).insert((
            AnimationGraphHandle(graph.clone()),
            AnimationTransitions::new(),
            PipAnimator { avatar, playing: None, trick: None },
        ));
    }
}

fn find_hands(
    bones: Query<(Entity, &Name), Added<Name>>,
    parents: Query<&ChildOf>,
    avatar_ids: Query<(), With<PipAvatar>>,
    mut avatars: Query<&mut PipAvatar>,
) {
    for (e, name) in &bones {
        if name.as_str() != "hand.R" {
            continue;
        }
        if let Some(mut a) = avatar_of(e, &parents, &avatar_ids).and_then(|a| avatars.get_mut(a).ok()) {
            a.hand = Some(e);
        }
    }
}

/// What a Pip moving like this should be doing, and how fast to play it.
fn choose(vel: Vec3, grounded: bool, on_wall: bool, roped: bool) -> (Move, f32) {
    let ground = Vec2::new(vel.x, vel.z).length();
    if roped {
        (Move::Swing, 1.0)
    } else if on_wall {
        (Move::Sprint, (ground / 15.0).clamp(0.8, 2.0))
    } else if !grounded {
        // The faster you drop, the harder you flail.
        (Move::Fall, 1.0 + (-vel.y / 30.0).clamp(0.0, 1.0))
    } else if ground < 0.8 {
        (Move::Idle, 1.0)
    } else if ground > SPRINT_FROM {
        (Move::Sprint, (ground / 15.0).clamp(0.6, 1.8))
    } else {
        (Move::Run, (ground / 7.0).clamp(0.5, 1.8))
    }
}

fn pick_moves(
    grapple: Res<Grapple>,
    grapple2: Res<crate::web2::Grapple2>,
    player: Single<&Player>,
    gear: Res<crate::glide::Gear>,
    body: Single<Entity, With<PlayerBody>>,
    remotes: Query<&RemotePlayer>,
    mut avatars: Query<(&ChildOf, &mut PipAvatar)>,
) {
    for (parent, mut a) in &mut avatars {
        let (want, speed) = if parent.parent() == *body {
            let p = *player;
            // Hanging from a glider or parachute looks like hanging from a rope.
            let roped = !matches!(*grapple, Grapple::Idle) || !matches!(grapple2.0, Grapple::Idle) || gear.is_out();
            choose(p.vel - p.ground_vel, p.grounded, p.wall.running_on().is_some(), roped)
        } else if let Some(r) = remotes.iter().find(|r| r.body() == parent.parent()) {
            // We aren't told whether they're on the ground; barely moving up or down will do.
            let vel = r.velocity();
            let canopy = r.canopy != crate::glide::Canopy::None;
            choose(vel, vel.y.abs() < 1.5 && !canopy, false, r.hooked() || canopy)
        } else {
            continue;
        };
        a.want = want;
        a.speed = speed;
    }
}

pub fn drive(
    clips: Res<PipClips>,
    avatars: Query<&PipAvatar>,
    mut players: Query<(&mut PipAnimator, &mut AnimationPlayer, &mut AnimationTransitions)>,
) {
    for (mut anim, mut player, mut transitions) in &mut players {
        if let Some(trick) = anim.trick {
            if player.animation(trick).is_some_and(|t| !t.is_finished()) {
                continue;
            }
            anim.trick = None;
            anim.playing = None;
        }
        let Ok(avatar) = avatars.get(anim.avatar) else {
            continue;
        };
        let Some(node) = clips.node(avatar.want.clip()) else {
            continue;
        };
        if anim.playing != Some(avatar.want) {
            transitions.play(&mut player, node, FADE).repeat();
            anim.playing = Some(avatar.want);
        }
        if let Some(active) = player.animation_mut(node) {
            active.set_speed(avatar.speed);
        }
    }
}

fn track_hands(mut avatars: Query<(&mut PipAvatar, &GlobalTransform)>, globals: Query<&GlobalTransform>) {
    for (mut a, model) in &mut avatars {
        a.hand_local = a
            .hand
            .and_then(|h| globals.get(h).ok())
            .map(|hand| model.affine().inverse().transform_point3(hand.translation()));
    }
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=anims: stand, run, sprint and fall,
/// logging the chosen clip and saving <dir>/shot_anim_<move>.png for each.
fn debug_anims(
    mut commands: Commands,
    time: Res<Time>,
    mut rig: ResMut<crate::CamRig>,
    player: Single<(&mut Player, &mut Transform)>,
    avatars: Query<(&ChildOf, &PipAvatar)>,
    body: Single<Entity, With<PlayerBody>>,
    mut stage: Local<usize>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("anims") {
        return;
    }
    let (mut p, mut tf) = player.into_inner();
    let t = time.elapsed_secs();
    rig.yaw = 1.2;
    rig.pitch = -0.1;
    // (from, ground speed to hold, photo name); the photo is taken 0.8 s in.
    const STAGES: [(f32, f32, &str); 4] = [(1.0, 0.0, "idle"), (2.0, 8.0, "run"), (3.0, 17.0, "sprint"), (4.0, -1.0, "fall")];
    let Some(&(from, speed, name)) = STAGES.get(*stage) else {
        if t > 5.5 {
            exit.write(AppExit::Success);
        }
        return;
    };
    if t < from {
        return;
    }
    if speed >= 0.0 {
        p.vel.x = speed;
        p.vel.z = 0.0;
    } else if t < from + 0.05 {
        tf.translation = crate::SPAWN + Vec3::Y * 30.0;
        p.vel = Vec3::new(2.0, 0.0, 0.0);
        p.grounded = false;
    }
    if t > from + 0.8 {
        let want = avatars.iter().find(|(c, _)| c.parent() == *body).map(|(_, a)| a.want);
        info!("anims test: {name}: want={want:?} grounded={} vel={:.1}", p.grounded, p.vel);
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_anim_{name}.png")));
        *stage += 1;
    }
}
