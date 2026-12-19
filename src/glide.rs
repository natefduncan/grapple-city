//! Hang glider and parachute: two things Pip can pop open in mid-air.
//!
//!   Z        Glider: fly where the camera looks. Look down (or hold W) to dive and pick
//!            up speed, look up (or hold S) to flare, trading speed for height until it
//!            stalls. A / D bank you round. Glides about 5 m forward for every 1 m down.
//!   X        Parachute: drops you at a gentle 4.5 m/s, opening with a tug that soaks up
//!            however fast you were falling. W A S D drift you about.
//!
//! On a controller, L3 in the air steps through them: glider, parachute, stowed.
//!
//! Press the same key again to stow it, or the other one to swap. Either packs itself
//! away when you land, catch hold of something with a web, or get into a vehicle, and you
//! can't wall run or pull air tricks with one out. The glider needs an arm to hold the
//! bar; the parachute's harness doesn't. Other players see yours (net.rs sends which one
//! is out); everyone's canopy is drawn here.

use bevy::{asset::RenderAssetUsages, mesh::Indices, prelude::*, render::render_resource::PrimitiveTopology};

use crate::{injury::Injuries, net::RemotePlayer, pad::Pad, sound, Grapple, Player};

// ---------- tuning ----------

/// The glider's pitch at rest relative to the camera's (the default camera pitch, -0.15,
/// gives a steady glide of about -0.18 rad, roughly 5.5:1).
const GLIDE_PITCH_OFFSET: f32 = -0.03;
/// How far W / S tip the nose down / up (rad).
const GLIDE_PITCH_KEYS: f32 = 0.35;
/// Steepest dive and flare (rad).
const GLIDE_MAX_DIVE: f32 = -0.9;
const GLIDE_MAX_FLARE: f32 = 0.25;
/// Below this airspeed the wing can't hold you up as well; at zero it can't at all.
const GLIDE_STALL: f32 = 9.0;
/// How quickly the wing turns your velocity onto its heading (1/s, at full lift).
const GLIDE_LIFT: f32 = 2.6;
/// Quadratic drag: sets the glide speed (about 25 m/s level-ish, 50 m/s diving).
const GLIDE_DRAG: f32 = 0.008;
/// How fast the glider turns towards where you're looking (rad/s).
const GLIDE_TURN: f32 = 1.6;
/// How far A / D swing the heading off the camera's (rad).
const GLIDE_STEER: f32 = 0.8;
/// Seconds for the glider to unfold to full lift.
const GLIDE_OPEN_TIME: f32 = 0.25;

/// The parachute's steady sink rate (m/s).
const CHUTE_SINK: f32 = 4.5;
/// How hard it pulls your vertical speed towards the sink rate (1/s).
const CHUTE_BRAKE: f32 = 5.0;
/// Top speed when drifting with W A S D (m/s), and how quickly you get to it (1/s).
const CHUTE_DRIFT: f32 = 6.0;
const CHUTE_STEER: f32 = 1.2;
/// Seconds for the parachute to fill.
const CHUTE_OPEN_TIME: f32 = 0.6;

/// How fast a canopy folds away on screen (1/s).
const FOLD_RATE: f32 = 5.0;

pub struct GlidePlugin;

impl Plugin for GlidePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Gear>()
            .add_systems(Startup, setup_assets)
            .add_systems(
                Update,
                deploy
                    .after(crate::grapple_input)
                    .after(crate::web2::web2_input)
                    .before(crate::simulate),
            )
            .add_systems(Update, debug_glide.after(crate::grapple_input).before(deploy))
            .add_systems(
                Update,
                (add_views, draw_canopies)
                    .chain()
                    .after(crate::update_visuals)
                    .after(crate::net::animate_remotes),
            );
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Canopy {
    #[default]
    None,
    Glider,
    Chute,
}

impl Canopy {
    pub fn to_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(b: u8) -> Self {
        match b {
            1 => Canopy::Glider,
            2 => Canopy::Chute,
            _ => Canopy::None,
        }
    }
}

