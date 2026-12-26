use serde::{Deserialize, Serialize};

use crate::engine::Mix;
use crate::haptics::{Music, Setup};
use crate::{music, paths};

/// The highest any part of the feel goes, in percent.
pub const MAX: u32 = 200;

/// The furthest the feel can be moved from the sound in music mode, in ms.
pub const MAX_SYNC: i32 = 100;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Game,
    Music,
}

/// The feel of music, in percent.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct MusicFeel {
    pub strength: u32,
    pub kicks: u32,
    pub snares: u32,
    pub bass: u32,
    pub melody: u32,
}

impl Default for MusicFeel {
    fn default() -> Self {
        Self { strength: 100, kicks: 100, snares: 100, bass: 80, melody: 60 }
    }
}

/// User settings, stored as `config.json` in the install folder. The feel is in percent.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Master switch (also toggled from the tray).
    pub enabled: bool,
    pub mode: Mode,
    pub strength: u32,
    pub hits: u32,
    pub rumble: u32,
    pub detail: u32,
    pub music: MusicFeel,
    /// How much later than the sound music should be felt, in ms. For headphones vibro is wrong about.
    pub sync: i32,
    /// Listen to the whole PC instead of just the game.
    pub all_pc_sound: bool,
    pub start_with_windows: bool,
    pub tray_icon: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: Mode::Game,
            strength: 100,
            hits: 100,
            rumble: 80,
            detail: 80,
            music: MusicFeel::default(),
            sync: 0,
            all_pc_sound: false,
            start_with_windows: true,
            tray_icon: true,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        std::fs::read_to_string(paths::config_file())
            .ok()
            .and_then(|s| serde_json::from_str::<Config>(&s).ok())
            .map(Config::normalized)
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(paths::install_dir())?;
        let json = serde_json::to_string_pretty(self).expect("config serializes");
        std::fs::write(paths::config_file(), json)
    }

    pub fn normalized(mut self) -> Self {
        let m = &mut self.music;
        let game = [&mut self.strength, &mut self.hits, &mut self.rumble, &mut self.detail];
        let music = [&mut m.strength, &mut m.kicks, &mut m.snares, &mut m.bass, &mut m.melody];
        for v in game.into_iter().chain(music) {
            *v = (*v).min(MAX);
        }
        self.sync = self.sync.clamp(-MAX_SYNC, MAX_SYNC);
        self
    }

    pub fn setup(&self) -> Setup {
        let part = |percent: u32| percent as f32 / 100.0;
        Setup {
            enabled: self.enabled,
            everything: self.all_pc_sound,
            mix: Mix {
                strength: part(self.strength),
                hits: part(self.hits),
                rumble: part(self.rumble),
                detail: part(self.detail),
            },
            music: (self.mode == Mode::Music).then(|| Music {
                mix: music::Mix {
                    strength: part(self.music.strength),
                    kicks: part(self.music.kicks),
                    snares: part(self.music.snares),
                    bass: part(self.music.bass),
                    melody: part(self.music.melody),
                },
                sync: self.sync,
            }),
        }
    }

    /// Of the mode that's on.
    pub fn has_original_feel(&self) -> bool {
        let mut original = self.clone();
        original.restore_feel();
        *self == original
    }

    pub fn restore_feel(&mut self) {
        if self.mode == Mode::Music {
            self.music = MusicFeel::default();
            return;
        }
        let Config { strength, hits, rumble, detail, .. } = Config::default();
        *self = Config { strength, hits, rumble, detail, ..self.clone() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_only_touches_the_feel() {
        let mut c = Config { hits: 30, detail: 0, all_pc_sound: true, tray_icon: false, ..Default::default() };
        assert!(!c.has_original_feel());
        c.restore_feel();
        assert!(c.has_original_feel());
        assert!(c.all_pc_sound && !c.tray_icon);

        c.hits = 30;
        c.sync = 15;
        c.mode = Mode::Music;
        c.music.bass = 5;
        c.restore_feel();
        assert_eq!((c.music, c.hits, c.sync), (MusicFeel::default(), 30, 15), "only of the mode that's on");
    }

    #[test]
    fn settings_from_before_music_mode_stay_as_they_are() {
        let old = r#"{"enabled": true, "strength": 120, "hits": 90, "rumble": 70, "detail": 60,
            "all_pc_sound": true, "start_with_windows": false, "tray_icon": false}"#;
        let c = serde_json::from_str::<Config>(old).unwrap();
        assert_eq!((c.strength, c.hits, c.rumble, c.detail), (120, 90, 70, 60));
        assert!(c.all_pc_sound && !c.start_with_windows && !c.tray_icon);
        assert!(c.mode == Mode::Game && c.setup().music.is_none());
    }

    #[test]
    fn partial_and_odd_files_load() {
        let c: Config = serde_json::from_str(r#"{"hits": 9000, "unknown": true}"#).unwrap();
        let c = c.normalized();
        assert_eq!((c.hits, c.rumble), (MAX, Config::default().rumble));
        assert!(c.enabled);
    }
}
