//! Player settings changed from the pause menu, saved to `settings.txt` in the working
//! directory (one `key = value` per line) so they survive a restart.

use bevy::prelude::*;

use crate::{density::KINDS, shadows::ShadowQuality};

/// Off / Low / Medium / High, for the graphics settings (the same scale as shadows).
pub type Level = ShadowQuality;

const FILE: &str = "settings.txt";

/// Chat models the menu steps through (any OpenRouter model id can be typed in instead).
/// Fast, cheap, non-reasoning models suit: a line is wanted within a second or so.
pub const CHAT_MODELS: [&str; 4] = [
    "anthropic/claude-haiku-5.5",
    "google/gemini-3.5-flash-lite",
    "mistralai/mistral-5-flash",
    "deepseek/deepseek-v4.1-flash-1214",
];

#[derive(Resource, Clone, PartialEq, Debug)]
pub struct Settings {
    /// Multiplier on the mouse look speed.
    pub mouse_sens: f32,
    /// Multiplier on the right-stick look speed.
    pub pad_look: f32,
    /// Pushing the mouse or stick up looks down.
    pub invert_y: bool,
    /// Field of view at rest, in degrees (it widens with speed).
    pub fov: f32,
    /// Realtime sun shadows.
    pub shadows: ShadowQuality,
    /// Pedestrians react out loud (see voices.rs).
    pub voices: bool,
    /// The OpenRouter chat model that writes their lines.
    pub chat_model: String,
    /// OpenRouter API key. Empty: use OPENROUTER_API_KEY from the environment instead.
    pub openrouter_key: String,
    /// Whether the settings file chose the shadow quality (if not, software renderers
    /// start with shadows off). Not saved itself.
    pub shadows_saved: bool,
    /// Screen-space ambient occlusion: soft shadowing in creases and corners.
    pub ssao: Level,
    /// A soft glow round bright things.
    pub bloom: Level,
    /// Cloud meshes in the sky.
    pub clouds: bool,
    /// Whether the settings file chose SSAO and bloom (if not, software renderers start
    /// with them off). Not saved themselves.
    pub ssao_saved: bool,
    pub bloom_saved: bool,
    /// How many birds, planes, pedestrians and cars, in percent (see density.rs). The
    /// host's count in multiplayer.
    pub density: [u16; 4],
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mouse_sens: 1.0,
            pad_look: 1.0,
            invert_y: false,
            fov: 70.0,
            shadows: ShadowQuality::default(),
            voices: true,
            chat_model: CHAT_MODELS[0].to_string(),
            openrouter_key: String::new(),
            shadows_saved: false,
            ssao: Level::Medium,
            bloom: Level::Low,
            clouds: true,
            ssao_saved: false,
            bloom_saved: false,
            density: [100; 4],
        }
    }
}

impl Settings {
    /// Reads the settings file, keeping the default for anything missing or unreadable.
    pub fn load() -> Self {
        let mut s = Settings::default();
        if let Ok(text) = std::fs::read_to_string(FILE) {
            s.parse(&text);
        }
        s
    }

    fn parse(&mut self, text: &str) {
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            let num = value.parse::<f32>().ok().filter(|v| v.is_finite());
            match key.trim() {
                "mouse_sens" => self.mouse_sens = num.map_or(self.mouse_sens, |v| v.clamp(0.1, 5.0)),
                "pad_look" => self.pad_look = num.map_or(self.pad_look, |v| v.clamp(0.1, 5.0)),
                "invert_y" => self.invert_y = value == "true",
                "fov" => self.fov = num.map_or(self.fov, |v| v.clamp(40.0, 120.0)),
                "ssao" => {
                    if let Some(q) = Level::from_name(value) {
                        self.ssao = q;
                        self.ssao_saved = true;
                    }
                }
                "bloom" => {
                    if let Some(q) = Level::from_name(value) {
                        self.bloom = q;
                        self.bloom_saved = true;
                    }
                }
                "clouds" => self.clouds = value != "false",
                "voices" => self.voices = value != "false",
                "chat_model" if !value.is_empty() => self.chat_model = value.to_string(),
                "openrouter_key" => self.openrouter_key = value.to_string(),
                "shadows" => {
                    if let Some(q) = ShadowQuality::from_name(value) {
                        self.shadows = q;
                        self.shadows_saved = true;
                    }
                }
                k => {
                    if let (Some(i), Some(v)) = (KINDS.iter().position(|kind| kind.key == k), num) {
                        self.density[i] = (v.round().max(0.0) as u16).min(KINDS[i].max_pct);
                    }
                }
            }
        }
    }

    fn to_text(&self) -> String {
        let mut text = format!(
            "mouse_sens = {}\npad_look = {}\ninvert_y = {}\nfov = {}\nshadows = {}\nssao = {}\nbloom = {}\nclouds = {}\nvoices = {}\nchat_model = {}\nopenrouter_key = {}\n",
            self.mouse_sens,
            self.pad_look,
            self.invert_y,
            self.fov,
            self.shadows.name(),
            self.ssao.name(),
            self.bloom.name(),
            self.clouds,
            self.voices,
            self.chat_model,
            self.openrouter_key,
        );
        for (kind, pct) in KINDS.iter().zip(self.density) {
            text += &format!("{} = {pct}\n", kind.key);
        }
        text
    }
}

pub struct SettingsPlugin;

impl Plugin for SettingsPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Settings::load()).add_systems(Last, save_settings);
    }
}

fn save_settings(settings: Res<Settings>) {
    // Autopilot test runs leave the player's settings alone.
    if settings.is_changed() && !settings.is_added() && std::env::var("GRAPPLE_AUTOPILOT").is_err() {
        if let Err(e) = std::fs::write(FILE, settings.to_text()) {
            warn!("couldn't save {FILE}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_ignores_junk() {
        let s = Settings {
            mouse_sens: 1.5,
            pad_look: 0.7,
            invert_y: true,
            fov: 85.0,
            shadows: ShadowQuality::High,
            voices: false,
            chat_model: "some/model-id:free".into(),
            openrouter_key: "sk-or-v1-abc".into(),
            shadows_saved: true,
            ssao: Level::High,
            bloom: Level::Off,
            clouds: false,
            ssao_saved: true,
            bloom_saved: true,
            density: [30, 250, 0, 200],
        };
        let mut back = Settings::default();
        back.parse(&format!("# a comment\nnonsense\nfov = banana\n{}", s.to_text()));
        assert_eq!(back, s);
        let mut clamped = Settings::default();
        clamped.parse("mouse_sens = 999\nfov = NaN\nped_density = 5000\ncar_density = -3");
        assert_eq!(clamped.mouse_sens, 5.0);
        assert_eq!(clamped.fov, 70.0);
        assert_eq!(clamped.density, [100, 100, 200, 0]);
    }
}