/// The local player's glider / parachute.
#[derive(Resource, Default)]
pub struct Gear {
    pub canopy: Canopy,
    /// 0 when just popped, 1 once fully open: lift and drag ramp up with it.
    open: f32,
    /// Which way the glider points, on the ground plane.
    heading: Vec3,
    /// A canopy asked for by the autopilot test, as if its key were pressed.
    request: Option<Canopy>,
}

impl Gear {
    pub fn is_out(&self) -> bool {
        self.canopy != Canopy::None
    }

    fn open(&mut self, canopy: Canopy, vel: Vec3, yaw: f32) {
        self.canopy = canopy;
        self.open = 0.0;
        let horiz = Vec3::new(vel.x, 0.0, vel.z);
        self.heading = if horiz.length() > 2.0 { horiz.normalize() } else { cam_forward(yaw) };
    }

    pub fn stow(&mut self) {
        self.canopy = Canopy::None;
        self.open = 0.0;
    }

    /// One physics step under the canopy, in place of the usual air control. Gravity and
    /// the general air drag are applied by the caller (main.rs's `simulate`).
    /// `input` is the camera-relative move direction on the ground plane.
    pub fn step(&mut self, vel: &mut Vec3, input: Vec3, yaw: f32, pitch: f32, dt: f32) {
        match self.canopy {
            Canopy::None => {}
            Canopy::Glider => {
                self.open = (self.open + dt / GLIDE_OPEN_TIME).min(1.0);
                let fwd = cam_forward(yaw);
                let right = Vec3::new(-fwd.z, 0.0, fwd.x);
                let (push, steer) = (input.dot(fwd), input.dot(right));
                // Turn towards the camera's heading (swung off it by A / D).
                let want = Quat::from_rotation_y(-steer * GLIDE_STEER) * fwd;
                let angle = self.heading.angle_between(want);
                if angle > 1e-4 {
                    let turn = (GLIDE_TURN * dt).min(angle);
                    let axis = self.heading.cross(want);
                    let axis = if axis.length_squared() > 1e-8 { axis.normalize() } else { Vec3::Y };
                    self.heading = (Quat::from_axis_angle(axis, turn) * self.heading)
                        .with_y(0.0)
                        .normalize_or(want);
                }
                let pitch = (pitch + GLIDE_PITCH_OFFSET - push * GLIDE_PITCH_KEYS).clamp(GLIDE_MAX_DIVE, GLIDE_MAX_FLARE);
                let dir = self.heading * pitch.cos() + Vec3::Y * pitch.sin();
                // Lift turns the velocity onto the glider's path without changing its
                // speed (lift does no work): gravity along the path then speeds a dive up
                // and slows a climb down, and across it is held up, so long as there's
                // airspeed.
                let speed = vel.length();
                let lift = (speed / GLIDE_STALL).min(1.0) * self.open;
                // Hold up against the part of gravity across the path (the caller has
                // already applied it all).
                let g = Vec3::Y * crate::GRAVITY * dt;
                *vel += (g - dir * g.dot(dir)) * lift;
                let speed = vel.length();
                let k = 1.0 - (-GLIDE_LIFT * lift * dt).exp();
                if speed > 1e-3 {
                    *vel = vel.lerp(dir * speed, k).normalize_or(dir) * speed;
                }
                // Air resistance on the wing.
                let s = vel.length();
                *vel -= *vel * (GLIDE_DRAG * self.open * s * dt).min(1.0);
            }
            Canopy::Chute => {
                self.open = (self.open + dt / CHUTE_OPEN_TIME).min(1.0);
                let o = self.open;
                // The canopy holds you up against gravity and brakes you to the sink rate.
                vel.y += crate::GRAVITY * o * dt;
                vel.y += (-CHUTE_SINK - vel.y) * (1.0 - (-CHUTE_BRAKE * o * dt).exp());
                let horiz = Vec3::new(vel.x, 0.0, vel.z);
                let new = horiz.lerp(input * CHUTE_DRIFT, 1.0 - (-CHUTE_STEER * o * dt).exp());
                vel.x = new.x;
                vel.z = new.z;
            }
        }
    }
}

