//! Low-poly clouds: puffy meshes drifting over the city, above the tallest towers.
//!
//! Each cloud is a few flattened, faceted blobs merged into one mesh, with a flat base and
//! its shading baked into vertex colours (white tops, greyer undersides), drawn unlit and
//! without fog so they stay crisp against the sky. They drift slowly with the wind and
//! wrap round when they leave the area.
//!
//! Up close a cloud fades to transparent, so swinging or zipping up into one doesn't put
//! a white wall in front of the camera. Each cloud has its own material for that; while
//! it's fully visible it's drawn opaque (so its blobs sort properly), and only blended
//! while fading. The pause menu turns them off and on.

use bevy::{
    asset::RenderAssetUsages,
    light::NotShadowCaster,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::settings::Settings;

const CLOUD_COUNT: usize = 34;
/// Clouds spread over this far from the middle of the city (it's about 320 m to an edge).
const SPREAD: f32 = 560.0;
/// Heights of cloud bases: above the tallest towers (about 150 m).
const ALTITUDE: (f32, f32) = (175.0, 250.0);
const WIND: Vec3 = Vec3::new(2.5, 0.0, 1.0);
/// Fully gone this close to a cloud's edge, fully there from FADE_FAR out.
const FADE_NEAR: f32 = 6.0;
const FADE_FAR: f32 = 70.0;
/// Mesh variants to choose from.
const SHAPES: usize = 5;

#[derive(Component)]
struct Cloud {
    /// Roughly how far the cloud reaches from its centre, for the fade.
    radius: f32,
    material: Handle<StandardMaterial>,
}

/// Parent of every cloud, hidden when clouds are off.
#[derive(Component)]
struct CloudLayer;

pub struct CloudsPlugin;

impl Plugin for CloudsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_clouds)
            .add_systems(Update, (drift_and_fade, show_clouds, debug_clouds.before(crate::simulate)));
    }
}

fn spawn_clouds(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<StandardMaterial>>) {
    let mut rng = StdRng::seed_from_u64(31);
    let shapes: Vec<(Handle<Mesh>, f32)> = (0..SHAPES)
        .map(|_| {
            let (mesh, radius) = cloud_mesh(&mut rng);
            (meshes.add(mesh), radius)
        })
        .collect();
    commands
        .spawn((CloudLayer, Transform::default(), Visibility::default()))
        .with_children(|layer| {
            for _ in 0..CLOUD_COUNT {
                let (mesh, radius) = shapes[rng.random_range(0..SHAPES)].clone();
                let scale = rng.random_range(0.7..1.5);
                let material = materials.add(StandardMaterial {
                    base_color: Color::WHITE,
                    unlit: true,
                    fog_enabled: false,
                    ..default()
                });
                let at = Vec3::new(
                    rng.random_range(-SPREAD..SPREAD),
                    rng.random_range(ALTITUDE.0..ALTITUDE.1),
                    rng.random_range(-SPREAD..SPREAD),
                );
                layer.spawn((
                    Cloud { radius: radius * scale, material: material.clone() },
                    Mesh3d(mesh),
                    MeshMaterial3d(material),
                    Transform::from_translation(at)
                        .with_rotation(Quat::from_rotation_y(rng.random_range(0.0..std::f32::consts::TAU)))
                        .with_scale(Vec3::splat(scale)),
                    NotShadowCaster,
                ));
            }
        });
}

