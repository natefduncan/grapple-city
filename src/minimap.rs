//! A minimap in the top right of the screen: the street grid with buildings and parks,
//! north up, with a dot for every player (you in white, others in their colours) and
//! for anything else worth finding (see `MapDot`).

use bevy::{
    asset::RenderAssetUsages,
    image::Image,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};

use crate::{city::City, net::RemotePlayer, streets, Player};

/// The map's size on screen and in texels.
const SIZE: f32 = 230.0;
const TEXELS: u32 = 512;
/// How much of the world it shows, edge to edge (the whole city plus a margin).
const SPAN: f32 = crate::regions::MAP_SPAN;

/// Something else to show on the map, as a dot of this colour and size (px).
#[derive(Component, Clone, Copy)]
pub struct MapDot {
    pub color: Color,
    pub size: f32,
}

/// The map's frame, which the dots are drawn in.
#[derive(Component)]
struct MapFrame;

/// A dot on the map, following `target`.
#[derive(Component)]
struct Dot {
    target: Entity,
}

pub struct MinimapPlugin;

impl Plugin for MinimapPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_minimap.after(crate::city::setup_city))
            .add_systems(Update, (add_dots, move_dots).chain().after(crate::update_visuals));
    }
}

/// World (x, z) to a position on the map in px from its top-left corner.
fn to_map(p: Vec3) -> Vec2 {
    (Vec2::new(p.x, p.z) / SPAN + 0.5) * SIZE
}

fn setup_minimap(mut commands: Commands, city: Res<City>, mut images: ResMut<Assets<Image>>) {
    let parks = city.parks();
    let mut data = vec![0u8; (TEXELS * TEXELS * 4) as usize];
    for ty in 0..TEXELS {
        for tx in 0..TEXELS {
            let p = Vec3::new((tx as f32 + 0.5) / TEXELS as f32 - 0.5, 0.0, (ty as f32 + 0.5) / TEXELS as f32 - 0.5) * SPAN;
            let b = streets::block_at(p);
            let inside = streets::block_in_grid(b);
            let lot = streets::lot_min(b);
            let in_lot = inside
                && p.x >= lot.x
                && p.z >= lot.y
                && p.x <= lot.x + streets::LOT
                && p.z <= lot.y + streets::LOT;
            let color: [u8; 4] = if !inside || crate::regions::in_canal(p.xz()) {
                crate::regions::map_color(p.xz())
            } else if !in_lot {
                [48, 50, 56, 255]
            } else if parks.contains(&b) {
                [80, 140, 70, 255]
            } else {
                [150, 152, 158, 255]
            };
            let i = ((ty * TEXELS + tx) * 4) as usize;
            data[i..i + 4].copy_from_slice(&color);
        }
    }
    let image = Image::new(
        Extent3d { width: TEXELS, height: TEXELS, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    let handle = images.add(image);
    commands.spawn((
        MapFrame,
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(12.0),
            right: Val::Px(12.0),
            width: Val::Px(SIZE),
            height: Val::Px(SIZE),
            border: UiRect::all(Val::Px(2.0)),
            overflow: Overflow::clip(),
            ..default()
        },
        BorderColor::all(Color::srgba(1.0, 1.0, 1.0, 0.6)),
        ImageNode::new(handle).with_color(Color::srgba(1.0, 1.0, 1.0, 0.85)),
        Pickable::IGNORE,
    )).with_children(|parent| {
        for (label, location) in [
            ("Ski resort", Vec3::new(-735.0, 0.0, -875.0)),
            ("Forest lake", Vec3::new(110.0, 0.0, -820.0)),
            ("Airport", Vec3::new(740.0, 0.0, -335.0)),
            ("Motocross", Vec3::new(-610.0, 0.0, 395.0)),
            ("Beach", Vec3::new(-180.0, 0.0, 815.0)),
        ] {
            let at = to_map(location);
            parent.spawn((
                Node { position_type: PositionType::Absolute, left: Val::Px(at.x - 28.0), top: Val::Px(at.y), width: Val::Px(56.0), justify_content: JustifyContent::Center, ..default() },
                Text::new(label),
                TextFont { font_size: FontSize::Px(10.0), ..default() },
                TextColor(Color::WHITE),
                TextShadow::default(),
                Pickable::IGNORE,
            ));
        }
    });
}

/// Gives every player, and everything with a `MapDot`, a dot.
fn add_dots(
    mut commands: Commands,
    frame: Single<Entity, With<MapFrame>>,
    me: Query<Entity, (With<Player>, Without<Dotted>)>,
    remotes: Query<Entity, (With<RemotePlayer>, Without<Dotted>)>,
    others: Query<(Entity, &MapDot), Without<Dotted>>,
) {
    let mut add = |target: Entity, color: Color, size: f32| {
        commands.entity(target).insert(Dotted);
        let dot = commands
            .spawn((
                Dot { target },
                Node {
                    position_type: PositionType::Absolute,
                    width: Val::Px(size),
                    height: Val::Px(size),
                    border_radius: BorderRadius::MAX,
                    ..default()
                },
                BackgroundColor(color),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(*frame).add_child(dot);
    };
    for e in &me {
        add(e, Color::WHITE, 9.0);
    }
    for e in &remotes {
        add(e, Color::srgb(1.0, 0.55, 0.2), 8.0);
    }
    for (e, d) in &others {
        add(e, d.color, d.size);
    }
}

/// Marks things that already have a dot.
#[derive(Component)]
struct Dotted;

/// Keeps the dots on their targets, and removes those whose target has gone.
fn move_dots(mut commands: Commands, targets: Query<&GlobalTransform>, mut dots: Query<(Entity, &Dot, &mut Node)>) {
    for (e, dot, mut node) in &mut dots {
        let Ok(tf) = targets.get(dot.target) else {
            commands.entity(e).despawn();
            continue;
        };
        let size = match node.width {
            Val::Px(s) => s,
            _ => 6.0,
        };
        let at = to_map(tf.translation()) - size * 0.5;
        node.left = Val::Px(at.x);
        node.top = Val::Px(at.y);
    }
}
