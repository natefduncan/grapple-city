//! The pause menu: Esc, or Options (Start) on a controller. The game is multiplayer, so
//! it doesn't stop time: the world keeps going and Pip stands idle while it's open.
//!
//! Navigate with the arrow keys / WASD or the d-pad, change values with left and right,
//! pick with Enter / Space or Cross, and back out with Esc or Circle. The mouse works too:
//! point at a row, click the arrows to change a value, or click the row itself.
//!
//! While the menu is open it swallows this frame's keyboard, mouse and controller input
//! (in PreUpdate, before any gameplay system reads it), so nothing leaks into the game.

use bevy::{
    input::InputSystems,
    prelude::*,
    window::{CursorGrabMode, CursorOptions, PrimaryWindow, WindowMode},
};

use crate::{pad::Pad, settings::Settings, MouseLook};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Item {
    Resume,
    MouseSens,
    PadLook,
    InvertY,
    Fov,
    Shadows,
    Ssao,
    Bloom,
    Clouds,
    Fullscreen,
    Quit,
}

const ITEMS: [Item; 11] = [
    Item::Resume,
    Item::MouseSens,
    Item::PadLook,
    Item::InvertY,
    Item::Fov,
    Item::Shadows,
    Item::Ssao,
    Item::Bloom,
    Item::Clouds,
    Item::Fullscreen,
    Item::Quit,
];

impl Item {
    fn label(self) -> &'static str {
        match self {
            Item::Resume => "Resume",
            Item::MouseSens => "Mouse sensitivity",
            Item::PadLook => "Controller look speed",
            Item::InvertY => "Invert look up/down",
            Item::Fov => "Field of view",
            Item::Shadows => "Shadows",
            Item::Ssao => "Ambient occlusion",
            Item::Bloom => "Bloom",
            Item::Clouds => "Clouds",
            Item::Fullscreen => "Fullscreen",
            Item::Quit => "Quit game",
        }
    }

    /// The value shown on the right, or None for plain actions.
    fn value(self, s: &Settings, fullscreen: bool) -> Option<String> {
        let on_off = |b: bool| if b { "On" } else { "Off" }.to_string();
        Some(match self {
            Item::MouseSens => format!("{:.1}x", s.mouse_sens),
            Item::PadLook => format!("{:.1}x", s.pad_look),
            Item::InvertY => on_off(s.invert_y),
            Item::Fov => format!("{:.0} deg", s.fov),
            Item::Shadows => s.shadows.name().to_string(),
            Item::Ssao => s.ssao.name().to_string(),
            Item::Bloom => s.bloom.name().to_string(),
            Item::Clouds => on_off(s.clouds),
            Item::Fullscreen => on_off(fullscreen),
            Item::Resume | Item::Quit => return None,
        })
    }
}

#[derive(Resource, Default)]
pub struct Menu {
    pub open: bool,
    selected: usize,
}

/// The menu's root node.
#[derive(Component)]
struct MenuRoot;

/// One row of the menu, by its index in ITEMS.
#[derive(Component)]
struct Row(usize);

/// A row's value text.
#[derive(Component)]
struct ValueText(usize);

/// The "<" (-1) or ">" (+1) arrow on a row.
#[derive(Component)]
struct Arrow(usize, i32);

pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Menu>()
            .add_systems(Startup, build_menu)
            .add_systems(
                PreUpdate,
                (debug_menu, menu_input).chain().after(InputSystems).after(crate::pad::read_pads),
            )
            .add_systems(Update, show_menu);
    }
}