/// One cloud: overlapping flattened blobs, faceted, with a flat base at y = 0. Returns the
/// mesh and roughly how far it reaches from its origin.
fn cloud_mesh(rng: &mut impl Rng) -> (Mesh, f32) {
    let ball = Sphere::new(1.0).mesh().ico(1).expect("small icosphere");
    let ball_pos: Vec<Vec3> = match ball.attribute(Mesh::ATTRIBUTE_POSITION) {
        Some(bevy::mesh::VertexAttributeValues::Float32x3(p)) => p.iter().map(|&v| Vec3::from(v)).collect(),
        _ => unreachable!("an icosphere has positions"),
    };
    let ball_idx: Vec<usize> = match ball.indices() {
        Some(i) => i.iter().collect(),
        None => (0..ball_pos.len()).collect(),
    };

    let (mut pos, mut nor, mut col) = (Vec::new(), Vec::new(), Vec::new());
    let length = rng.random_range(40.0..80.0);
    let blobs = rng.random_range(4..8);
    let mut reach: f32 = 0.0;
    for i in 0..blobs {
        // Strung out along the cloud's length, the middle ones biggest.
        let t = if blobs > 1 { i as f32 / (blobs - 1) as f32 } else { 0.5 };
        let middle = 1.0 - (t - 0.5).abs() * 2.0;
        let r = rng.random_range(9.0..14.0) + 10.0 * middle;
        let centre = Vec3::new(
            (t - 0.5) * length + rng.random_range(-5.0..5.0),
            r * 0.25 + rng.random_range(0.0..6.0) * middle,
            rng.random_range(-10.0..10.0),
        );
        let squash = Vec3::new(1.0, rng.random_range(0.55..0.75), rng.random_range(0.8..1.0));
        reach = reach.max(centre.length() + r);
        for tri in ball_idx.chunks_exact(3) {
            let v: Vec<Vec3> = tri
                .iter()
                .map(|&k| {
                    let mut p = centre + ball_pos[k] * squash * r;
                    p.y = p.y.max(0.0); // flat base
                    p
                })
                .collect();
            let n = (v[1] - v[0]).cross(v[2] - v[0]).normalize_or(Vec3::Y);
            // Baked light: bright tops, a bit of sun from +X, greyer undersides.
            let k = (0.80 + 0.17 * n.y.max(0.0) + 0.04 * n.x - 0.10 * (-n.y).max(0.0)).clamp(0.6, 1.0);
            let c = [k, k, (k * 1.03).min(1.0), 1.0]; // a touch of blue
            for p in v {
                pos.push(p.to_array());
                nor.push(n.to_array());
                col.push(c);
            }
        }
    }
    let count = pos.len() as u32;
    let mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, nor)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, col)
        .with_inserted_indices(Indices::U32((0..count).collect()));
    (mesh, reach)
}

/// How opaque a cloud is with the camera `dist` from its centre.
fn fade(dist: f32, radius: f32) -> f32 {
    // Measured to roughly the cloud's edge (it's longer than it is wide or tall).
    let to_edge = dist - radius * 0.6;
    ((to_edge - FADE_NEAR) / (FADE_FAR - FADE_NEAR)).clamp(0.0, 1.0)
}

fn drift_and_fade(
    time: Res<Time>,
    settings: Res<Settings>,
    camera: Single<&GlobalTransform, With<Camera3d>>,
    mut clouds: Query<(&Cloud, &mut Transform, &mut Visibility)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if !settings.clouds {
        return;
    }
    let dt = time.delta_secs().min(0.1);
    let eye = camera.translation();
    for (cloud, mut tf, mut vis) in &mut clouds {
        tf.translation += WIND * dt;
        // Wrap round: off one side, back on the other.
        for axis in [0, 2] {
            if tf.translation[axis] > SPREAD {
                tf.translation[axis] -= 2.0 * SPREAD;
            } else if tf.translation[axis] < -SPREAD {
                tf.translation[axis] += 2.0 * SPREAD;
            }
        }
        let alpha = fade(eye.distance(tf.translation), cloud.radius);
        let want_vis = if alpha <= 0.01 { Visibility::Hidden } else { Visibility::Inherited };
        if *vis != want_vis {
            *vis = want_vis;
        }
        let Some(current) = materials.get(&cloud.material) else {
            continue;
        };
        let mode = if alpha >= 0.999 { AlphaMode::Opaque } else { AlphaMode::Blend };
        // Only touch the material when it changes, or every cloud re-uploads every frame.
        if (current.base_color.alpha() - alpha).abs() > 0.005 || current.alpha_mode != mode {
            if let Some(mut m) = materials.get_mut(&cloud.material) {
                m.base_color = Color::WHITE.with_alpha(alpha);
                m.alpha_mode = mode;
            }
        }
    }
}

