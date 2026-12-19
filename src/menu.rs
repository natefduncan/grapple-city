//! The pause menu: Esc, or Options (Start) on a controller. The game is multiplayer, so
//! it doesn't stop time: the world keeps going and Pip stands idle while it's open.
//!
//! Navigate with the arrow keys / WASD or the d-pad, change values with left and right,
//! pick with Enter / Space or Cross, and back out with Esc or Circle. The mouse works too:
//! point at a row, click the arrows to change a value, or click the row itself.
//!
//! Birds, Planes, Pedestrians and Cars are sliders for how many there are (see
//! density.rs). In someone else's game the host's numbers count, so those rows show the
//! host's and can't be changed.
//!
//! The chat model and OpenRouter key rows take typing: pick the row to start, type or
//! paste (Ctrl+V), then Enter to keep it or Esc to cancel. Left and right on the chat
//! model step through a few suggested models.
//!
//! While the menu is open it swallows this frame's keyboard, mouse and controller input
//! (in PreUpdate, before any gameplay system reads it), so nothing leaks into the game.

use bevy::{
    input::{
        ButtonState, InputSystems,
        keyboard::{Key, KeyboardInput},
    },
    prelude::*,
    window::{CursorGrabMode, CursorOptions, PrimaryWindow, WindowMode},
};

use crate::{
    density::{self, Density},
    pad::Pad,
    settings::{CHAT_MODELS, Settings},
    world::Shared,
    MouseLook,
};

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
    /// Birds, planes, pedestrians or cars (an index into density::KINDS).
    Density(usize),
    Voices,
    ChatModel,
    ApiKey,
    Quit,
}

const ITEMS: [Item; 18] = [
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
    Item::Density(density::BIRDS),
    Item::Density(density::PLANES),
    Item::Density(density::PEDS),
    Item::Density(density::CARS),
    Item::Voices,
    Item::ChatModel,
    Item::ApiKey,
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
            Item::Density(density::BIRDS) => "Birds",
            Item::Density(density::PLANES) => "Planes",
            Item::Density(density::PEDS) => "Pedestrians",
            Item::Density(_) => "Cars",
            Item::Voices => "Pedestrian voices",
            Item::ChatModel => "Voice chat model",
            Item::ApiKey => "OpenRouter key",
            Item::Quit => "Quit game",
        }
    }

    /// The value shown on the right, or None for plain actions. `host` is the host's
    /// density while following someone else's game.
    fn value(self, s: &Settings, fullscreen: bool, host: Option<[u16; 4]>) -> Option<String> {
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
            Item::Density(k) => match host {
                Some(d) => format!("{}% (host's)", d[k]),
                None => slider(s.density[k], density::KINDS[k].max_pct),
            },
            Item::Voices => on_off(s.voices),
            Item::ChatModel => shorten(&s.chat_model),
            Item::ApiKey => {
                if !s.openrouter_key.is_empty() {
                    mask(&s.openrouter_key)
                } else if crate::voices::api_key(s).is_some() {
                    "From environment".into()
                } else {
                    "Not set".into()
                }
            }
            Item::Resume | Item::Quit => return None,
        })
    }
}

/// A percentage as a bar out of `max`: "[#####-----] 100%".
fn slider(pct: u16, max: u16) -> String {
    const WIDTH: usize = 12;
    let filled = ((pct as f32 / max.max(1) as f32) * WIDTH as f32).round() as usize;
    format!("[{}{}] {pct:>3}%", "#".repeat(filled.min(WIDTH)), "-".repeat(WIDTH - filled.min(WIDTH)))
}

/// Long model ids, cut down to fit the row.
fn shorten(text: &str) -> String {
    const MAX: usize = 26;
    let n = text.chars().count();
    if n <= MAX {
        text.to_string()
    } else {
        format!("…{}", text.chars().skip(n - (MAX - 1)).collect::<String>())
    }
}

/// A secret, showing only its last few characters.
fn mask(secret: &str) -> String {
    let n = secret.chars().count();
    let tail: String = secret.chars().skip(n.saturating_sub(4)).collect();
    format!("••••{tail}")
}