fn build_menu(mut commands: Commands) {
    let font = |px: f32| TextFont {
        font_size: FontSize::Px(px),
        ..default()
    };
    commands
        .spawn((
            MenuRoot,
            Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                // Keep clear of the controls list at the top and the stats at the bottom.
                padding: UiRect { top: Val::Px(72.0), bottom: Val::Px(52.0), ..default() },
                ..default()
            },
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.45)),
            GlobalZIndex(10),
            Visibility::Hidden,
        ))
        .with_children(|root| {
            root.spawn((
                Node {
                    flex_direction: FlexDirection::Column,
                    width: Val::Px(460.0),
                    padding: UiRect::all(Val::Px(22.0)),
                    row_gap: Val::Px(3.0),
                    border_radius: BorderRadius::all(Val::Px(10.0)),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.08, 0.12, 0.16, 0.92)),
            ))
            .with_children(|panel| {
                panel.spawn((Text::new("Menu"), font(30.0)));
                panel.spawn((
                    Text::new("The game keeps running while this is open."),
                    font(14.0),
                    TextColor(Color::srgb(0.65, 0.72, 0.78)),
                    Node {
                        margin: UiRect::bottom(Val::Px(10.0)),
                        ..default()
                    },
                ));
                for (i, item) in ITEMS.iter().enumerate() {
                    panel
                        .spawn((
                            Row(i),
                            Node {
                                justify_content: JustifyContent::SpaceBetween,
                                align_items: AlignItems::Center,
                                padding: UiRect::axes(Val::Px(12.0), Val::Px(4.0)),
                                border_radius: BorderRadius::all(Val::Px(6.0)),
                                ..default()
                            },
                            BackgroundColor(Color::NONE),
                        ))
                        .with_children(|row| {
                            row.spawn((Text::new(item.label()), font(19.0)));
                            if item.value(&Settings::default(), false).is_some() {
                                row.spawn(Node {
                                    align_items: AlignItems::Center,
                                    column_gap: Val::Px(10.0),
                                    ..default()
                                })
                                .with_children(|v| {
                                    let arrow = |dir: i32| {
                                        (
                                            Arrow(i, dir),
                                            Text::new(if dir < 0 { "<" } else { ">" }),
                                            font(19.0),
                                            TextColor(Color::srgb(0.55, 0.85, 0.6)),
                                            Node {
                                                padding: UiRect::axes(Val::Px(6.0), Val::Px(0.0)),
                                                ..default()
                                            },
                                        )
                                    };
                                    v.spawn(arrow(-1));
                                    v.spawn((
                                        ValueText(i),
                                        Text::new(""),
                                        font(19.0),
                                        Node {
                                            min_width: Val::Px(70.0),
                                            justify_content: JustifyContent::Center,
                                            ..default()
                                        },
                                        TextLayout::justify(Justify::Center),
                                    ));
                                    v.spawn(arrow(1));
                                });
                            }
                        });
                }
                panel.spawn((
                    Text::new("Up/Down: choose   Left/Right: change\nEnter / Cross: select   Esc / Circle: back"),
                    font(13.0),
                    TextColor(Color::srgb(0.65, 0.72, 0.78)),
                    Node {
                        margin: UiRect::top(Val::Px(12.0)),
                        ..default()
                    },
                ));
            });
        });
}

/// What the player asked the menu to do this frame.
#[derive(Default)]
struct Intent {
    toggle: bool,
    close: bool,
    step: i32,
    change: i32,
    activate: bool,
    /// The row the mouse clicked or points at, and the arrow it clicked, if any.
    clicked: Option<(usize, i32)>,
    hovered: Option<usize>,
}

