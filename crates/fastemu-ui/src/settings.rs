//! App-wide and per-game settings, as saved in `settings.json` and in each
//! library entry.
//!
//! Every field has a default and unknown fields are ignored, so a settings
//! file from an older or newer FastEmu still loads.

use fastemu_core::{DeviceProfile, InstanceSettings, NetworkPolicy, builtin_profiles};
use serde::{Deserialize, Serialize};

use crate::bindings::KeyBindings;

/// How the workspace arranges running games.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutMode {
    /// Every game the same size, in the grid that fits the window best.
    #[default]
    Grid,
    /// The focused game large, the others as small live thumbnails.
    Focus,
}

/// How a game's screen is scaled to the space its tile has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScalingMode {
    /// The screen fills the space at any size, keeping its shape. Edges
    /// stay sharp: no phone pixel is drawn wider than its neighbours.
    #[default]
    Fit,
    /// Whole numbers of device pixels per phone pixel only, so every phone
    /// pixel is the same square. It can leave room around the screen.
    Sharp,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

/// Settings that apply to the whole app.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// The id of the device profile games start with unless their own
    /// settings pick another.
    pub default_profile: String,
    pub layout: LayoutMode,
    /// How screens are scaled to their tiles.
    pub scaling: ScalingMode,
    /// Whether tiles show the on-screen phone keypad.
    pub keypad: bool,
    pub theme: ThemeMode,
    pub bindings: KeyBindings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            default_profile: fastemu_core::default_profile().id,
            layout: LayoutMode::default(),
            scaling: ScalingMode::default(),
            keypad: true,
            theme: ThemeMode::default(),
            bindings: KeyBindings::default(),
        }
    }
}

/// Settings of one game in the library, used each time it starts.
///
/// `Default` is what a field missing from a saved library reads as: off
/// for the network and the touch screen, as games had them before those
/// switches were on for new games. A game added now starts from
/// [`GameSettings::for_new_game`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameSettings {
    /// A device profile id, or `None` to follow the app's default.
    pub profile: Option<String>,
    /// 0.0 (silent) to 1.0.
    pub volume: f32,
    /// Whether the game may open network connections.
    pub network: bool,
    /// The `microedition.encoding` the game sees.
    pub encoding: String,
    /// Gives the phone a touch screen whatever its profile, for games
    /// played by touch on a screen size no touch profile has.
    pub touch: bool,
    /// The screen size the game's suite declared when it was added, as
    /// `(width, height)`. While `profile` is `None` and a built-in phone has
    /// this size, that phone is the game's. A library saved before this
    /// field existed reads `None`, so its games keep the phones they had.
    pub declared_size: Option<(u32, u32)>,
}

impl Default for GameSettings {
    fn default() -> Self {
        let base = InstanceSettings::default();
        Self {
            profile: None,
            volume: base.volume,
            network: base.network == NetworkPolicy::Allow,
            encoding: base.encoding,
            touch: false,
            declared_size: None,
        }
    }
}

impl GameSettings {
    /// The settings of a game just added to the library: network access
    /// and the touch screen on, so online games connect and games made
    /// for touch phones show their menus. The player can turn either off
    /// in the game's settings.
    pub fn for_new_game() -> Self {
        Self {
            network: true,
            touch: true,
            ..Self::default()
        }
    }

    /// The instance settings a launch request carries.
    pub fn instance_settings(&self) -> InstanceSettings {
        InstanceSettings {
            encoding: self.encoding.clone(),
            volume: self.volume.clamp(0.0, 1.0),
            network: if self.network {
                NetworkPolicy::Allow
            } else {
                NetworkPolicy::Deny
            },
            ..InstanceSettings::default()
        }
    }

    /// Moves the volume by `delta`, kept between 0 and 1 in steps of a
    /// tenth so repeated clicks land on round values.
    pub fn step_volume(&mut self, delta: f32) {
        self.volume = ((self.volume + delta) * 10.0).round().clamp(0.0, 10.0) / 10.0;
    }
}

/// The character encodings offered for `microedition.encoding`: the ones
/// phones of the era shipped with.
pub const ENCODINGS: &[&str] = &[
    "ISO-8859-1",
    "UTF-8",
    "ISO-8859-2",
    "windows-1250",
    "windows-1251",
    "windows-1252",
    "KOI8-R",
    "Shift_JIS",
    "EUC-JP",
    "GBK",
    "Big5",
    "EUC-KR",
];

/// The profile with `id` among the built-in ones, or the default profile
/// when the id is unknown (a profile removed in a newer version).
pub fn profile_by_id(id: &str) -> DeviceProfile {
    builtin_profiles()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap_or_else(fastemu_core::default_profile)
}

/// Why a game starts on the phone it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhoneReason {
    /// The player picked the phone in the game's settings.
    Chosen,
    /// The game declares a screen size and a built-in phone has it.
    Declared(u32, u32),
    /// The app's default phone.
    AppDefault,
}