/// The camera's forward direction on the ground plane.
fn cam_forward(yaw: f32) -> Vec3 {
    Vec3::new(-yaw.sin(), 0.0, -yaw.cos())
}

// ---------- input ----------

/// Z / X (L3 on a controller, stepping through them) open and stow the canopies; landing, grabbing hold of
/// something with a web, a vehicle or death stow them.
fn deploy(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    pad: Res<Pad>,
    look: Res<crate::MouseLook>,
    rig: Res<crate::CamRig>,
    grapple: Res<Grapple>,
    grapple2: Res<crate::web2::Grapple2>,
    riding: Res<crate::vehicles::Riding>,
    mut gear: ResMut<Gear>,
    player: Single<(&Player, &Injuries)>,
) {
    let (p, inj) = *player;
    let roped = matches!(*grapple, Grapple::Attached { .. }) || matches!(grapple2.0, Grapple::Attached { .. });
    let requested = gear.request.take();
    let can_fly = !p.grounded && !roped && riding.0.is_none() && !inj.is_dead() && p.wall.running_on().is_none();
    let glider_ok = inj.arms() > 0;

    if gear.is_out() && (!can_fly || (gear.canopy == Canopy::Glider && !glider_ok)) {
        // Landed, caught hold of something, got in a vehicle or died: pack it away. (No
        // sound when it's because we died or got in: something louder is happening.)
        if p.grounded {
            sound::play(&mut commands, sound::Sfx::RopeRelease, None, 0.25);
        }
        gear.stow();
        return;
    }

    let m = look.captured;
    let wanted = if m && keys.just_pressed(KeyCode::KeyZ) {
        Some(Canopy::Glider)
    } else if m && keys.just_pressed(KeyCode::KeyX) {
        Some(Canopy::Chute)
    } else if pad.canopy {
        // Glider, then parachute, then stowed (asking for the one that's out stows it).
        Some(match gear.canopy {
            Canopy::None if glider_ok => Canopy::Glider,
            Canopy::None => Canopy::Chute,
            Canopy::Glider => Canopy::Chute,
            Canopy::Chute => Canopy::Chute,
        })
    } else {
        requested
    };
    let Some(wanted) = wanted else {
        return;
    };
    if gear.canopy == wanted {
        gear.stow();
        sound::play(&mut commands, sound::Sfx::RopeRelease, None, 0.3);
        return;
    }
    if !can_fly || (wanted == Canopy::Glider && !glider_ok) {
        return;
    }
    gear.open(wanted, p.vel, rig.yaw);
    sound::play(&mut commands, sound::Sfx::Canopy, None, if wanted == Canopy::Chute { 0.7 } else { 0.5 });
    info!("canopy: {wanted:?} at {:.1} m/s", p.vel.length());
}

// ---------- drawing ----------

/// The glider and parachute models and their material, shared by every player.
#[derive(Resource)]
struct CanopyAssets {
    glider: Handle<Mesh>,
    chute: Handle<Mesh>,
    mat: Handle<StandardMaterial>,
}

/// On each player's root entity (yours and other players'): their canopy models and how
/// far open they're drawn.
#[derive(Component)]
struct CanopyView {
    glider: Entity,
    chute: Entity,
    /// What's on screen, which lags what's wanted while one folds away.
    shown: Canopy,
    open: f32,
    heading: Vec3,
    bank: f32,
}

fn setup_assets(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<StandardMaterial>>) {
    commands.insert_resource(CanopyAssets {
        glider: meshes.add(glider_mesh()),
        chute: meshes.add(chute_mesh()),
        mat: materials.add(StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 1.0,
            double_sided: true,
            cull_mode: None,
            ..default()
        }),
    });
}