#[allow(clippy::too_many_arguments)]
fn menu_input(
    mut menu: ResMut<Menu>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    mut pad: ResMut<Pad>,
    gamepads: Query<&Gamepad>,
    window: Single<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
    rows: Query<(&Row, &ComputedNode, &UiGlobalTransform)>,
    arrows: Query<(&Arrow, &ComputedNode, &UiGlobalTransform)>,
    mut settings: ResMut<Settings>,
    mut look: ResMut<MouseLook>,
    mut exit: MessageWriter<AppExit>,
) {
    let (mut window, mut cursor) = window.into_inner();
    let mut ask = Intent::default();
    let key = |k: KeyCode| keys.just_pressed(k);
    ask.toggle = key(KeyCode::Escape) && !menu.open;
    if menu.open {
        ask.close = key(KeyCode::Escape);
        ask.step += key(KeyCode::ArrowDown) as i32 + key(KeyCode::KeyS) as i32;
        ask.step -= key(KeyCode::ArrowUp) as i32 + key(KeyCode::KeyW) as i32;
        ask.change += key(KeyCode::ArrowRight) as i32 + key(KeyCode::KeyD) as i32;
        ask.change -= key(KeyCode::ArrowLeft) as i32 + key(KeyCode::KeyA) as i32;
        ask.activate = key(KeyCode::Enter) || key(KeyCode::Space) || key(KeyCode::NumpadEnter);
    }
    for g in &gamepads {
        let b = |b: GamepadButton| g.just_pressed(b);
        ask.toggle |= b(GamepadButton::Start);
        if menu.open {
            ask.close |= b(GamepadButton::East);
            ask.step += b(GamepadButton::DPadDown) as i32 - b(GamepadButton::DPadUp) as i32;
            ask.change += b(GamepadButton::DPadRight) as i32 - b(GamepadButton::DPadLeft) as i32;
            ask.activate |= b(GamepadButton::South);
        }
    }
    if menu.open {
        if let Some(at) = window.physical_cursor_position() {
            let click = mouse.just_pressed(MouseButton::Left);
            for (arrow, node, tf) in &arrows {
                if click && node.contains_point(*tf, at) {
                    ask.clicked = Some((arrow.0, arrow.1));
                }
            }
            for (row, node, tf) in &rows {
                if node.contains_point(*tf, at) {
                    ask.hovered = Some(row.0);
                    if click && ask.clicked.is_none() {
                        ask.clicked = Some((row.0, 0));
                    }
                }
            }
        }
    }

    if ask.toggle {
        menu.open = !menu.open;
        if menu.open {
            menu.selected = 0;
            look.captured = false;
            cursor.grab_mode = CursorGrabMode::None;
            cursor.visible = true;
        }
    } else if menu.open {
        if let Some(row) = ask.hovered {
            menu.selected = row;
        }
        menu.selected = (menu.selected as i32 + ask.step).rem_euclid(ITEMS.len() as i32) as usize;
        let (row, change, activate) = match ask.clicked {
            Some((row, 0)) => (row, 0, true),
            Some((row, dir)) => (row, dir, false),
            None => (menu.selected, ask.change, ask.activate),
        };
        if ask.close {
            menu.open = false;
        } else if change != 0 || activate {
            match apply(ITEMS[row], change, &mut settings, &mut window) {
                Some(Action::Close) => menu.open = false,
                Some(Action::Quit) => {
                    exit.write(AppExit::Success);
                }
                None => {}
            }
        }
        if !menu.open {
            // Straight back into the game, mouse captured.
            look.captured = true;
            look.last_cursor = window.cursor_position();
            cursor.grab_mode = CursorGrabMode::Locked;
            cursor.visible = false;
        }
    }

    // Keep this frame's input away from the game while the menu is up (and from the
    // frame that closes it, so Esc or Cross doesn't also do something in the game).
    if menu.open || ask.toggle || ask.close || ask.clicked.is_some() || ask.activate {
        keys.reset_all();
        mouse.reset_all();
        *pad = Pad::default();
    }
}

enum Action {
    Close,
    Quit,
}

/// Changes an item by `change` steps (-1 or +1), or picks it when `change` is 0.
fn apply(item: Item, change: i32, s: &mut Settings, window: &mut Window) -> Option<Action> {
    // Picking a value row steps it up, wrapping round at the top.
    let wrap = change == 0;
    let dir = if change == 0 { 1.0 } else { change.signum() as f32 };
    let stepped = |v: f32, step: f32, lo: f32, hi: f32| {
        let n = ((v + dir * step) / step).round() * step;
        if n > hi + 1e-3 {
            if wrap { lo } else { hi }
        } else {
            n.clamp(lo, hi)
        }
    };
    match item {
        Item::Resume => return (change == 0).then_some(Action::Close),
        Item::Quit => return (change == 0).then_some(Action::Quit),
        Item::MouseSens => s.mouse_sens = stepped(s.mouse_sens, 0.1, 0.1, 3.0),
        Item::PadLook => s.pad_look = stepped(s.pad_look, 0.1, 0.1, 3.0),
        Item::InvertY => s.invert_y = !s.invert_y,
        Item::Fov => s.fov = stepped(s.fov, 5.0, 50.0, 110.0),
        Item::Clouds => s.clouds = !s.clouds,
        Item::Bloom => {
            s.bloom = s.bloom.step(if change == 0 { 1 } else { change.signum() }, wrap);
            s.bloom_saved = true;
        }
        Item::Ssao => {
            s.ssao = s.ssao.step(if change == 0 { 1 } else { change.signum() }, wrap);
            s.ssao_saved = true;
        }
        Item::Shadows => {
            s.shadows = s.shadows.step(if change == 0 { 1 } else { change.signum() }, wrap);
            s.shadows_saved = true;
        }
        Item::Fullscreen => {
            window.mode = match window.mode {
                WindowMode::Windowed => WindowMode::BorderlessFullscreen(MonitorSelection::Current),
                _ => WindowMode::Windowed,
            };
        }
    }
    None
}

