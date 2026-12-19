//! Voices: pedestrians (and Pip) say things out loud when something happens to them.
//!
//! Nothing is scripted. When someone is knocked flying, sees someone burst apart, or
//! Pip loses a limb, we describe the moment and the character to a chat model on
//! OpenRouter (the model and key are set in the pause menu), and it improvises what
//! they blurt out. Piper, a small text-to-speech engine that runs on this machine,
//! then speaks the line in that character's own voice, and it plays from where they
//! are. A subtitle shows it too.
//!
//! Each pedestrian's character (name, age, job, temperament) comes from their shared
//! id, so they stay the same person for as long as they live, and they remember the
//! last few things they said. Their voice is one of the voice model's ~900 speakers,
//! also picked by id, pitched up for mice and down for deer.
//!
//! Lines take a second or so to arrive. Requests run on their own threads, so the game
//! never waits for them; a few at most are in flight at once, and each person has a
//! short cooldown, so a pile-up doesn't set off a hundred requests.
//!
//! The player can also talk to whoever's nearest (see chat.rs): their replies come
//! through here too, written with what's happened to them today in mind.
//!
//! Piper isn't in the repository: `fetch-piper.sh` downloads it, and its voice, into
//! assets/piper/. Without it, or without a key, everything here quietly does nothing.

use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, channel},
    },
    time::Duration,
};

use bevy::prelude::*;
use rand::{Rng, SeedableRng, rngs::StdRng};

use crate::{Player, pedestrians::Pedestrian, settings::Settings, sound};

const OPENROUTER_CHAT: &str = "https://openrouter.ai/api/v1/chat/completions";
/// How far away (m) things can happen and still get a reaction.
const HEAR_RANGE: f32 = 40.0;
/// How far away (m) a bystander can be to react to something they saw.
const WITNESS_RANGE: f32 = 22.0;
/// Lines being written or spoken at once.
const MAX_IN_FLIGHT: usize = 4;
/// Seconds before the same person can be asked for another line.
const PED_COOLDOWN: f32 = 3.0;
const PIP_COOLDOWN: f32 = 1.0;
/// A line that takes longer than this to arrive is dropped: the moment has passed.
const STALE_AFTER: f32 = 20.0;
/// How many of their own lines each person remembers.
const MEMORY: usize = 4;
/// How long a subtitle stays up (s).
const SUBTITLE_SECS: f32 = 5.0;
/// Pip's voice, out of the voice model's speakers.
const PIP_SPEAKER: u32 = 113;

pub struct VoicesPlugin;

impl Plugin for VoicesPlugin {
    fn build(&self, app: &mut App) {
        install_tls();
        let (tx, rx) = channel();
        app.add_message::<Bark>()
            .add_message::<Said>()
            .insert_resource(Voices {
                tx,
                rx: Mutex::new(rx),
                piper: Arc::new(Mutex::new(Piper::find())),
                in_flight: 0,
                last_asked: HashMap::new(),
                said: HashMap::new(),
                events: HashMap::new(),
                last_error: f32::NEG_INFINITY,
            })
            .init_resource::<Subtitles>()
            .add_systems(Startup, (setup_subtitles, warm_up))
            .add_systems(Update, (ask, hear, show_subtitles).chain().after(crate::injury::apply_injuries));
    }
}

