//! An eight-segment selector with original weapon silhouettes and aiming reticles.
use crate::{
    Grapple, MouseLook, Player,
    arsenal::{Armory, Weapon},
    injury::Injuries,
    pad::Pad,
};
use bevy::{
    asset::RenderAssetUsages,
    image::Image,
    input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    window::PrimaryWindow,
};
use std::f32::consts::TAU;

const SIZE: f32 = 462.0;
const RADIUS: f32 = 164.0;
const TEX: u32 = 512;
const SNIPER_FOV: [f32; 4] = [12.0, 6.0, 3.0, 1.5];

pub struct WeaponUiPlugin;
impl Plugin for WeaponUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Wheel>()
            .init_resource::<Scope>()
            .add_systems(Startup, build_ui)
            .add_systems(
                Update,
                debug_controls
                    .after(crate::capture_mouse)
                    .after(crate::fit_window_to_monitor)
                    .before(wheel_input),
            )
            .add_systems(
                Update,
                (wheel_input, scope_input)
                    .chain()
                    .before(crate::camera_look),
            )
            .add_systems(
                Update,
                (show_wheel, show_scope).after(crate::update_visuals),
            );
    }
}

#[derive(Resource, Default)]
pub struct Wheel {
    pub open: bool,
    by_pad: bool,
    pointer: Vec2,
    hover: Option<usize>,
}