/// Give every player, local and remote, a hidden glider and parachute to open.
fn add_views(
    mut commands: Commands,
    assets: Res<CanopyAssets>,
    new: Query<Entity, Or<(Added<Player>, Added<RemotePlayer>)>>,
) {
    for root in &new {
        let mut spawn = |mesh: &Handle<Mesh>| {
            commands
                .spawn((
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(assets.mat.clone()),
                    Transform::from_scale(Vec3::ZERO),
                    Visibility::Hidden,
                    ChildOf(root),
                ))
                .id()
        };
        let (glider, chute) = (spawn(&assets.glider), spawn(&assets.chute));
        commands.entity(root).insert(CanopyView {
            glider,
            chute,
            shown: Canopy::None,
            open: 0.0,
            heading: Vec3::NEG_Z,
            bank: 0.0,
        });
    }
}

/// Open, fold and point everyone's canopies.
fn draw_canopies(
    time: Res<Time>,
    gear: Res<Gear>,
    mut views: Query<(&mut CanopyView, Option<&Player>, Option<&RemotePlayer>)>,
    mut models: Query<(&mut Transform, &mut Visibility)>,
) {
    let dt = time.delta_secs().max(1e-4);
    let t = time.elapsed_secs();
    for (mut v, local, remote) in &mut views {
        let (want, vel) = match (local, remote) {
            (Some(p), _) => (gear.canopy, p.vel),
            (_, Some(r)) => (r.canopy, r.velocity()),
            _ => continue,
        };
        // Fold the one that's out away before opening another.
        if v.shown != want {
            v.open -= FOLD_RATE * dt;
            if v.open <= 0.0 {
                v.open = 0.0;
                v.shown = want;
            }
        } else if want != Canopy::None {
            let time = if want == Canopy::Glider { GLIDE_OPEN_TIME } else { CHUTE_OPEN_TIME };
            v.open = (v.open + dt / time).min(1.0);
        }

        // Face where they're going, banking into turns.
        let horiz = Vec3::new(vel.x, 0.0, vel.z);
        if horiz.length() > 1.0 {
            let new = horiz.normalize();
            let turn = v.heading.cross(new).y.clamp(-1.0, 1.0).asin() / dt;
            let k = (6.0 * dt).min(1.0);
            v.bank += ((turn * 0.35).clamp(-0.6, 0.6) - v.bank) * k;
            v.heading = v.heading.lerp(new, k).normalize_or(new);
        } else {
            v.bank *= 1.0 - (3.0 * dt).min(1.0);
        }
        let yaw = (-v.heading.x).atan2(-v.heading.z);
        let ease = 1.0 - (1.0 - v.open).powi(3);

        let (glider_on, chute_on) = (v.shown == Canopy::Glider && v.open > 0.0, v.shown == Canopy::Chute && v.open > 0.0);
        if let Ok((mut tf, mut vis)) = models.get_mut(v.glider) {
            *vis = if glider_on { Visibility::Inherited } else { Visibility::Hidden };
            if glider_on {
                let pitch = (vel.y / vel.length().max(1.0)).clamp(-1.0, 1.0).asin() * 0.6;
                tf.rotation = Quat::from_euler(EulerRot::YXZ, yaw, pitch, v.bank);
                // The wings unfold sideways.
                tf.scale = Vec3::new(ease.max(0.05), 0.4 + 0.6 * ease, 0.6 + 0.4 * ease);
            }
        }
        if let Ok((mut tf, mut vis)) = models.get_mut(v.chute) {
            *vis = if chute_on { Visibility::Inherited } else { Visibility::Hidden };
            if chute_on {
                // A gentle pendulum sway, leaning back a touch with drift.
                let drift = horiz.length().min(CHUTE_DRIFT) / CHUTE_DRIFT;
                let sway = (t * 1.7).sin() * 0.06;
                tf.rotation = Quat::from_euler(EulerRot::YXZ, yaw, -0.08 * drift + (t * 1.3).cos() * 0.03, sway + v.bank * 0.4);
                // The canopy billows out as it fills.
                tf.scale = Vec3::new(0.15 + 0.85 * ease, 0.5 + 0.5 * ease, 0.15 + 0.85 * ease);
            }
        }
    }
}