fn show_clouds(settings: Res<Settings>, mut layer: Single<&mut Visibility, With<CloudLayer>>) {
    let want = if settings.clouds { Visibility::Inherited } else { Visibility::Hidden };
    if **layer != want {
        **layer = want;
    }
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=clouds: look up at the sky from the
/// street, then hover near a cloud and inside it, logging how opaque it is and saving
/// <dir>/shot_clouds_{sky,near,inside}.png.
#[allow(clippy::too_many_arguments)]
fn debug_clouds(
    mut commands: Commands,
    time: Res<Time>,
    mut rig: ResMut<crate::CamRig>,
    player: Single<(&mut crate::Player, &mut Transform), Without<Cloud>>,
    clouds: Query<(&Cloud, &Transform)>,
    materials: Res<Assets<StandardMaterial>>,
    mut stage: Local<usize>,
    mut target: Local<Option<(Vec3, f32)>>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("clouds") {
        return;
    }
    let (mut p, mut tf) = player.into_inner();
    let t = time.elapsed_secs();
    // (when, name, how far from the cloud's centre to hover: none = stay on the street)
    const SHOTS: [(f32, &str, Option<f32>); 3] = [(2.0, "sky", None), (3.0, "near", Some(1.25)), (4.0, "inside", Some(0.0))];
    let Some(&(when, name, hover)) = SHOTS.get(*stage) else {
        if t > 4.6 {
            exit.write(AppExit::Success);
        }
        return;
    };
    if t < when - 0.6 {
        return;
    }
    // The nearest cloud, picked once.
    let (centre, radius) = *target.get_or_insert_with(|| {
        clouds
            .iter()
            .map(|(c, ctf)| (ctf.translation, c.radius))
            .min_by(|a, b| a.0.distance(tf.translation).total_cmp(&b.0.distance(tf.translation)))
            .unwrap_or_default()
    });
    match hover {
        None => {
            rig.pitch = 0.9;
            rig.yaw = (centre.x - tf.translation.x).atan2(centre.z - tf.translation.z) + std::f32::consts::PI;
        }
        Some(k) => {
            // Hang there (the camera sits about 7 m behind and above).
            tf.translation = centre + Vec3::new(radius * k, 0.0, 0.0);
            p.vel = Vec3::ZERO;
            rig.pitch = -0.1;
            rig.yaw = -std::f32::consts::FRAC_PI_2;
        }
    }
    if t >= when {
        let alpha = clouds
            .iter()
            .find(|(_, ctf)| ctf.translation.distance(centre) < radius * 0.5)
            .and_then(|(c, _)| materials.get(&c.material))
            .map(|m| (m.base_color.alpha(), m.alpha_mode));
        info!("clouds test: {name}: player at {:.0}, cloud at {:.0} (reach {:.0}), alpha {alpha:?}", tf.translation, centre, radius);
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_clouds_{name}.png")));
        *stage += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fades_out_up_close() {
        assert_eq!(fade(1000.0, 40.0), 1.0);
        assert_eq!(fade(20.0, 40.0), 0.0);
        let mid = fade(24.0 + (FADE_NEAR + FADE_FAR) / 2.0, 40.0);
        assert!(mid > 0.3 && mid < 0.7, "{mid}");
    }

    #[test]
    fn cloud_meshes_sit_on_a_flat_base() {
        let mut rng = StdRng::seed_from_u64(1);
        let (mesh, reach) = cloud_mesh(&mut rng);
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(p)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
            panic!("no positions");
        };
        assert!(p.iter().all(|v| v[1] >= 0.0));
        assert!(reach > 20.0 && reach < 120.0, "{reach}");
    }
}