/// Something worth reacting to. Sent by pedestrians.rs and injury.rs.
#[derive(Message, Clone, Debug)]
pub enum Bark {
    /// A pedestrian was hit by something.
    Hit { ped: Entity, by: Hitter, speed: f32, already_down: bool },
    /// Someone burst apart here.
    Splat { at: Vec3 },
    /// The local player lost a limb (they have `left` limbs left).
    LimbLost { limb: &'static str, left: u32, speed: f32, landing: bool, at: Vec3 },
    /// The local player was killed.
    PlayerDied { at: Vec3 },
}

/// A conversation reply (see chat.rs) has been spoken, or couldn't be.
#[derive(Message, Clone, Debug)]
pub struct Said {
    pub ped: Entity,
    pub text: Result<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hitter {
    Player,
    OtherPlayer,
    Car,
    FlyingPerson,
}

/// Who a line is for.
#[derive(Clone, Copy, Debug)]
enum Speaker {
    Ped { entity: Entity, id: u16 },
    Pip,
}

/// A finished line, or what went wrong.
struct Line {
    who: Speaker,
    name: String,
    asked_at: f32,
    result: Result<(String, Vec<f32>, u32), String>,
    pitch: f32,
    /// A reply in a conversation, rather than a reaction.
    chat: bool,
}

#[derive(Resource)]
pub struct Voices {
    tx: Sender<Line>,
    rx: Mutex<Receiver<Line>>,
    piper: Arc<Mutex<Option<Piper>>>,
    in_flight: usize,
    /// When each pedestrian id (or u32::MAX for Pip) was last asked for a line.
    last_asked: HashMap<u32, f32>,
    /// Each pedestrian's (or Pip's) last few lines.
    said: HashMap<u32, VecDeque<String>>,
    /// The last few things that happened to each pedestrian.
    events: HashMap<u32, VecDeque<String>>,
    /// When we last showed an error, so they don't flood the screen.
    last_error: f32,
}

fn memory_key(who: Speaker) -> u32 {
    match who {
        Speaker::Ped { id, .. } => id as u32,
        Speaker::Pip => u32::MAX,
    }
}

/// The OpenRouter key: the menu's, else OPENROUTER_API_KEY or GRAPPLE_OPENROUTER_KEY
/// (run-windows.sh only passes GRAPPLE_* variables through to Windows).
pub fn api_key(settings: &Settings) -> Option<String> {
    let k = settings.openrouter_key.trim();
    if !k.is_empty() {
        return Some(k.to_string());
    }
    ["OPENROUTER_API_KEY", "GRAPPLE_OPENROUTER_KEY"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .map(|k| k.trim().to_string())
        .find(|k| !k.is_empty())
}

/// Starts Piper at launch so the first line doesn't wait for it to load its voice.
fn warm_up(voices: Res<Voices>) {
    let piper = voices.piper.clone();
    std::thread::spawn(move || {
        if let Some(p) = piper.lock().unwrap().as_mut() {
            match p.say("Okay.", 0) {
                Ok(_) => info!("voices: piper ready ({} speakers)", p.speakers),
                Err(e) => warn!("voices: piper didn't start: {e}"),
            }
        }
    });
}

/// Turns this frame's barks into requests for lines.
#[allow(clippy::too_many_arguments)]
fn ask(
    mut barks: MessageReader<Bark>,
    mut voices: ResMut<Voices>,
    settings: Res<Settings>,
    time: Res<Time>,
    peds: Query<(Entity, &Pedestrian, &GlobalTransform)>,
    player: Single<&GlobalTransform, With<Player>>,
    mut subtitles: ResMut<Subtitles>,
) {
    let barks: Vec<Bark> = barks.read().cloned().collect();
    if barks.is_empty() || !settings.voices {
        return;
    }
    let now = time.elapsed_secs();
    let Some(key) = api_key(&settings) else {
        if now - voices.last_error > 30.0 {
            voices.last_error = now;
            subtitles.error("Voices need an OpenRouter key: Esc > OpenRouter key".into());
        }
        return;
    };
    // Busy (speaking a line) means it's there.
    let installed = voices.piper.try_lock().map(|p| p.as_ref().map(|p| p.speakers)).unwrap_or(Some(0));
    let Some(speakers) = installed else {
        if now - voices.last_error > 30.0 {
            voices.last_error = now;
            subtitles.error("Voices need Piper: run fetch-piper.sh".into());
        }
        return;
    };
    // (Piper takes the speaker modulo its count, so any number works when unknown.)
    let speakers = if speakers == 0 { u32::MAX } else { speakers };
    let ear = player.translation();
    let mut rng = rand::rng();

    for bark in barks {
        // (who, what happened to them)
        let mut asks: Vec<(Speaker, String)> = Vec::new();
        match bark {
            Bark::Hit { ped, by, speed, already_down } => {
                if let Ok((e, p, tf)) = peds.get(ped) {
                    if tf.translation().distance(ear) < HEAR_RANGE {
                        asks.push((Speaker::Ped { entity: e, id: p.id() }, hit_event(by, speed, already_down, p.hits())));
                    }
                }
            }
            Bark::Splat { at } => {
                if let Some(w) = witness(&peds, at) {
                    asks.push((w, "Right next to you, someone was hit so hard they burst apart into pieces. Bits of them are everywhere.".into()));
                }
            }
            Bark::LimbLost { limb, left, speed, landing, at } => {
                let what = if landing { "hit the ground" } else { "slammed into something" };
                let left = match left {
                    0 => "You have no arms or legs left.".to_string(),
                    1 => "You have one limb left.".to_string(),
                    n => format!("You have {n} limbs left."),
                };
                asks.push((
                    Speaker::Pip,
                    format!("You {what} at {:.0} km/h and your {limb} just came clean off. {left}", speed * 3.6),
                ));
                if rng.random_bool(0.6) {
                    if let Some(w) = witness(&peds, at) {
                        asks.push((w, format!("That grappling-hook kid just crashed nearby and their {limb} flew off and landed near you.")));
                    }
                }
            }
            Bark::PlayerDied { at } => {
                if let Some(w) = witness(&peds, at) {
                    asks.push((w, "That grappling-hook kid just smashed into something so hard they burst apart, right in front of you.".into()));
                }
            }
        }

        for (who, event) in asks {
            if voices.in_flight >= MAX_IN_FLIGHT {
                return;
            }
            let mk = memory_key(who);
            let cooldown = if matches!(who, Speaker::Pip) { PIP_COOLDOWN } else { PED_COOLDOWN };
            if voices.last_asked.get(&mk).is_some_and(|&t| now - t < cooldown) {
                continue;
            }
            voices.last_asked.insert(mk, now);
            voices.in_flight += 1;
            remember(voices.events.entry(mk).or_default(), event.clone());

            let (name, character, speaker, pitch) = match who {
                Speaker::Pip => ("Pip".to_string(), PIP.to_string(), PIP_SPEAKER % speakers, 1.0),
                Speaker::Ped { entity, id } => {
                    let Ok((_, p, _)) = peds.get(entity) else { continue };
                    let who = Character::new(id, p.species_name(), p.size());
                    (who.name.clone(), who.describe(), id as u32 * 7919 % speakers, who.pitch())
                }
            };
            let history = voices.said.get(&mk).map(|v| v.iter().cloned().collect::<Vec<_>>()).unwrap_or_default();
            let messages = serde_json::json!([
                { "role": "system", "content": SYSTEM },
                { "role": "user", "content": user_prompt(&character, &event, &history) },
            ]);
            voices.speak_later(Speech {
                who,
                name,
                key: key.clone(),
                model: settings.chat_model.clone(),
                messages,
                speaker,
                pitch,
                asked_at: now,
                chat: false,
            });
        }
    }
}

fn remember(memory: &mut VecDeque<String>, s: String) {
    memory.push_back(s);
    while memory.len() > MEMORY {
        memory.pop_front();
    }
}

/// A line to write and speak on a worker thread.
struct Speech {
    who: Speaker,
    name: String,
    key: String,
    model: String,
    messages: serde_json::Value,
    speaker: u32,
    pitch: f32,
    asked_at: f32,
    chat: bool,
}

impl Voices {
    fn speak_later(&self, s: Speech) {
        let tx = self.tx.clone();
        let piper = self.piper.clone();
        std::thread::spawn(move || {
            let max_tokens = if s.chat { 300 } else { 200 };
            let result = complete(&s.key, &s.model, s.messages, max_tokens, !s.chat).and_then(|text| {
                let mut piper = piper.lock().unwrap();
                let p = piper.as_mut().ok_or("Piper isn't installed (run fetch-piper.sh)")?;
                let (samples, rate) = p.say(&text, s.speaker)?;
                Ok((text, samples, rate))
            });
            let _ = tx.send(Line { who: s.who, name: s.name, asked_at: s.asked_at, result, pitch: s.pitch, chat: s.chat });
        });
    }

    /// Asks pedestrian `ped` to reply to a conversation with Pip: `talk` is what's been
    /// said so far, oldest first, each marked true if Pip said it. The reply comes back
    /// as a `Said` message once it's been spoken.
    pub fn reply(&mut self, settings: &Settings, now: f32, ped: Entity, who: &Pedestrian, talk: &[(bool, String)]) -> Result<(), String> {
        let key = api_key(settings).ok_or("no OpenRouter key (Esc > OpenRouter key)")?;
        let speakers = self.piper.try_lock().map(|p| p.as_ref().map(|p| p.speakers)).unwrap_or(Some(u32::MAX));
        let speakers = speakers.ok_or("Piper isn't installed (run fetch-piper.sh)")?;
        let id = who.id();
        let character = Character::new(id, who.species_name(), who.size());
        let mk = id as u32;
        let mut about = format!("{}\n\nYou were walking down the street.", character.describe());
        if let Some(events) = self.events.get(&mk).filter(|e| !e.is_empty()) {
            about.push_str(" Things that have happened to you today, oldest first:");
            for e in events {
                about.push_str("\n- ");
                about.push_str(e);
            }
        }
        let mut messages = vec![serde_json::json!({ "role": "system", "content": format!("{CHAT_SYSTEM}\n\n{about}") })];
        for (pip, text) in talk {
            let role = if *pip { "user" } else { "assistant" };
            messages.push(serde_json::json!({ "role": role, "content": text }));
        }
        self.in_flight += 1;
        self.speak_later(Speech {
            who: Speaker::Ped { entity: ped, id },
            name: character.name.clone(),
            key,
            model: settings.chat_model.clone(),
            messages: serde_json::Value::Array(messages),
            speaker: id as u32 * 7919 % speakers.max(1),
            pitch: character.pitch(),
            asked_at: now,
            chat: true,
        });
        Ok(())
    }
}

/// A pedestrian's name, as their character has it.
pub fn name_of(who: &Pedestrian) -> String {
    Character::new(who.id(), who.species_name(), who.size()).name
}

/// The nearest pedestrian on their feet within sight of `at`, if any.
fn witness(peds: &Query<(Entity, &Pedestrian, &GlobalTransform)>, at: Vec3) -> Option<Speaker> {
    peds.iter()
        .filter(|(_, p, _)| p.is_up())
        .map(|(e, p, tf)| (e, p.id(), tf.translation().distance(at)))
        .filter(|&(_, _, d)| d < WITNESS_RANGE && d > 0.5)
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(entity, id, _)| Speaker::Ped { entity, id })
}

fn hit_event(by: Hitter, speed: f32, already_down: bool, hits: u8) -> String {
    let how = if speed < 9.0 {
        "barrelled into you and knocked you off your feet"
    } else if speed < 17.0 {
        "slammed into you and sent you sprawling"
    } else if speed < 27.0 {
        "smashed into you at full speed and sent you cartwheeling through the air"
    } else {
        "hit you so hard you flew half a block"
    };
    let mut s = match by {
        Hitter::Player | Hitter::OtherPlayer => {
            format!("A kid swinging between buildings on a grappling hook just {how}")
        }
        Hitter::Car => format!("A car going {:.0} km/h just hit you and threw you down the street", speed * 3.6),
        Hitter::FlyingPerson => "Another pedestrian came flying through the air and bowled you over".to_string(),
    };
    if already_down {
        s.push_str(", while you were still lying on the ground");
    }
    s.push('.');
    if hits >= 2 {
        s.push_str(&format!(" That's the {} time today you've been knocked down.", ordinal(hits as u32)));
    }
    s
}

fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// Plays the lines that have come back.
fn hear(
    mut commands: Commands,
    mut voices: ResMut<Voices>,
    time: Res<Time>,
    exists: Query<(), With<Pedestrian>>,
    mut subtitles: ResMut<Subtitles>,
    mut said: MessageWriter<Said>,
) {
    let now = time.elapsed_secs();
    let lines: Vec<Line> = voices.rx.lock().unwrap().try_iter().collect();
    for line in lines {
        voices.in_flight = voices.in_flight.saturating_sub(1);
        let (text, samples, rate) = match line.result {
            Ok(r) => r,
            Err(e) if line.chat => {
                if let Speaker::Ped { entity, .. } = line.who {
                    said.write(Said { ped: entity, text: Err(e) });
                }
                continue;
            }
            Err(e) => {
                warn!("voices: {e}");
                if now - voices.last_error > 10.0 {
                    voices.last_error = now;
                    subtitles.error(format!("Voice line failed: {e}"));
                }
                continue;
            }
        };
        if now - line.asked_at > STALE_AFTER && !line.chat {
            continue;
        }
        let by = match line.who {
            Speaker::Ped { entity, .. } => {
                if exists.get(entity).is_err() {
                    continue; // gone (splattered) before they could say it
                }
                Some(entity)
            }
            Speaker::Pip => None,
        };
        info!("voices: {} ({:.1}s): {text}", line.name, now - line.asked_at);
        sound::speak(&mut commands, samples, rate, by, 1.0, line.pitch);
        if let (true, Some(ped)) = (line.chat, by) {
            // The conversation panel shows it.
            said.write(Said { ped, text: Ok(text) });
        } else {
            remember(voices.said.entry(memory_key(line.who)).or_default(), text.clone());
            subtitles.say(format!("{}: {text}", line.name));
        }
    }
}

// ---------- the characters ----------

const SYSTEM: &str = "You improvise the voices of pedestrians in Grapple City, a slapstick game. \
The pedestrians are animals (mice, foxes and deer) in clothes, going about their day in the city. \
The player is Pip, a reckless kid who swings between buildings on a grappling hook and constantly \
crashes into things and people.\n\n\
When something happens to a character, reply with ONLY the words they blurt out in that instant, \
in their own voice: usually under 12 words, never more than 20. It must sound unscripted, like a \
real person caught off guard: gasps, interjections, cut-off words, stammering, repeating \
themselves, changing thought mid-sentence. Make it specific to who they are and what they were \
in the middle of doing. Not a clever one-liner, not a movie quip.\n\n\
Write it exactly as it should be spoken: spell out yells and noises as they'd sound (AAGH, \
OW OW OW, hhhuh). No quotation marks, stage directions, asterisks, emoji, or narration. Mild \
swearing is fine. Never repeat something they've already said.";

const CHAT_SYSTEM: &str = "You are playing one pedestrian in Grapple City, a slapstick game. \
The pedestrians are animals (mice, foxes and deer) in clothes, going about their day in the city. \
Pip, the player, a reckless kid who swings around the city on a grappling hook and crashes into \
everything, has stopped to talk to you, and you're answering out loud.\n\n\
Stay in character as the person described below. Their personality, job, mood and what's \
happened to them today all colour how they talk: if a grappling-hook kid knocked them flying \
earlier, they may well be angry, scared or suspicious that it was Pip. Talk like a real person \
in a quick street conversation: usually one or two short sentences, casual, with natural \
hesitations, never a speech. Reply with only the spoken words: no quotation marks, stage \
directions, asterisks, emoji or narration. Mild swearing is fine. Never say you're an AI or a \
character in a game.";

const PIP: &str = "You are Pip, the player: a fearless, cocky kid daredevil who swings around \
the city on a grappling hook and treats getting hurt as part of the fun, though it still hurts.";

fn user_prompt(character: &str, event: &str, history: &[String]) -> String {
    let mut s = format!("{character}\n\nWhat just happened: {event}");
    if !history.is_empty() {
        s.push_str("\n\nThings you've already said today (don't repeat them):");
        for h in history {
            s.push_str("\n- ");
            s.push_str(h);
        }
    }
    s
}

/// A pedestrian's character, the same every time for the same id.
struct Character {
    name: String,
    age: u32,
    species: &'static str,
    /// 0 (smallest) ..= 255 (largest) for their species.
    size: u8,
    job: &'static str,
    temperament: &'static str,
}

const FIRST_NAMES: [&str; 40] = [
    "Marjorie", "Dev", "Ollie", "Pam", "Gus", "Theo", "Rosa", "Barry", "Inez", "Walt", "Lucia",
    "Doug", "Priya", "Hank", "Edith", "Sam", "Yusuf", "Bev", "Kenji", "Agnes", "Mo", "Delia",
    "Fitz", "Nadia", "Clive", "June", "Ray", "Tilly", "Omar", "Gloria", "Stan", "Wren", "Felix",
    "Norma", "Ike", "Celeste", "Vic", "Harriet", "Linus", "Dot",
];
const JOBS: [&str; 32] = [
    "a barista on a break", "an accountant late for a meeting", "a retired schoolteacher",
    "a bike courier", "a street magician", "a dentist", "a tourist with a map", "a plumber",
    "a hot dog vendor", "a yoga instructor", "a security guard", "a museum curator",
    "a philosophy student", "a wedding photographer", "a nurse coming off a night shift",
    "a real estate agent", "a jazz trumpeter", "a city council member", "a dog walker",
    "a pastry chef", "an insurance salesman", "a librarian", "a personal trainer",
    "a conspiracy podcaster", "a florist", "a lawyer", "a pigeon enthusiast",
    "a startup founder", "a crossing guard", "an opera singer", "a taxi driver", "a mime",
];
const TEMPERAMENTS: [&str; 24] = [
    "Easily flustered and very polite", "Short-tempered and loud", "Melodramatic about everything",
    "Unshakably cheerful", "Deeply anxious", "Grumpy and sarcastic", "Posh and indignant",
    "Laid-back and slow to react", "A total hypochondriac", "Competitive and proud",
    "Absent-minded", "Fiercely litigious", "Gentle and forgiving", "Nosy and gossipy",
    "Stoic, tries to act unbothered", "Very religious", "Has been having the worst week",
    "Thinks everything is a sign from the universe", "Constantly on the phone",
    "Overly technical and precise", "Nervous and squeaky", "Old-fashioned and formal",
    "Jittery from too much coffee", "Hopelessly romantic",
];

impl Character {
    fn new(id: u16, species: &'static str, size: u8) -> Self {
        let mut rng = StdRng::seed_from_u64(0x9e37_79b9 ^ id as u64);
        Character {
            name: FIRST_NAMES[rng.random_range(0..FIRST_NAMES.len())].to_string(),
            age: rng.random_range(16..86),
            species,
            size,
            job: JOBS[rng.random_range(0..JOBS.len())],
            temperament: TEMPERAMENTS[rng.random_range(0..TEMPERAMENTS.len())],
        }
    }