// ---------- meshes ----------

/// Flat-shaded triangles with vertex colours.
#[derive(Default)]
struct Builder {
    pos: Vec<[f32; 3]>,
    nor: Vec<[f32; 3]>,
    col: Vec<[f32; 4]>,
}

impl Builder {
    fn tri(&mut self, a: Vec3, b: Vec3, c: Vec3, color: Vec3) {
        let n = (b - a).cross(c - a).normalize_or(Vec3::Y);
        for p in [a, b, c] {
            self.pos.push(p.to_array());
            self.nor.push(n.to_array());
            self.col.push([color.x, color.y, color.z, 1.0]);
        }
    }

    /// A thin three-sided rod from `a` to `b`.
    fn rod(&mut self, a: Vec3, b: Vec3, r: f32, color: Vec3) {
        let d = (b - a).normalize_or(Vec3::Y);
        let side = d.any_orthonormal_vector();
        let up = d.cross(side);
        let corner = |i: usize| {
            let ang = i as f32 * std::f32::consts::TAU / 3.0;
            (side * ang.cos() + up * ang.sin()) * r
        };
        for i in 0..3 {
            let (c0, c1) = (corner(i), corner((i + 1) % 3));
            self.tri(a + c0, b + c0, b + c1, color);
            self.tri(a + c0, b + c1, a + c1, color);
        }
    }

    fn into_mesh(self) -> Mesh {
        let n = self.pos.len() as u32;
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.pos)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.nor)
            .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.col)
            .with_inserted_indices(Indices::U32((0..n).collect()))
    }
}

const ORANGE: Vec3 = Vec3::new(1.0, 0.45, 0.08);
const CREAM: Vec3 = Vec3::new(0.95, 0.92, 0.82);
const RED: Vec3 = Vec3::new(0.85, 0.12, 0.12);
const METAL: Vec3 = Vec3::new(0.35, 0.36, 0.4);
const CORD: Vec3 = Vec3::new(0.2, 0.2, 0.22);

/// A delta-wing hang glider over the pilot, nose towards -Z, with the A-frame coming down
/// to a control bar at Pip's hands. The origin is the middle of the player's collider.
fn glider_mesh() -> Mesh {
    let mut b = Builder::default();
    let h = 2.0;
    let nose = Vec3::new(0.0, h + 0.1, -1.8);
    let keel = Vec3::new(0.0, h + 0.3, 1.1);
    for s in [-1.0f32, 1.0] {
        let tip = Vec3::new(3.6 * s, h - 0.2, 0.9);
        let mid = Vec3::new(1.7 * s, h + 0.15, 0.5);
        let trail = Vec3::new(1.3 * s, h + 0.1, 1.45);
        // Two stripes per side.
        b.tri(nose, mid, tip, ORANGE);
        b.tri(mid, trail, tip, CREAM);
        b.tri(nose, keel, mid, CREAM);
        b.tri(mid, keel, trail, ORANGE);
        // The leading-edge spar.
        b.rod(nose, tip, 0.04, METAL);
    }
    b.rod(nose, keel, 0.04, METAL);
    // A-frame and control bar.
    let top = Vec3::new(0.0, h + 0.1, -0.3);
    let (bar_l, bar_r) = (Vec3::new(-0.75, 0.75, -0.75), Vec3::new(0.75, 0.75, -0.75));
    b.rod(top, bar_l, 0.035, METAL);
    b.rod(top, bar_r, 0.035, METAL);
    b.rod(bar_l, bar_r, 0.035, METAL);
    // The hang strap down to Pip's harness.
    b.rod(Vec3::new(0.0, h + 0.15, 0.1), Vec3::new(0.0, 0.3, 0.1), 0.03, CORD);
    b.into_mesh()
}