/// The phone `settings` starts a game on and why: the player's choice
/// first, then a phone of the size the game declares, then the app's
/// default phone `app_default` (an id).
pub fn resolve_profile(settings: &GameSettings, app_default: &str) -> (DeviceProfile, PhoneReason) {
    if let Some(id) = &settings.profile {
        return (profile_by_id(id), PhoneReason::Chosen);
    }
    if let Some((w, h)) = settings.declared_size
        && let Some(profile) = fastemu_core::profile_for_size(w, h)
    {
        return (profile, PhoneReason::Declared(w, h));
    }
    (profile_by_id(app_default), PhoneReason::AppDefault)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_defaults() {
        let s: AppSettings = serde_json::from_str(r#"{"layout":"focus"}"#).expect("parses");
        assert_eq!(s.layout, LayoutMode::Focus);
        assert_eq!(s.theme, ThemeMode::Dark);
        assert_eq!(
            s.scaling,
            ScalingMode::Fit,
            "settings saved before the choice fit screens to their tiles"
        );
        assert!(s.keypad);
        assert_eq!(s.bindings, KeyBindings::default());
    }

    #[test]
    fn scaling_is_saved_by_name() {
        let s = AppSettings {
            scaling: ScalingMode::Sharp,
            ..AppSettings::default()
        };
        let json = serde_json::to_string(&s).expect("serializes");
        assert!(json.contains(r#""scaling":"sharp""#), "{json}");
        let back: AppSettings = serde_json::from_str(&json).expect("parses");
        assert_eq!(back.scaling, ScalingMode::Sharp);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let s: GameSettings =
            serde_json::from_str(r#"{"volume":0.5,"future":true}"#).expect("parses");
        assert!((s.volume - 0.5).abs() < f32::EPSILON);
        assert_eq!(s.encoding, "ISO-8859-1");
        assert!(
            !s.touch,
            "settings saved before the touch switch keep it off"
        );
    }

    #[test]
    fn a_new_game_has_the_network_and_a_touch_screen() {
        let new = GameSettings::for_new_game();
        assert!(new.network && new.touch);
        assert_eq!(new.instance_settings().network, NetworkPolicy::Allow);
        let old: GameSettings = serde_json::from_str(r#"{"volume":0.5}"#).expect("parses");
        assert!(
            !old.network && !old.touch,
            "a saved game without the fields keeps them off"
        );
    }

    #[test]
    fn game_settings_become_instance_settings() {
        let game = GameSettings {
            profile: None,
            volume: 1.5,
            network: true,
            encoding: "windows-1251".into(),
            touch: false,
            declared_size: None,
        };
        let s = game.instance_settings();
        assert_eq!(s.network, NetworkPolicy::Allow);
        assert_eq!(s.encoding, "windows-1251");
        assert!((s.volume - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn volume_steps_stay_in_range() {
        let mut game = GameSettings::default();
        game.step_volume(0.1);
        assert!((game.volume - 1.0).abs() < f32::EPSILON);
        for _ in 0..3 {
            game.step_volume(-0.1);
        }
        assert!((game.volume - 0.7).abs() < 1e-6);
        for _ in 0..20 {
            game.step_volume(-0.1);
        }
        assert!(game.volume.abs() < f32::EPSILON);
    }

    #[test]
    fn unknown_profiles_fall_back_to_the_default() {
        assert_eq!(profile_by_id("nokia-s40-128x160").screen_width, 128);
        assert_eq!(profile_by_id("gone").id, fastemu_core::default_profile().id);
    }

    #[test]
    fn a_declared_size_picks_its_phone() {
        for (size, id) in [
            ((360, 640), "generic-360x640"),
            ((240, 400), "generic-240x400"),
            ((400, 240), "generic-400x240"),
        ] {
            let settings = GameSettings {
                declared_size: Some(size),
                ..GameSettings::default()
            };
            let (profile, why) = resolve_profile(&settings, "generic-240x320");
            assert_eq!(profile.id, id);
            assert_eq!(why, PhoneReason::Declared(size.0, size.1));
        }
    }

    #[test]
    fn a_declared_size_no_phone_has_keeps_the_default() {
        let settings = GameSettings {
            declared_size: Some((480, 800)),
            ..GameSettings::default()
        };
        let (profile, why) = resolve_profile(&settings, "nokia-s40-128x160");
        assert_eq!(profile.id, "nokia-s40-128x160");
        assert_eq!(why, PhoneReason::AppDefault);
    }

    #[test]
    fn the_players_phone_wins_over_the_declared_size() {
        let settings = GameSettings {
            profile: Some("nokia-s40-128x160".into()),
            declared_size: Some((360, 640)),
            ..GameSettings::default()
        };
        let (profile, why) = resolve_profile(&settings, "generic-240x320");
        assert_eq!(profile.id, "nokia-s40-128x160");
        assert_eq!(why, PhoneReason::Chosen);
    }

    #[test]
    fn settings_saved_before_the_declared_size_load_unchanged() {
        let old: GameSettings =
            serde_json::from_str(r#"{"profile":null,"volume":0.5,"touch":true}"#).expect("parses");
        assert_eq!(old.declared_size, None);
        let (profile, why) = resolve_profile(&old, "generic-240x320");
        assert_eq!(profile.id, "generic-240x320");
        assert_eq!(why, PhoneReason::AppDefault);
        let new: GameSettings =
            serde_json::from_str(r#"{"declared_size":[360,640]}"#).expect("parses");
        assert_eq!(new.declared_size, Some((360, 640)));
    }
}
