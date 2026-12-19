//! Talking to pedestrians. T opens a text box to talk to whoever's nearest on their feet:
//! type, Enter to say it, and they answer out loud (and in the box) in character, with
//! what's happened to them today in mind (see voices.rs). Enter on an empty line or Esc
//! leaves. They stop and face Pip while you talk, and remember the conversation if you
//! come back to them. Walk off, or knock them flying, and it ends.
//!
//! While the box is open it takes the keyboard and mouse buttons (in PreUpdate, before the
//! menu and gameplay read them), so typing doesn't move Pip.

use std::collections::HashMap;

use bevy::{input::InputSystems, input::keyboard::KeyboardInput, prelude::*};

use crate::{
    Player,
    menu::{Menu, type_text},
    pad::Pad,
    pedestrians::Pedestrian,
    settings::Settings,
    voices::{Said, Voices, name_of},
};

/// How close (m) someone must be to start talking to them.
const TALK_RANGE: f32 = 7.0;
/// Further away than this (m) and the conversation's over.
const LEAVE_RANGE: f32 = 14.0;
/// Lines of conversation shown, and sent to the chat model.
const SHOWN: usize = 6;
const SENT: usize = 20;

pub struct ChatPlugin;

impl Plugin for ChatPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Chat>()
            .add_systems(Startup, build_panel)
            .add_systems(
                PreUpdate,
                chat_input
                    .after(InputSystems)
                    .after(crate::pad::read_pads)
                    .before(crate::menu::MenuInput),
            )
            .add_systems(Update, (keep_talking, show_chat).chain());
    }
}

/// On the pedestrian being talked to: they stand still, facing Pip.
#[derive(Component)]
pub struct Chatting;

#[derive(Resource, Default)]
struct Chat {
    talk: Option<Talk>,
    /// Every conversation so far, by pedestrian id: (said by Pip, words).
    history: HashMap<u16, Vec<(bool, String)>>,
    /// A passing message ("no one's close enough"), and when it goes.
    notice: Option<(String, f32)>,
}