/// A round parachute: a striped dome high overhead, with lines down to Pip's shoulders.
fn chute_mesh() -> Mesh {
    let mut b = Builder::default();
    const SEGS: usize = 12;
    const RINGS: usize = 4;
    let (centre, radius, height) = (5.4, 3.0, 1.5);
    let point = |ring: usize, seg: usize| {
        let t = ring as f32 / RINGS as f32;
        let ang = seg as f32 * std::f32::consts::TAU / SEGS as f32;
        let r = radius * (t * std::f32::consts::FRAC_PI_2).sin();
        // The rim tucks in and down a little, as a filled canopy does.
        let tuck = if ring == RINGS { 0.92 } else { 1.0 };
        Vec3::new(r * ang.cos() * tuck, centre + height * (t * std::f32::consts::FRAC_PI_2).cos() - 0.3 * t * t, r * ang.sin() * tuck)
    };
    for seg in 0..SEGS {
        let color = if seg % 2 == 0 { RED } else { CREAM };
        let next = (seg + 1) % SEGS;
        b.tri(point(0, 0), point(1, next), point(1, seg), color);
        for ring in 1..RINGS {
            let (a, c) = (point(ring, seg), point(ring, next));
            let (d, e) = (point(ring + 1, seg), point(ring + 1, next));
            b.tri(a, c, e, color);
            b.tri(a, e, d, color);
        }
    }
    // Lines from every other rim point to the shoulder on its side.
    for seg in (0..SEGS).step_by(2) {
        let rim = point(RINGS, seg);
        let shoulder = Vec3::new(0.3 * rim.x.signum(), 0.6, 0.0);
        b.rod(rim, shoulder, 0.02, CORD);
    }
    b.into_mesh()
}