    fn describe(&self) -> String {
        let size = match self.size {
            0..=70 => "small ",
            186..=255 => "big ",
            _ => "",
        };
        format!(
            "You are {}, a {}-year-old {size}{}, {}. {}.",
            self.name, self.age, self.species, self.job, self.temperament
        )
    }

    /// Playback speed for their voice: mice squeak, deer rumble, and smaller is higher.
    fn pitch(&self) -> f32 {
        let base = match self.species {
            "mouse" => 1.16,
            "deer" => 0.9,
            _ => 1.0,
        };
        base * (1.04 - 0.08 * self.size as f32 / 255.0)
    }
}

// ---------- OpenRouter ----------

/// Off Windows, ureq is built without a crypto provider (see Cargo.toml): use ring.
fn install_tls() {
    #[cfg(not(windows))]
    {
        // (Deprecated only for lacking post-quantum key exchange.)
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

/// Asks the chat model for a line (just its first line if `one_line`). Runs on a
/// worker thread.
fn complete(key: &str, model: &str, messages: serde_json::Value, max_tokens: u32, one_line: bool) -> Result<String, String> {
    let body = serde_json::json!({
        "model": model,
        "messages": messages,
        "max_tokens": max_tokens,
        "temperature": 1.0,
    });
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    // On Windows, schannel checks the certificate against Windows' own trusted roots:
    // given a separate root list instead it fails to match OpenRouter's chain ("unable
    // to find any user-specified roots in the final cert chain").
    let tls = if cfg!(windows) {
        TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier)
    } else {
        TlsConfig::builder().provider(TlsProvider::Rustls)
    }
    .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut resp = agent
        .post(OPENROUTER_CHAT)
        .header("Authorization", &format!("Bearer {key}"))
        .header("Content-Type", "application/json")
        .header("X-Title", "Grapple City")
        .send(body.to_string())
        .map_err(|e| format!("couldn't reach OpenRouter: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().map_err(|e| format!("bad response: {e}"))?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|_| format!("OpenRouter {status}: {text:.200}"))?;
    if status != 200 {
        let msg = json["error"]["message"].as_str().unwrap_or(&text);
        return Err(format!("OpenRouter {status}: {msg:.200}"));
    }
    let content = json["choices"][0]["message"]["content"].as_str().unwrap_or("");
    let content = if one_line {
        content.to_string()
    } else {
        content.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
    };
    clean_line(&content).ok_or_else(|| format!("{model} gave an empty line"))
}

/// Strips what shouldn't be spoken: quotes, stage directions, a leading "Name:".
fn clean_line(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut depth = 0;
    for c in raw.trim().lines().map(str::trim).find(|l| !l.is_empty())?.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            // Asterisks mark emphasis as often as actions: keep the words.
            '*' | '"' | '“' | '”' => {}
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let mut line = out.split_whitespace().collect::<Vec<_>>().join(" ");
    // "Marjorie: Ow!" -> "Ow!"
    if let Some((head, rest)) = line.split_once(": ") {
        if head.split_whitespace().count() <= 2 && !rest.is_empty() {
            line = rest.to_string();
        }
    }
    let line: String = line.chars().take(400).collect();
    (line.chars().any(char::is_alphabetic)).then_some(line)
}

// ---------- Piper ----------

/// A running Piper, reading one JSON request per line and writing each line's speech
/// to a WAV file, whose path it prints back.
struct Piper {
    exe: PathBuf,
    model: PathBuf,
    proc: Option<(Child, ChildStdin, BufReader<ChildStdout>)>,
    speakers: u32,
    out_dir: PathBuf,
    count: u64,
}

impl Piper {
    /// Looks for Piper and its voice under assets/piper/ (see fetch-piper.sh).
    fn find() -> Option<Self> {
        let exe_name = if cfg!(windows) { "windows/piper/piper.exe" } else { "linux/piper/piper" };
        let mut roots: Vec<PathBuf> = vec![PathBuf::from("assets")];
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                roots.push(dir.join("assets"));
            }
        }
        if let Ok(dir) = std::env::var("CARGO_MANIFEST_DIR") {
            roots.push(Path::new(&dir).join("assets"));
        }
        let root = roots.into_iter().map(|r| r.join("piper")).find(|r| r.join(exe_name).is_file() && r.join("voice.onnx").is_file());
        let Some(root) = root else {
            info!("voices: piper not found in assets/piper (run fetch-piper.sh)");
            return None;
        };
        let speakers = std::fs::read_to_string(root.join("voice.onnx.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|j| j["num_speakers"].as_u64())
            .unwrap_or(1)
            .max(1) as u32;
        let out_dir = std::env::temp_dir().join(format!("grapple-city-voices-{}", std::process::id()));
        Some(Piper {
            exe: root.join(exe_name),
            model: root.join("voice.onnx"),
            proc: None,
            speakers,
            out_dir,
            count: 0,
        })
    }

    fn start(&mut self) -> Result<(), String> {
        std::fs::create_dir_all(&self.out_dir).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&self.exe);
        cmd.arg("--model")
            .arg(&self.model)
            .arg("--json-input")
            .arg("--output_dir")
            .arg(&self.out_dir)
            .arg("--quiet")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| format!("couldn't start piper: {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        self.proc = Some((child, stdin, stdout));
        Ok(())
    }

    /// Speaks `text` as `speaker`: mono samples, and their sample rate.
    fn say(&mut self, text: &str, speaker: u32) -> Result<(Vec<f32>, u32), String> {
        // One retry, in case Piper died since last time.
        match self.try_say(text, speaker) {
            Ok(r) => Ok(r),
            Err(_) => {
                self.stop();
                self.try_say(text, speaker)
            }
        }
    }

    fn try_say(&mut self, text: &str, speaker: u32) -> Result<(Vec<f32>, u32), String> {
        if self.proc.is_none() {
            self.start()?;
        }
        self.count += 1;
        let file = self.out_dir.join(format!("line{}.wav", self.count));
        let request = serde_json::json!({
            "text": text,
            "speaker_id": speaker % self.speakers,
            "output_file": file.to_string_lossy(),
        });
        let (_, stdin, stdout) = self.proc.as_mut().unwrap();
        writeln!(stdin, "{request}").and_then(|_| stdin.flush()).map_err(|e| format!("piper: {e}"))?;
        let mut done = String::new();
        if stdout.read_line(&mut done).map_err(|e| format!("piper: {e}"))? == 0 {
            return Err("piper quit".into());
        }
        let bytes = std::fs::read(&file).map_err(|e| format!("piper's output: {e}"))?;
        let _ = std::fs::remove_file(&file);
        read_wav(&bytes).ok_or_else(|| "piper wrote a bad WAV".into())
    }

    fn stop(&mut self) {
        if let Some((mut child, ..)) = self.proc.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Piper {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.out_dir);
    }
}

/// 16-bit PCM WAV to mono samples, and the sample rate.
fn read_wav(bytes: &[u8]) -> Option<(Vec<f32>, u32)> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    let (mut channels, mut rate, mut bits) = (0u16, 0u32, 0u16);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let len = u32_at(at + 4) as usize;
        let body = at + 8;
        let end = (body + len).min(bytes.len());
        if id == b"fmt " && len >= 16 {
            channels = u16_at(body + 2);
            rate = u32_at(body + 4);
            bits = u16_at(body + 14);
        } else if id == b"data" {
            if bits != 16 || channels == 0 || rate == 0 {
                return None;
            }
            let frame = 2 * channels as usize;
            let samples = bytes[body..end]
                .chunks_exact(frame)
                .map(|f| i16::from_le_bytes([f[0], f[1]]) as f32 / 32768.0)
                .collect();
            return Some((samples, rate));
        }
        at = body + len + (len & 1);
    }
    None
}

// ---------- subtitles ----------

#[derive(Resource, Default)]
struct Subtitles {
    /// (text, when it went up, whether it's an error)
    lines: Vec<(String, f32, bool)>,
    pending: Vec<(String, bool)>,
}

impl Subtitles {
    fn say(&mut self, text: String) {
        self.pending.push((text, false));
    }

    fn error(&mut self, text: String) {
        self.pending.push((text, true));
    }
}

#[derive(Component)]
struct SubtitleText;

fn setup_subtitles(mut commands: Commands) {
    commands
        .spawn(Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(48.0),
            width: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            ..default()
        })
        .with_children(|c| {
            c.spawn((
                SubtitleText,
                Text::new(""),
                TextFont {
                    font_size: FontSize::Px(20.0),
                    ..default()
                },
                TextLayout::justify(Justify::Center),
                TextShadow::default(),
                Node {
                    max_width: Val::Px(900.0),
                    ..default()
                },
            ));
        });
}

fn show_subtitles(time: Res<Time>, mut subs: ResMut<Subtitles>, mut text: Single<&mut Text, With<SubtitleText>>) {
    let now = time.elapsed_secs();
    let pending = std::mem::take(&mut subs.pending);
    subs.lines.extend(pending.into_iter().map(|(t, err)| (t, now, err)));
    subs.lines.retain(|l| now - l.1 < SUBTITLE_SECS);
    let skip = subs.lines.len().saturating_sub(3);
    let want = subs.lines[skip..].iter().map(|l| l.0.as_str()).collect::<Vec<_>>().join("\n");
    if text.0 != want {
        text.0 = want;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_lines() {
        assert_eq!(clean_line("\"Ow! My *hip*!\"").as_deref(), Some("Ow! My hip!"));
        assert_eq!(clean_line("(gasps) What the— AAGH!").as_deref(), Some("What the— AAGH!"));
        assert_eq!(clean_line("Marjorie: Ow ow ow.\nExtra line").as_deref(), Some("Ow ow ow."));
        assert_eq!(clean_line("  \n [screams] "), None);
        assert_eq!(clean_line(""), None);
        // A colon later in the line stays.
        assert_eq!(clean_line("Hey you, listen to me: no!").as_deref(), Some("Hey you, listen to me: no!"));
    }

    #[test]
    fn reads_wav() {
        let mut w = Vec::new();
        w.extend(b"RIFF");
        w.extend(&0u32.to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(&16u32.to_le_bytes());
        w.extend(&1u16.to_le_bytes()); // PCM
        w.extend(&1u16.to_le_bytes()); // mono
        w.extend(&22050u32.to_le_bytes());
        w.extend(&44100u32.to_le_bytes());
        w.extend(&2u16.to_le_bytes());
        w.extend(&16u16.to_le_bytes());
        w.extend(b"data");
        w.extend(&4u32.to_le_bytes());
        w.extend(&16384i16.to_le_bytes());
        w.extend(&(-32768i16).to_le_bytes());
        let (s, rate) = read_wav(&w).unwrap();
        assert_eq!(rate, 22050);
        assert_eq!(s, vec![0.5, -1.0]);
        assert!(read_wav(b"nope").is_none());
    }

    /// Needs Piper (fetch-piper.sh): cargo test piper -- --ignored
    #[test]
    #[ignore]
    fn piper_speaks() {
        let mut p = Piper::find().expect("run fetch-piper.sh first");
        assert!(p.speakers > 100);
        for speaker in [0, 450, PIP_SPEAKER] {
            let t = std::time::Instant::now();
            let (samples, rate) = p.say("Ow! My leg! Where did my leg go?", speaker).unwrap();
            let secs = samples.len() as f32 / rate as f32;
            println!("speaker {speaker}: {secs:.2}s of speech at {rate} Hz in {:?}", t.elapsed());
            assert!(secs > 0.5 && secs < 10.0);
        }
    }

    /// Talks to OpenRouter: cargo test openrouter -- --ignored. With OPENROUTER_API_KEY
    /// set it asks for a real line; without, it checks a bad key comes back as an error.
    #[test]
    #[ignore]
    fn openrouter_writes_lines() {
        install_tls();
        let who = Character::new(42, "mouse", 30).describe();
        let prompt = user_prompt(&who, &hit_event(Hitter::Player, 21.0, false, 2), &[]);
        let messages = |p: &str| serde_json::json!([{ "role": "system", "content": SYSTEM }, { "role": "user", "content": p }]);
        match std::env::var("OPENROUTER_API_KEY") {
            Ok(key) => {
                for _ in 0..3 {
                    let t = std::time::Instant::now();
                    let line = complete(&key, crate::settings::CHAT_MODELS[0], messages(&prompt), 200, true).unwrap();
                    println!("{:?}: {line}", t.elapsed());
                }
            }
            Err(_) => {
                let err = complete("sk-or-v1-not-a-key", crate::settings::CHAT_MODELS[0], messages(&prompt), 200, true).unwrap_err();
                println!("{err}");
                assert!(err.starts_with("OpenRouter 401"), "{err}");
            }
        }
    }

    #[test]
    fn characters_are_stable() {
        let a = Character::new(7, "fox", 128).describe();
        assert_eq!(a, Character::new(7, "fox", 128).describe());
        assert!(Character::new(1, "mouse", 0).pitch() > Character::new(1, "deer", 255).pitch());
        assert_eq!(ordinal(2), "2nd");
        assert_eq!(ordinal(12), "12th");
        assert_eq!(ordinal(23), "23rd");
    }
}