#[derive(Resource, Default)]
pub struct Scope {
    pub active: bool,
    weapon: Weapon,
    zoom: usize,
    scroll: f32,
}
impl Scope {
    pub fn fov(&self) -> Option<f32> {
        if !self.active {
            return None;
        }
        match self.weapon {
            Weapon::Sniper => Some(SNIPER_FOV[self.zoom]),
            Weapon::MachineGun => Some(32.0),
            Weapon::Bow => Some(36.0),
            Weapon::Pistol => Some(42.0),
            Weapon::Shotgun => Some(48.0),
            Weapon::Bazooka => Some(40.0),
            _ => None,
        }
    }
    pub fn sniper(&self) -> bool {
        self.active && self.weapon == Weapon::Sniper
    }
}
fn slot_towards(v: Vec2) -> usize {
    let step = TAU / Weapon::ALL.len() as f32;
    ((v.x.atan2(-v.y) / step).round() as i32).rem_euclid(Weapon::ALL.len() as i32) as usize
}
fn slot_offset(i: usize) -> Vec2 {
    let a = i as f32 * TAU / Weapon::ALL.len() as f32;
    Vec2::new(a.sin(), -a.cos()) * RADIUS
}
fn wheel_input(
    keys: Res<ButtonInput<KeyCode>>,
    motion: Res<AccumulatedMouseMotion>,
    pad: Res<Pad>,
    menu: Res<crate::menu::Menu>,
    look: Res<MouseLook>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut wheel: ResMut<Wheel>,
    mut armory: ResMut<Armory>,
) {
    if menu.open || !window.focused {
        wheel.open = false;
        return;
    }
    if !wheel.open && (keys.just_pressed(KeyCode::Tab) || pad.wheel) {
        *wheel = Wheel {
            open: true,
            by_pad: pad.wheel,
            pointer: Vec2::ZERO,
            hover: None,
        };
        return;
    }
    if !wheel.open {
        return;
    }
    let choose = if wheel.by_pad {
        let stick = Vec2::new(pad.look.x, -pad.look.y);
        if stick.length() > 0.45 {
            wheel.pointer = stick.normalize() * RADIUS;
            wheel.hover = Some(slot_towards(stick));
        }
        (stick.length() < 0.2 && wheel.hover.is_some()) || pad.wheel
    } else {
        if look.captured {
            wheel.pointer = (wheel.pointer + motion.delta).clamp_length_max(RADIUS);
        } else if let Some(cursor) = window.cursor_position() {
            wheel.pointer = (cursor - window.size() * 0.5).clamp_length_max(RADIUS);
        }
        wheel.hover = (wheel.pointer.length() > 28.0).then(|| slot_towards(wheel.pointer));
        !keys.pressed(KeyCode::Tab)
    };
    if choose {
        if let Some(i) = wheel.hover {
            armory.pick(Weapon::ALL[i]);
        }
        wheel.open = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn scope_input(
    mouse: Res<ButtonInput<MouseButton>>,
    scroll: Res<AccumulatedMouseScroll>,
    keys: Res<ButtonInput<KeyCode>>,
    pad: Res<Pad>,
    look: Res<MouseLook>,
    menu: Res<crate::menu::Menu>,
    wheel: Res<Wheel>,
    armory: Res<Armory>,
    grapple: Res<Grapple>,
    grapple2: Res<crate::web2::Grapple2>,
    player: Single<&Injuries, With<Player>>,
    mut scope: ResMut<Scope>,
) {
    if scope.weapon != armory.weapon {
        scope.weapon = armory.weapon;
        scope.zoom = 0;
        scope.scroll = 0.0;
    }
    // RMB and Circle reel whenever a web is out. Alt is an explicit aim modifier.
    let free = matches!(*grapple, Grapple::Idle) && matches!(grapple2.0, Grapple::Idle);
    let held = (free && ((look.captured && mouse.pressed(MouseButton::Right)) || pad.reel))
        || keys.pressed(KeyCode::AltLeft);
    scope.active = held
        && !wheel.open
        && !menu.open
        && !player.is_dead()
        && player.arms() > 0
        && !matches!(scope.weapon, Weapon::Grenade | Weapon::Lightsaber);
    if scope.sniper() {
        scope.scroll += scroll.delta.y.clamp(-3.0, 3.0);
        let steps = scope.scroll.trunc() as i32;
        scope.zoom = (scope.zoom as i32 + steps).clamp(0, SNIPER_FOV.len() as i32 - 1) as usize;
        scope.scroll -= steps as f32;
        if keys.just_pressed(KeyCode::Equal) || pad.zoom_in {
            scope.zoom = (scope.zoom + 1).min(3);
        }
        if keys.just_pressed(KeyCode::Minus) || pad.zoom_out {
            scope.zoom = scope.zoom.saturating_sub(1);
        }
    } else {
        scope.scroll = 0.0;
    }
}

#[derive(Component)]
struct WheelRoot;
#[derive(Component)]
struct WheelCaption;
#[derive(Component)]
struct WheelPointer;
#[derive(Component)]
struct WeaponLabel;
#[derive(Component)]
struct ScopeRoot;
#[derive(Component)]
struct ScopeMask;
#[derive(Component)]
struct ScopeSide;
#[derive(Component)]
struct Sight;
#[derive(Component)]
struct ScopeLabel;
#[derive(Component)]
struct DrawMeter;
#[derive(Component)]
struct DrawFill;
#[derive(Resource)]
struct Artwork {
    ring: Handle<Image>,
    sights: [Handle<Image>; 8],
}

fn rgba_image(size: u32, bytes: Vec<u8>) -> Image {
    Image::new(
        Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        bytes,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    )
}
fn ring_pixels(selected: usize, hover: Option<usize>) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((TEX * TEX * 4) as usize);
    let step = TAU / 8.0;
    for y in 0..TEX {
        for x in 0..TEX {
            let d = (Vec2::new(x as f32 + 0.5, y as f32 + 0.5) / TEX as f32 - 0.5) * 2.0;
            let r = d.length();
            let slot = slot_towards(d);
            let angular = (d.x.atan2(-d.y) - slot as f32 * step + std::f32::consts::PI)
                .rem_euclid(TAU)
                - std::f32::consts::PI;
            let highlighted = hover == Some(slot);
            let color = if r > 0.98 {
                [0, 0, 0, 0]
            } else if r < 0.43 {
                if r > 0.422 {
                    [68, 133, 142, 240]
                } else {
                    [12, 20, 29, 245]
                }
            } else if angular.abs() > step * 0.5 - 0.018 {
                [5, 10, 17, 190]
            } else if r > 0.95 {
                if highlighted {
                    [95, 239, 219, 255]
                } else if slot == selected {
                    [244, 186, 87, 255]
                } else {
                    [54, 82, 95, 230]
                }
            } else if highlighted {
                [34, 116, 120, 246]
            } else if slot == selected {
                [90, 70, 35, 245]
            } else {
                [24, 39, 52, 235]
            };
            bytes.extend(color);
        }
    }
    bytes
}

// Each weapon is an original polygon silhouette, in a 100 × 100 icon coordinate space.
fn icon_polygons(w: Weapon) -> &'static [&'static [(f32, f32)]] {
    match w {
        Weapon::Bazooka => &[
            &[
                (5., 39.),
                (16., 33.),
                (80., 33.),
                (94., 39.),
                (94., 57.),
                (80., 61.),
                (16., 61.),
                (5., 55.),
            ],
            &[(28., 59.), (41., 59.), (38., 79.), (30., 79.)],
            &[(67., 26.), (78., 26.), (78., 35.), (67., 35.)],
        ],
        Weapon::Grenade => &[
            &[
                (39., 27.),
                (61., 27.),
                (72., 37.),
                (75., 62.),
                (64., 78.),
                (37., 78.),
                (25., 63.),
                (28., 38.),
            ],
            &[
                (43., 14.),
                (62., 14.),
                (67., 29.),
                (55., 30.),
                (52., 23.),
                (43., 23.),
            ],
            &[(61., 17.), (81., 20.), (82., 28.), (70., 27.)],
        ],
        Weapon::Pistol => &[
            &[
                (15., 30.),
                (88., 30.),
                (88., 43.),
                (65., 48.),
                (57., 55.),
                (52., 64.),
                (42., 64.),
                (40., 78.),
                (24., 78.),
                (27., 48.),
                (15., 48.),
            ],
            &[
                (48., 49.),
                (63., 49.),
                (59., 62.),
                (46., 65.),
                (46., 59.),
                (54., 57.),
                (57., 53.),
                (48., 53.),
            ],
        ],
        Weapon::Shotgun => &[
            &[
                (3., 47.),
                (12., 36.),
                (28., 39.),
                (37., 36.),
                (90., 36.),
                (97., 39.),
                (97., 46.),
                (39., 46.),
                (33., 52.),
                (18., 53.),
                (6., 61.),
            ],
            &[(49., 46.), (69., 46.), (69., 54.), (49., 54.)],
            &[(35., 46.), (45., 46.), (41., 60.), (34., 60.)],
        ],
        Weapon::MachineGun => &[
            &[
                (4., 40.),
                (20., 34.),
                (32., 39.),
                (63., 39.),
                (66., 34.),
                (86., 37.),
                (86., 42.),
                (97., 42.),
                (97., 49.),
                (67., 49.),
                (63., 57.),
                (32., 57.),
                (20., 49.),
                (5., 53.),
            ],
            &[(43., 55.), (55., 55.), (61., 76.), (47., 80.)],
            &[(32., 55.), (41., 55.), (37., 72.), (29., 72.)],
        ],
        Weapon::Sniper => &[
            &[
                (3., 46.),
                (17., 36.),
                (29., 42.),
                (63., 42.),
                (64., 45.),
                (97., 45.),
                (97., 50.),
                (62., 50.),
                (55., 58.),
                (29., 57.),
                (18., 53.),
                (4., 65.),
            ],
            &[
                (36., 30.),
                (65., 30.),
                (70., 35.),
                (70., 40.),
                (33., 40.),
                (33., 35.),
            ],
            &[(42., 39.), (46., 39.), (46., 43.), (42., 43.)],
            &[(56., 39.), (60., 39.), (60., 43.), (56., 43.)],
            &[(44., 56.), (51., 56.), (49., 67.), (41., 67.)],
        ],
        Weapon::Lightsaber => &[
            &[(16., 78.), (9., 71.), (26., 54.), (35., 62.)],
            &[(26., 53.), (31., 48.), (40., 57.), (35., 62.)],
            &[(35., 48.), (76., 7.), (88., 5.), (86., 17.), (44., 59.)],
        ],
        Weapon::Bow => &[
            &[
                (36., 7.),
                (45., 10.),
                (61., 23.),
                (69., 44.),
                (69., 56.),
                (61., 77.),
                (45., 90.),
                (36., 93.),
                (39., 85.),
                (52., 71.),
                (60., 53.),
                (60., 47.),
                (52., 29.),
                (39., 15.),
            ],
            &[
                (36., 8.),
                (40., 9.),
                (27., 50.),
                (40., 91.),
                (36., 92.),
                (23., 50.),
            ],
            &[
                (19., 48.),
                (81., 48.),
                (81., 42.),
                (94., 50.),
                (81., 58.),
                (81., 52.),
                (19., 52.),
            ],
        ],
    }
}
fn inside_polygon(p: Vec2, poly: &[(f32, f32)]) -> bool {
    let mut inside = false;
    for i in 0..poly.len() {
        let (ax, ay) = poly[i];
        let (bx, by) = poly[(i + 1) % poly.len()];
        if (ay > p.y) != (by > p.y) && p.x < (bx - ax) * (p.y - ay) / (by - ay) + ax {
            inside = !inside;
        }
    }
    inside
}
fn icon_image(w: Weapon) -> Image {
    const N: u32 = 128;
    let polys = icon_polygons(w);
    let mut bytes = Vec::new();
    for y in 0..N {
        for x in 0..N {
            let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) * (100.0 / N as f32);
            bytes.extend(if polys.iter().any(|poly| inside_polygon(p, poly)) {
                [235, 246, 245, 255]
            } else {
                [0, 0, 0, 0]
            });
        }
    }
    rgba_image(N, bytes)
}
fn sight_image(w: Weapon) -> Image {
    let n = if w == Weapon::Sniper { 768 } else { 256 };
    let mut bytes = Vec::new();
    for y in 0..n {
        for x in 0..n {
            let p = (Vec2::new(x as f32 + 0.5, y as f32 + 0.5) / n as f32 - 0.5) * 2.0;
            let r = p.length();
            let q = p.abs();
            let color = if w == Weapon::Sniper {
                if r >= 0.94 {
                    [5, 9, 14, 255]
                } else if r >= 0.925 {
                    [119, 156, 154, 255]
                } else if (q.x < 0.0025 || q.y < 0.0025) && r > 0.018 {
                    [14, 23, 27, 230]
                } else if q.x < 0.022
                    && p.y > 0.04
                    && p.y < 0.5
                    && (p.y / 0.075 - (p.y / 0.075).round()).abs() < 0.045
                {
                    [13, 22, 26, 240]
                } else if r < 0.009 {
                    [239, 92, 60, 255]
                } else {
                    [0, 0, 0, 0]
                }
            } else if w == Weapon::Shotgun {
                if (r - 0.5).abs() < 0.024
                    || (q.x < 0.025 && q.y > 0.59 && q.y < 0.76)
                    || (q.y < 0.025 && q.x > 0.59 && q.x < 0.76)
                {
                    [235, 246, 245, 238]
                } else {
                    [0, 0, 0, 0]
                }
            } else if w == Weapon::Bow {
                if (q.y < 0.022 && q.x > 0.11 && q.x < 0.34)
                    || (q.x < 0.025 && p.y > 0.06 && p.y < 0.35)
                    || (q.x < 0.14
                        && p.y > 0.35
                        && (p.y / 0.18 - (p.y / 0.18).round()).abs() < 0.07)
                    || r < 0.035
                {
                    [242, 204, 115, 250]
                } else {
                    [0, 0, 0, 0]
                }
            } else if w == Weapon::MachineGun {
                if (r - 0.24).abs() < 0.018 {
                    [210, 234, 232, 235]
                } else if r < 0.048 {
                    [255, 95, 65, 255]
                } else {
                    [0, 0, 0, 0]
                }
            } else if (q.x < 0.025 && q.y > 0.10 && q.y < 0.43)
                || (q.y < 0.025 && q.x > 0.10 && q.x < 0.43)
            {
                [239, 249, 248, 245]
            } else if r < 0.035 {
                [95, 239, 219, 255]
            } else {
                [0, 0, 0, 0]
            };
            bytes.extend(color);
        }
    }
    rgba_image(n, bytes)
}
fn build_ui(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let font = |size| TextFont {
        font_size: FontSize::Px(size),
        ..default()
    };
    let wheel_font = |size: f32| TextFont {
        font_size: FontSize::VMin(size / SIZE * 65.0),
        ..default()
    };
    let wheel_size = |size: f32| Val::VMin(size / SIZE * 65.0);
    let ring = images.add(rgba_image(TEX, ring_pixels(0, None)));
    let icons = Weapon::ALL.map(|w| images.add(icon_image(w)));
    let sights = Weapon::ALL.map(|w| images.add(sight_image(w)));
    commands.spawn((
        WeaponLabel,
        Text::new(""),
        font(18.0),
        TextShadow::default(),
        Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(12.0),
            right: Val::Px(14.0),
            ..default()
        },
    ));
    commands
        .spawn((
            WheelRoot,
            GlobalZIndex(20),
            Visibility::Hidden,
            Pickable::IGNORE,
            Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(Color::srgba(0.015, 0.025, 0.04, 0.42)),
        ))
        .with_children(|root| {
            root.spawn((
                ImageNode::new(ring.clone()),
                Node {
                    width: Val::VMin(65.0),
                    height: Val::VMin(65.0),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    ..default()
                },
                Pickable::IGNORE,
            ))
            .with_children(|disc| {
                disc.spawn((
                    WheelCaption,
                    Text::new(""),
                    wheel_font(17.0),
                    TextColor(Color::srgb(0.86, 1.0, 0.98)),
                    TextLayout::justify(Justify::Center),
                    Node {
                        width: Val::Percent(164.0 / SIZE * 100.0),
                        ..default()
                    },
                ));
                for (i, w) in Weapon::ALL.iter().enumerate() {
                    let at = Vec2::splat(SIZE * 0.5) + slot_offset(i);
                    disc.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: Val::Percent((at.x - 49.0) / SIZE * 100.0),
                            top: Val::Percent((at.y - 41.0) / SIZE * 100.0),
                            width: Val::Percent(98.0 / SIZE * 100.0),
                            height: Val::Percent(82.0 / SIZE * 100.0),
                            flex_direction: FlexDirection::Column,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::Center,
                            ..default()
                        },
                        Pickable::IGNORE,
                    ))
                    .with_children(|slot| {
                        slot.spawn((
                            ImageNode::new(icons[i].clone()),
                            Node {
                                width: wheel_size(64.0),
                                height: wheel_size(64.0),
                                ..default()
                            },
                        ));
                        slot.spawn((
                            Text::new(w.name()),
                            wheel_font(12.0),
                            TextColor(Color::srgb(0.93, 0.97, 0.97)),
                            TextLayout::justify(Justify::Center),
                        ));
                    });
                }
                disc.spawn((
                    WheelPointer,
                    Node {
                        position_type: PositionType::Absolute,
                        width: wheel_size(8.0),
                        height: wheel_size(8.0),
                        border_radius: BorderRadius::MAX,
                        ..default()
                    },
                    BackgroundColor(Color::srgb(0.42, 1.0, 0.88)),
                    Visibility::Hidden,
                ));
            });
            root.spawn((
                Text::new("WEAPONS"),
                wheel_font(21.0),
                TextColor(Color::srgb(0.79, 0.93, 0.94)),
                Node {
                    position_type: PositionType::Absolute,
                    top: Val::VMin(7.0),
                    ..default()
                },
            ));
            root.spawn((
                Text::new("Move toward a weapon | Release Tab / right stick to select"),
                wheel_font(15.0),
                TextColor(Color::srgb(0.82, 0.9, 0.93)),
                Node {
                    position_type: PositionType::Absolute,
                    bottom: Val::VMin(6.5),
                    ..default()
                },
            ));
        });
    commands
        .spawn((
            ScopeRoot,
            Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            GlobalZIndex(15),
            Visibility::Hidden,
            Pickable::IGNORE,
        ))
        .with_children(|root| {
            root.spawn((
                ScopeSide,
                Node {
                    flex_grow: 1.0,
                    height: Val::Percent(100.0),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.02, 0.035, 0.05)),
            ));
            root.spawn((
                ScopeMask,
                ImageNode::new(sights[Weapon::Sniper as usize].clone()),
                Node {
                    width: Val::Vh(100.0),
                    height: Val::Vh(100.0),
                    flex_shrink: 0.0,
                    ..default()
                },
            ));
            root.spawn((
                ScopeSide,
                Node {
                    flex_grow: 1.0,
                    height: Val::Percent(100.0),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.02, 0.035, 0.05)),
            ));
            root.spawn((
                Sight,
                ImageNode::new(sights[0].clone()),
                Node {
                    position_type: PositionType::Absolute,
                    width: Val::Px(115.0),
                    height: Val::Px(115.0),
                    ..default()
                },
            ));
            root.spawn((
                ScopeLabel,
                Text::new(""),
                font(16.0),
                TextShadow::default(),
                Node {
                    position_type: PositionType::Absolute,
                    bottom: Val::Percent(8.0),
                    ..default()
                },
            ));
        });
    commands
        .spawn((
            DrawMeter,
            Visibility::Hidden,
            GlobalZIndex(16),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Percent(50.0),
                top: Val::Percent(50.0),
                margin: UiRect {
                    left: Val::Px(-45.0),
                    top: Val::Px(58.0),
                    ..default()
                },
                width: Val::Px(90.0),
                height: Val::Px(5.0),
                ..default()
            },
            BackgroundColor(Color::srgba(0.02, 0.03, 0.04, 0.9)),
        ))
        .with_children(|p| {
            p.spawn((
                DrawFill,
                Node {
                    width: Val::Percent(0.0),
                    height: Val::Percent(100.0),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.95, 0.7, 0.25)),
            ));
        });
    commands.insert_resource(Artwork { ring, sights });
}
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn show_wheel(
    wheel: Res<Wheel>,
    armory: Res<Armory>,
    art: Res<Artwork>,
    mut images: ResMut<Assets<Image>>,
    mut root: Single<&mut Visibility, With<WheelRoot>>,
    mut caption: Single<&mut Text, (With<WheelCaption>, Without<WeaponLabel>)>,
    mut label: Single<&mut Text, (With<WeaponLabel>, Without<WheelCaption>)>,
    mut pointer: Single<(&mut Node, &mut Visibility), (With<WheelPointer>, Without<WheelRoot>)>,
    mut last: Local<Option<(usize, Option<usize>)>>,
) {
    let selected = armory.weapon as usize;
    let name = format!("{}  |  Tab / R3", armory.weapon.name());
    if label.0 != name {
        label.0 = name;
    }
    **root = if wheel.open {
        Visibility::Visible
    } else {
        Visibility::Hidden
    };
    if !wheel.open {
        return;
    }
    let state = (selected, wheel.hover);
    if *last != Some(state) {
        let _ = images.insert(
            art.ring.id(),
            rgba_image(TEX, ring_pixels(selected, wheel.hover)),
        );
        let w = Weapon::ALL[wheel.hover.unwrap_or(selected)];
        caption.0 = format!("{}\n\n{}", w.name(), w.blurb());
        *last = Some(state);
    }
    let (node, vis) = &mut *pointer;
    node.left = Val::Percent((SIZE * 0.5 + wheel.pointer.x - 4.0) / SIZE * 100.0);
    node.top = Val::Percent((SIZE * 0.5 + wheel.pointer.y - 4.0) / SIZE * 100.0);
    **vis = if wheel.hover.is_some() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
}
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn show_scope(
    scope: Res<Scope>,
    armory: Res<Armory>,
    art: Res<Artwork>,
    mut root: Single<&mut Visibility, With<ScopeRoot>>,
    mut mask: Single<
        &mut Node,
        (
            With<ScopeMask>,
            Without<ScopeSide>,
            Without<Sight>,
            Without<DrawFill>,
        ),
    >,
    mut sides: Query<
        &mut Node,
        (
            With<ScopeSide>,
            Without<ScopeMask>,
            Without<Sight>,
            Without<DrawFill>,
        ),
    >,
    mut reticle: Single<
        (&mut Node, &mut ImageNode),
        (
            With<Sight>,
            Without<ScopeMask>,
            Without<ScopeSide>,
            Without<DrawFill>,
        ),
    >,
    mut label: Single<&mut Text, With<ScopeLabel>>,
    mut meter: Single<&mut Visibility, (With<DrawMeter>, Without<ScopeRoot>)>,
    mut fill: Single<
        &mut Node,
        (
            With<DrawFill>,
            Without<ScopeMask>,
            Without<ScopeSide>,
            Without<Sight>,
        ),
    >,
) {
    **root = if scope.active {
        Visibility::Visible
    } else {
        Visibility::Hidden
    };
    let sniper = scope.sniper();
    mask.display = if sniper { Display::Flex } else { Display::None };
    for mut side in &mut sides {
        side.display = if sniper { Display::Flex } else { Display::None };
    }
    reticle.0.display = if sniper { Display::None } else { Display::Flex };
    if reticle.1.image != art.sights[scope.weapon as usize] {
        reticle.1.image = art.sights[scope.weapon as usize].clone();
    }
    let want = if sniper {
        format!(
            "{}x  |  Scroll / + / - to zoom",
            [6, 12, 24, 48][scope.zoom]
        )
    } else {
        String::new()
    };
    if label.0 != want {
        label.0 = want;
    }
    **meter = if armory.weapon == Weapon::Bow && armory.drawing() {
        Visibility::Visible
    } else {
        Visibility::Hidden
    };
    fill.width = Val::Percent(armory.draw_fraction() * 100.0);
}

