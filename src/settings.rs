//! Player settings changed from the pause menu, saved to `settings.txt` in the working
//! directory (one `key = value` per line) so they survive a restart.

use bevy::prelude::*;

use crate::shadows::ShadowQuality;

/// Off / Low / Medium / High, for the graphics settings (the same scale as shadows).
pub type Level = ShadowQuality;

const FILE: &str = "settings.txt";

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
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mouse_sens: 1.0,
            pad_look: 1.0,
            invert_y: false,
            fov: 70.0,
            shadows: ShadowQuality::default(),
            shadows_saved: false,
            ssao: Level::Medium,
            bloom: Level::Low,
            clouds: true,
            ssao_saved: false,
            bloom_saved: false,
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
                "shadows" => {
                    if let Some(q) = ShadowQuality::from_name(value) {
                        self.shadows = q;
                        self.shadows_saved = true;
                    }
                }
                _ => {}
            }
        }
    }

    fn to_text(&self) -> String {
        format!(
            "mouse_sens = {}\npad_look = {}\ninvert_y = {}\nfov = {}\nshadows = {}\nssao = {}\nbloom = {}\nclouds = {}\n",
            self.mouse_sens,
            self.pad_look,
            self.invert_y,
            self.fov,
            self.shadows.name(),
            self.ssao.name(),
            self.bloom.name(),
            self.clouds
        )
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
            shadows_saved: true,
            ssao: Level::High,
            bloom: Level::Off,
            clouds: false,
            ssao_saved: true,
            bloom_saved: true,
        };
        let mut back = Settings::default();
        back.parse(&format!("# a comment\nnonsense\nfov = banana\n{}", s.to_text()));
        assert_eq!(back, s);
        let mut clamped = Settings::default();
        clamped.parse("mouse_sens = 999\nfov = NaN");
        assert_eq!(clamped.mouse_sens, 5.0);
        assert_eq!(clamped.fov, 70.0);
    }
}