struct Talk {
    ped: Entity,
    id: u16,
    name: String,
    species: &'static str,
    typed: String,
    /// Waiting for them to answer.
    waiting: bool,
    /// Why the last answer didn't come, if it didn't.
    error: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn chat_input(
    mut commands: Commands,
    mut chat: ResMut<Chat>,
    menu: Res<Menu>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    mut pad: ResMut<Pad>,
    mut typed: MessageReader<KeyboardInput>,
    time: Res<Time>,
    settings: Res<Settings>,
    mut voices: ResMut<Voices>,
    peds: Query<(Entity, &Pedestrian, &GlobalTransform)>,
    player: Single<&GlobalTransform, With<Player>>,
) {
    let now = time.elapsed_secs();
    let Some(mut talk) = chat.talk.take() else {
        // Keys typed before the box opens (the T included) mustn't land in it.
        typed.clear();
        if menu.open || !keys.just_pressed(KeyCode::KeyT) {
            return;
        }
        let me = player.translation();
        let nearest = peds
            .iter()
            .filter(|(_, p, _)| p.is_up())
            .map(|(e, p, tf)| (e, p, tf.translation().distance(me)))
            .filter(|&(_, _, d)| d < TALK_RANGE)
            .min_by(|a, b| a.2.total_cmp(&b.2));
        match nearest {
            Some((e, p, _)) => {
                commands.entity(e).insert(Chatting);
                chat.talk = Some(Talk {
                    ped: e,
                    id: p.id(),
                    name: name_of(p),
                    species: p.species_name(),
                    typed: String::new(),
                    waiting: false,
                    error: None,
                });
            }
            None => chat.notice = Some(("No one's close enough to talk to.".into(), now + 2.5)),
        }
        keys.reset_all();
        return;
    };

    let mut leave = false;
    match type_text(&mut talk.typed, &mut typed, &keys) {
        Some(false) => leave = true,
        Some(true) if talk.typed.trim().is_empty() => leave = true,
        Some(true) if !talk.waiting => {
            let words = std::mem::take(&mut talk.typed).trim().to_string();
            let history = chat.history.entry(talk.id).or_default();
            history.push((true, words));
            let recent = &history[history.len().saturating_sub(SENT)..];
            talk.error = match peds.get(talk.ped) {
                Ok((_, p, _)) => voices.reply(&settings, now, talk.ped, p, recent).err(),
                Err(_) => Some("they've gone".into()),
            };
            talk.waiting = talk.error.is_none();
        }
        _ => {}
    }
    if leave {
        commands.entity(talk.ped).try_remove::<Chatting>();
    } else {
        chat.talk = Some(talk);
    }
    crate::menu::reset_keys_for_typing(&mut keys);
    mouse.reset_all();
    *pad = Pad::default();
}

/// Takes in replies, keeps them facing Pip, and ends the conversation if they're gone,
/// knocked down, or left behind.
fn keep_talking(
    mut commands: Commands,
    mut chat: ResMut<Chat>,
    mut said: MessageReader<Said>,
    mut peds: Query<(&Pedestrian, &mut Transform)>,
    player: Single<&Transform, (With<Player>, Without<Pedestrian>)>,
    time: Res<Time>,
) {
    let chat = &mut *chat;
    for s in said.read() {
        let Some(talk) = chat.talk.as_mut().filter(|t| t.ped == s.ped) else {
            // An answer after you'd walked off: they said it anyway.
            continue;
        };
        talk.waiting = false;
        match &s.text {
            Ok(text) => {
                chat.history.entry(talk.id).or_default().push((false, text.clone()));
                talk.error = None;
            }
            Err(e) => talk.error = Some(e.clone()),
        }
    }
    let Some(talk) = &chat.talk else {
        return;
    };
    let over = match peds.get_mut(talk.ped) {
        Ok((p, mut tf)) => {
            let mut to = player.translation - tf.translation;
            to.y = 0.0;
            if p.is_up() && to.length() > 0.3 {
                let face = Transform::default().looking_to(to.normalize(), Vec3::Y).rotation;
                tf.rotation = tf.rotation.slerp(face, (6.0 * time.delta_secs()).min(1.0));
            }
            !p.is_up() || to.length() > LEAVE_RANGE
        }
        Err(_) => true,
    };
    if over {
        commands.entity(talk.ped).try_remove::<Chatting>();
        chat.talk = None;
    }
}

#[derive(Component)]
struct ChatPanel;

#[derive(Component)]
struct ChatText;

fn build_panel(mut commands: Commands) {
    commands
        .spawn((
            ChatPanel,
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(120.0),
                width: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                ..default()
            },
            Visibility::Hidden,
        ))
        .with_children(|c| {
            c.spawn((
                Node {
                    width: Val::Px(640.0),
                    padding: UiRect::all(Val::Px(14.0)),
                    border_radius: BorderRadius::all(Val::Px(8.0)),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.06, 0.09, 0.12, 0.85)),
            ))
            .with_children(|c| {
                c.spawn((
                    ChatText,
                    Text::new(""),
                    TextFont {
                        font_size: FontSize::Px(17.0),
                        ..default()
                    },
                ));
            });
        });
}

fn show_chat(
    mut chat: ResMut<Chat>,
    time: Res<Time>,
    mut panel: Single<&mut Visibility, With<ChatPanel>>,
    mut text: Single<&mut Text, With<ChatText>>,
) {
    let now = time.elapsed_secs();
    if chat.notice.as_ref().is_some_and(|n| now > n.1) {
        chat.notice = None;
    }
    let want = match (&chat.talk, &chat.notice) {
        (Some(talk), _) => {
            let mut s = format!("Talking to {} the {}   (Enter: say it, Esc: leave)\n", talk.name, talk.species);
            let history = chat.history.get(&talk.id).map(Vec::as_slice).unwrap_or_default();
            for (pip, words) in &history[history.len().saturating_sub(SHOWN)..] {
                let who = if *pip { "You" } else { &talk.name };
                s.push_str(&format!("\n{who}: {words}"));
            }
            if let Some(e) = &talk.error {
                s.push_str(&format!("\n(no answer: {e})"));
            }
            if talk.waiting {
                s.push_str(&format!("\n{} is thinking...", talk.name));
            }
            s.push_str(&format!("\n\n> {}_", talk.typed));
            Some(s)
        }
        (None, Some((notice, _))) => Some(notice.clone()),
        (None, None) => None,
    };
    **panel = if want.is_some() { Visibility::Visible } else { Visibility::Hidden };
    let want = want.unwrap_or_default();
    if text.0 != want {
        text.0 = want;
    }
}