#[derive(Resource, Default)]
pub struct Menu {
    pub open: bool,
    selected: usize,
    /// The row being typed into, and what's been typed so far.
    editing: Option<(usize, String)>,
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

/// Where the menu reads input, for anything that must take it first (see chat.rs).
#[derive(SystemSet, Clone, PartialEq, Eq, Hash, Debug)]
pub struct MenuInput;

pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Menu>()
            .add_systems(Startup, build_menu)
            .add_systems(
                PreUpdate,
                (debug_menu, menu_input)
                    .chain()
                    .in_set(MenuInput)
                    .after(InputSystems)
                    .after(crate::pad::read_pads),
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
                    width: Val::Px(660.0),
                    padding: UiRect::all(Val::Px(18.0)),
                    row_gap: Val::Px(2.0),
                    border_radius: BorderRadius::all(Val::Px(10.0)),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.08, 0.12, 0.16, 0.92)),
            ))
            .with_children(|panel| {
                panel.spawn((Text::new("Menu"), font(26.0)));
                panel.spawn((
                    Text::new("The game keeps running while this is open."),
                    font(14.0),
                    TextColor(Color::srgb(0.65, 0.72, 0.78)),
                    Node {
                        margin: UiRect::bottom(Val::Px(6.0)),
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
                                padding: UiRect::axes(Val::Px(12.0), Val::Px(1.0)),
                                border_radius: BorderRadius::all(Val::Px(6.0)),
                                ..default()
                            },
                            BackgroundColor(Color::NONE),
                        ))
                        .with_children(|row| {
                            row.spawn((Text::new(item.label()), font(16.0)));
                            if item.value(&Settings::default(), false, None).is_some() {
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
                                            font(16.0),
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
                                        font(16.0),
                                        Node {
                                            min_width: Val::Px(70.0),
                                            justify_content: JustifyContent::Center,
                                            ..default()
                                        },
                                        // One line, however long (the chat model's name is).
                                        TextLayout { justify: Justify::Center, linebreak: bevy::text::LineBreak::NoWrap },
                                    ));
                                    v.spawn(arrow(1));
                                });
                            }
                        });
                }
                panel.spawn((
                    Text::new(
                        "Up/Down: choose   Left/Right: change\nEnter / Cross: select   Esc / Circle: back\n\
                         Typing: Ctrl+V pastes, Enter keeps it, Esc cancels",
                    ),
                    font(13.0),
                    TextColor(Color::srgb(0.65, 0.72, 0.78)),
                    Node {
                        margin: UiRect::top(Val::Px(8.0)),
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
    mut typed: MessageReader<KeyboardInput>,
    shared: Res<Shared>,
) {
    let (mut window, mut cursor) = window.into_inner();
    if let Some((row, mut text)) = menu.editing.take() {
        let mut done = type_text(&mut text, &mut typed, &keys);
        for g in &gamepads {
            if g.just_pressed(GamepadButton::South) {
                done = Some(true);
            } else if g.just_pressed(GamepadButton::East) {
                done = Some(false);
            }
        }
        match done {
            Some(true) => commit(ITEMS[row], &text, &mut settings),
            Some(false) => {}
            None => menu.editing = Some((row, text)),
        }
        reset_keys_for_typing(&mut keys);
        mouse.reset_all();
        *pad = Pad::default();
        return;
    }
    // Keys typed while not editing mustn't turn up when editing starts.
    typed.clear();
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
            match apply(ITEMS[row], change, &mut settings, &mut window, !shared.host) {
                Some(Action::Close) => menu.open = false,
                Some(Action::Quit) => {
                    exit.write(AppExit::Success);
                }
                Some(Action::Edit) => {
                    // Models start from the current one; keys start empty, ready to paste.
                    let start = match ITEMS[row] {
                        Item::ChatModel => settings.chat_model.clone(),
                        _ => String::new(),
                    };
                    menu.selected = row;
                    menu.editing = Some((row, start));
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

/// Ctrl and Cmd, which `type_text` checks for paste.
const MODIFIERS: [KeyCode; 4] = [KeyCode::ControlLeft, KeyCode::ControlRight, KeyCode::SuperLeft, KeyCode::SuperRight];

/// Hides this frame's keys from the game while typing, like `reset_all`, but keeps a held
/// Ctrl/Cmd: input only re-reports a key when it goes down, so resetting it every frame
/// would make Ctrl+V type "v" instead of pasting.
pub(crate) fn reset_keys_for_typing(keys: &mut ButtonInput<KeyCode>) {
    let drop: Vec<KeyCode> =
        keys.get_pressed().chain(keys.get_just_released()).copied().filter(|k| !MODIFIERS.contains(k)).collect();
    for k in drop {
        keys.reset(k);
    }
}

/// Applies this frame's typing to `text`: characters, Backspace, and Ctrl+V to paste.
/// Returns Some(true) for Enter, Some(false) for Esc.
pub(crate) fn type_text(text: &mut String, typed: &mut MessageReader<KeyboardInput>, keys: &ButtonInput<KeyCode>) -> Option<bool> {
    let ctrl = keys.any_pressed(MODIFIERS);
    let mut done = None;
    for ev in typed.read().filter(|ev| ev.state == ButtonState::Pressed) {
        match &ev.logical_key {
            Key::Enter => done = Some(true),
            Key::Escape => done = Some(false),
            Key::Backspace => {
                text.pop();
            }
            _ if ctrl && ev.key_code == KeyCode::KeyV => match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
                Ok(t) => text.extend(t.trim().chars().filter(|c| !c.is_control())),
                Err(e) => warn!("couldn't paste: {e}"),
            },
            _ if !ctrl => {
                if let Some(t) = &ev.text {
                    text.extend(t.chars().filter(|c| !c.is_control()));
                }
            }
            _ => {}
        }
    }
    done
}

enum Action {
    Close,
    Quit,
    /// Start typing into the row.
    Edit,
}

/// Keeps what was typed into a text row.
fn commit(item: Item, text: &str, s: &mut Settings) {
    let text = text.trim();
    match item {
        Item::ChatModel if !text.is_empty() => s.chat_model = text.to_string(),
        Item::ApiKey => s.openrouter_key = text.to_string(),
        _ => {}
    }
}

/// Changes an item by `change` steps (-1 or +1), or picks it when `change` is 0.
/// `following`: in someone else's game, whose density counts (so ours can't be changed).
fn apply(item: Item, change: i32, s: &mut Settings, window: &mut Window, following: bool) -> Option<Action> {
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
        Item::Density(_) if following => {}
        Item::Density(k) => {
            let max = density::KINDS[k].max_pct as f32;
            s.density[k] = stepped(s.density[k] as f32, density::STEP as f32, 0.0, max).round() as u16;
        }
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
        Item::Voices => s.voices = !s.voices,
        Item::ChatModel => {
            if change == 0 {
                return Some(Action::Edit);
            }
            let n = CHAT_MODELS.len() as i32;
            let at = CHAT_MODELS.iter().position(|m| *m == s.chat_model).map_or(-1, |i| i as i32);
            let next = if at < 0 && change < 0 { n - 1 } else { (at + change.signum()).rem_euclid(n) };
            s.chat_model = CHAT_MODELS[next as usize].to_string();
        }
        Item::ApiKey => return (change == 0).then_some(Action::Edit),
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
    (shared, density): (Res<Shared>, Res<Density>),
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
        let want = match &menu.editing {
            Some((row, typed)) if *row == v.0 => {
                let shown = if ITEMS[v.0] == Item::ApiKey { mask(typed) } else { shorten(typed) };
                format!("{shown}_")
            }
            _ => {
                let host = (!shared.host).then_some(density.0);
                ITEMS[v.0].value(&settings, fullscreen, host).unwrap_or_default()
            }
        };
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
        apply(Item::Fov, 1, &mut s, &mut w, false);
        assert_eq!(s.fov, 75.0);
        for _ in 0..20 {
            apply(Item::Fov, 1, &mut s, &mut w, false);
        }
        assert_eq!(s.fov, 110.0);
        // Picking the row at the top wraps round to the bottom.
        apply(Item::Fov, 0, &mut s, &mut w, false);
        assert_eq!(s.fov, 50.0);
        for _ in 0..30 {
            apply(Item::MouseSens, -1, &mut s, &mut w, false);
        }
        assert!((s.mouse_sens - 0.1).abs() < 1e-4);
        assert!(matches!(apply(Item::Quit, 0, &mut s, &mut w, false), Some(Action::Quit)));
        assert!(apply(Item::Quit, 1, &mut s, &mut w, false).is_none());
        // Chat models step through the suggestions, and picking the row starts typing.
        apply(Item::ChatModel, 1, &mut s, &mut w, false);
        assert_eq!(s.chat_model, CHAT_MODELS[1]);
        apply(Item::ChatModel, -1, &mut s, &mut w, false);
        apply(Item::ChatModel, -1, &mut s, &mut w, false);
        assert_eq!(s.chat_model, CHAT_MODELS[CHAT_MODELS.len() - 1]);
        assert!(matches!(apply(Item::ChatModel, 0, &mut s, &mut w, false), Some(Action::Edit)));
        commit(Item::ChatModel, "  some/model  ", &mut s);
        assert_eq!(s.chat_model, "some/model");
        commit(Item::ChatModel, "", &mut s);
        assert_eq!(s.chat_model, "some/model");
        assert_eq!(mask("sk-or-v1-1234abcd"), "••••abcd");
        // Density sliders step by 10% up to their top, and can't be changed while following.
        let peds = Item::Density(density::PEDS);
        apply(peds, 1, &mut s, &mut w, false);
        assert_eq!(s.density[density::PEDS], 110);
        apply(peds, 1, &mut s, &mut w, true);
        assert_eq!(s.density[density::PEDS], 110);
        for _ in 0..30 {
            apply(peds, -1, &mut s, &mut w, false);
        }
        assert_eq!(s.density[density::PEDS], 0);
        assert_eq!(slider(100, 200), "[######------] 100%");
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