/// GRAPPLE_AUTOPILOT_TEST=weapon_boat exercises the actual selection input, zoom,
/// bow release and driving interaction, and saves screenshots through the game renderer.
#[allow(clippy::too_many_arguments)]
fn debug_controls(
    mut commands: Commands,
    time: Res<Time>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    (mut motion, mut scroll): (
        ResMut<AccumulatedMouseMotion>,
        ResMut<AccumulatedMouseScroll>,
    ),
    mut look: ResMut<MouseLook>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
    mut rig: ResMut<crate::CamRig>,
    wheel: Res<Wheel>,
    scope: Res<Scope>,
    armory: Res<Armory>,
    riding: Res<crate::vehicles::Riding>,
    boats: Query<(&crate::regions::Boat, &Transform), Without<Player>>,
    arrows: Query<(), With<crate::arsenal::Arrow>>,
    mut player: Single<(&mut crate::Player, &mut Transform, &mut Injuries)>,
    mut stage: Local<(u32, f32, Vec3)>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("weapon_boat") {
        return;
    }
    // Autopilot supplies its own input, independent of which desktop window is active.
    window.focused = true;
    look.captured = true;
    if stage.0 == 0 && window.resolution.scale_factor() != 1.0 {
        window.resolution.set_scale_factor_override(Some(1.0));
        window.resolution.set(1280.0, 720.0);
    }
    let t = time.elapsed_secs();
    let elapsed = t - stage.1;
    assert!(t < 60.0, "weapon/boat test stalled at stage {}", stage.0);
    let (p, tf, inj) = &mut *player;
    inj.shield(1.0);
    let shot = |commands: &mut Commands, name: &str| {
        commands
            .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
            .observe(bevy::render::view::screenshot::save_to_disk(format!(
                "{dir}/shot_{name}.png"
            )));
    };
    let mut advance = false;
    match stage.0 {
        0 if t > 3.0 => {
            look.captured = true;
            keys.press(KeyCode::Tab);
            advance = true;
        }
        1 if wheel.open && elapsed > 0.5 => {
            motion.delta = slot_offset(Weapon::Sniper as usize);
            advance = true;
        }
        2 if elapsed > 1.0 => {
            shot(&mut commands, "wheel");
            advance = true;
        }
        3 if elapsed > 0.7 => {
            keys.release(KeyCode::Tab);
            advance = true;
        }
        4 if elapsed > 0.3 => {
            info!("weapon test: selected {:?}", armory.weapon);
            assert_eq!(armory.weapon, Weapon::Sniper);
            tf.translation = Vec3::new(1050.0, 1.0, -100.0);
            p.vel = Vec3::ZERO;
            rig.yaw = std::f32::consts::FRAC_PI_2;
            rig.pitch = -0.001;
            keys.press(KeyCode::AltLeft);
            advance = true;
        }
        5 if elapsed > 0.5 => {
            scroll.delta.y = 3.0;
            advance = true;
        }
        6 if elapsed > 1.0 => {
            info!("weapon test: sniper fov {:?}", scope.fov());
            assert_eq!(scope.fov(), Some(1.5));
            shot(&mut commands, "scope");
            advance = true;
        }
        7 if elapsed > 0.7 => {
            keys.release(KeyCode::AltLeft);
            keys.press(KeyCode::Tab);
            advance = true;
        }
        8 if wheel.open && elapsed > 0.3 => {
            motion.delta = slot_offset(Weapon::Bow as usize);
            advance = true;
        }
        9 if elapsed > 0.3 => {
            keys.release(KeyCode::Tab);
            advance = true;
        }
        10 if elapsed > 0.3 => {
            assert_eq!(armory.weapon, Weapon::Bow);
            tf.translation = Vec3::new(345.0, 1.0, -60.0);
            p.vel = Vec3::ZERO;
            rig.yaw = -std::f32::consts::FRAC_PI_2;
            rig.pitch = 0.0;
            keys.press(KeyCode::KeyF);
            advance = true;
        }
        11 if elapsed > 1.0 => {
            info!("weapon test: bow draw {:.2}", armory.draw_fraction());
            assert!(armory.draw_fraction() > 0.8);
            shot(&mut commands, "bow");
            advance = true;
        }
        12 if elapsed > 0.6 => {
            keys.release(KeyCode::KeyF);
            advance = true;
        }
        13 if elapsed > 0.35 => {
            assert!(
                arrows.iter().count() > 0,
                "released bow did not spawn an arrow"
            );
            info!("weapon test: arrow in flight");
            let (_, boat) = boats.iter().find(|(b, _)| b.id >= 12).expect("docked boat");
            stage.2 = boat.translation;
            tf.translation = boat.translation + Vec3::new(3.5, 1.0, 0.0);
            p.vel = Vec3::ZERO;
            keys.press(KeyCode::KeyG);
            advance = true;
        }
        14 if elapsed > 0.3 => {
            keys.release(KeyCode::KeyG);
            assert_eq!(
                riding.info().map(|r| r.kind),
                Some(crate::vehicles::RIDE_BOAT)
            );
            keys.press(KeyCode::KeyW);
            keys.press(KeyCode::KeyD);
            advance = true;
        }
        15 if elapsed > 2.5 => {
            keys.release(KeyCode::KeyD);
            advance = true;
        }
        16 if elapsed > 2.0 => {
            let distance = tf.translation.xz().distance(stage.2.xz());
            info!(
                "boat test: drove {distance:.1} m, velocity {:.1} m/s",
                p.vel.length()
            );
            assert!(distance > 8.0);
            keys.release(KeyCode::KeyW);
            shot(&mut commands, "boat");
            advance = true;
        }
        17 if elapsed > 0.8 => {
            keys.press(KeyCode::KeyG);
            advance = true;
        }
        18 if elapsed > 0.5 => {
            keys.release(KeyCode::KeyG);
            assert!(riding.info().is_none());
            info!("boat test: exited successfully");
            exit.write(AppExit::Success);
            advance = true;
        }
        _ => {}
    }
    if advance {
        info!("weapon/boat test: stage {} completed", stage.0);
        stage.0 += 1;
        stage.1 = t;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wheel_slots_point_the_right_way() {
        for i in 0..Weapon::ALL.len() {
            assert_eq!(slot_towards(slot_offset(i)), i);
        }
        assert_eq!(slot_towards(Vec2::NEG_Y), 0);
    }
    #[test]
    fn sniper_zoom_is_progressively_narrower() {
        assert!(SNIPER_FOV.windows(2).all(|w| w[1] < w[0]));
        assert!(SNIPER_FOV[3] <= 2.0);
    }
}