// ---------- tests ----------

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=glide: drop from high up, glide a
/// while (logging the glide ratio and saving shot_glide.png), then swap to the parachute
/// (logging the sink rate and saving shot_chute.png), and land.
fn debug_glide(
    mut commands: Commands,
    time: Res<Time>,
    mut gear: ResMut<Gear>,
    mut rig: ResMut<crate::CamRig>,
    player: Single<(&mut Player, &mut Transform)>,
    mut stage: Local<u32>,
    mut mark: Local<Vec3>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("glide") {
        return;
    }
    let (mut p, mut tf) = player.into_inner();
    let t = time.elapsed_secs();
    let mut shot = |name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_{name}.png")));
    };
    match *stage {
        0 if t > 1.0 => {
            tf.translation = Vec3::new(crate::SPAWN.x, 160.0, crate::SPAWN.z);
            p.vel = Vec3::new(0.0, 0.0, -12.0);
            p.grounded = false;
            rig.yaw = 0.0;
            rig.pitch = -0.15;
            *stage += 1;
        }
        1 if t > 1.2 => {
            gear.request = Some(Canopy::Glider);
            *stage += 1;
        }
        // Let it settle into a steady glide, then measure.
        2 if t > 4.0 => {
            *mark = tf.translation;
            *stage += 1;
        }
        3 if t > 6.0 => {
            let d = tf.translation - *mark;
            let ratio = Vec2::new(d.x, d.z).length() / (-d.y).max(1e-3);
            info!(
                "glide test: canopy={:?} speed={:.1} sink={:.1} glide ratio={ratio:.1}",
                gear.canopy,
                p.vel.length(),
                -p.vel.y
            );
            shot("glide");
            gear.request = Some(Canopy::Chute);
            *stage += 1;
        }
        4 if t > 9.0 => {
            info!("glide test: canopy={:?} sink={:.1} drift={:.1}", gear.canopy, -p.vel.y, p.vel.with_y(0.0).length());
            shot("chute");
            *stage += 1;
        }
        5 if p.grounded || t > 40.0 => {
            info!("glide test: landed={} canopy={:?} at {:.1}", p.grounded, gear.canopy, tf.translation);
            *stage += 1;
        }
        6 if t > 41.0 || p.grounded => {
            exit.write(AppExit::Success);
            *stage += 1;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run `secs` of flight the way `simulate` does: gravity, the canopy, the air drag.
    fn fly(gear: &mut Gear, vel: &mut Vec3, input: Vec3, pitch: f32, secs: f32) -> Vec3 {
        let dt = crate::SUBSTEP;
        let mut moved = Vec3::ZERO;
        for _ in 0..(secs / dt) as usize {
            vel.y -= crate::GRAVITY * dt;
            gear.step(vel, input, 0.0, pitch, dt);
            *vel *= 1.0 - crate::AIR_DRAG * dt;
            moved += *vel * dt;
        }
        moved
    }

    #[test]
    fn glider_glides() {
        let mut gear = Gear::default();
        let mut vel = Vec3::new(0.0, 0.0, -10.0);
        gear.open(Canopy::Glider, vel, 0.0);
        fly(&mut gear, &mut vel, Vec3::ZERO, -0.15, 8.0);
        let moved = fly(&mut gear, &mut vel, Vec3::ZERO, -0.15, 4.0);
        let ratio = Vec2::new(moved.x, moved.z).length() / -moved.y;
        assert!(ratio > 4.0 && ratio < 8.0, "glide ratio {ratio}");
        assert!(moved.z < 0.0, "flies where the camera looks");
        let speed = vel.length();
        assert!(speed > 18.0 && speed < 32.0, "glide speed {speed}");

        // Diving is faster; flaring bleeds speed off.
        let mut dive = vel;
        fly(&mut gear, &mut dive, Vec3::NEG_Z, -0.6, 4.0);
        assert!(dive.length() > speed + 10.0, "dive {} vs {speed}", dive.length());
        let mut flare = vel;
        fly(&mut gear, &mut flare, Vec3::Z, 0.2, 1.5);
        assert!(flare.length() < speed, "flare {} vs {speed}", flare.length());
    }

    #[test]
    fn glider_turns_with_the_camera() {
        let mut gear = Gear::default();
        let mut vel = Vec3::new(0.0, -3.0, -20.0);
        gear.open(Canopy::Glider, vel, 0.0);
        let dt = crate::SUBSTEP;
        // Look 90 degrees left (yaw +pi/2 faces -X).
        for _ in 0..(3.0 / dt) as usize {
            vel.y -= crate::GRAVITY * dt;
            gear.step(&mut vel, Vec3::ZERO, std::f32::consts::FRAC_PI_2, -0.15, dt);
        }
        assert!(vel.x < -10.0 && vel.z.abs() < 5.0, "turned to {vel}");
    }

    #[test]
    fn chute_slows_a_fast_fall() {
        let mut gear = Gear::default();
        let mut vel = Vec3::new(20.0, -45.0, 0.0);
        gear.open(Canopy::Chute, vel, 0.0);
        fly(&mut gear, &mut vel, Vec3::ZERO, 0.0, 4.0);
        assert!((vel.y + CHUTE_SINK).abs() < 0.6, "sink {}", vel.y);
        assert!(vel.with_y(0.0).length() < 3.0, "drift {vel}");
        // Steering drifts you along.
        fly(&mut gear, &mut vel, Vec3::X, 0.0, 4.0);
        assert!(vel.x > CHUTE_DRIFT * 0.8, "drift {vel}");
    }

    #[test]
    fn meshes_build() {
        for mesh in [glider_mesh(), chute_mesh()] {
            assert!(mesh.count_vertices() > 30);
        }
    }

    #[test]
    fn canopy_bytes_round_trip() {
        for c in [Canopy::None, Canopy::Glider, Canopy::Chute] {
            assert_eq!(Canopy::from_u8(c.to_u8()), c);
        }
        assert_eq!(Canopy::from_u8(200), Canopy::None);
    }
}