fn show_menu(
    menu: Res<Menu>,
    settings: Res<Settings>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut root: Single<&mut Visibility, With<MenuRoot>>,
    mut rows: Query<(&Row, &mut BackgroundColor)>,
    mut values: Query<(&ValueText, &mut Text)>,
) {
    **root = if menu.open { Visibility::Visible } else { Visibility::Hidden };
    if !menu.open {
        return;
    }
    for (row, mut bg) in &mut rows {
        bg.0 = if row.0 == menu.selected {
            Color::srgba(0.35, 0.65, 0.45, 0.35)
        } else {
            Color::NONE
        };
    }
    let fullscreen = !matches!(window.mode, WindowMode::Windowed);
    for (v, mut text) in &mut values {
        let want = ITEMS[v.0].value(&settings, fullscreen).unwrap_or_default();
        if text.0 != want {
            text.0 = want;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_step_and_clamp() {
        let mut s = Settings::default();
        let mut w = Window::default();
        apply(Item::Fov, 1, &mut s, &mut w);
        assert_eq!(s.fov, 75.0);
        for _ in 0..20 {
            apply(Item::Fov, 1, &mut s, &mut w);
        }
        assert_eq!(s.fov, 110.0);
        // Picking the row at the top wraps round to the bottom.
        apply(Item::Fov, 0, &mut s, &mut w);
        assert_eq!(s.fov, 50.0);
        for _ in 0..30 {
            apply(Item::MouseSens, -1, &mut s, &mut w);
        }
        assert!((s.mouse_sens - 0.1).abs() < 1e-4);
        assert!(matches!(apply(Item::Quit, 0, &mut s, &mut w), Some(Action::Quit)));
        assert!(apply(Item::Quit, 1, &mut s, &mut w).is_none());
    }
}

/// With GRAPPLE_AUTOPILOT=<dir> GRAPPLE_AUTOPILOT_TEST=menu: open the menu, move down to
/// the field of view, nudge it up, save <dir>/shot_menu.png, put it back and close.
fn debug_menu(
    mut commands: Commands,
    time: Res<Time>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    menu: Res<Menu>,
    settings: Res<Settings>,
    mut stage: Local<usize>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(dir) = std::env::var("GRAPPLE_AUTOPILOT") else {
        return;
    };
    if std::env::var("GRAPPLE_AUTOPILOT_TEST").as_deref() != Ok("menu") {
        return;
    }
    // (when, key to tap); None takes the photo.
    const STEPS: [(f32, Option<KeyCode>); 9] = [
        (2.0, Some(KeyCode::Escape)),
        (2.3, Some(KeyCode::ArrowDown)),
        (2.5, Some(KeyCode::ArrowDown)),
        (2.7, Some(KeyCode::ArrowDown)),
        (2.9, Some(KeyCode::ArrowDown)),
        (3.1, Some(KeyCode::ArrowRight)),
        (3.6, None),
        (4.0, Some(KeyCode::ArrowLeft)),
        (4.3, Some(KeyCode::Escape)),
    ];
    keys.release_all();
    let t = time.elapsed_secs();
    let Some(&(when, key)) = STEPS.get(*stage) else {
        if t > 4.8 {
            info!("menu test: done: open={} fov={}", menu.open, settings.fov);
            exit.write(AppExit::Success);
        }
        return;
    };
    if t < when {
        return;
    }
    match key {
        Some(k) => keys.press(k),
        None => {
            info!("menu test: open={} selected={} fov={}", menu.open, ITEMS[menu.selected].label(), settings.fov);
            commands
                .spawn(bevy::render::view::screenshot::Screenshot::primary_window())
                .observe(bevy::render::view::screenshot::save_to_disk(format!("{dir}/shot_menu.png")));
        }
    }
    *stage += 1;
}
