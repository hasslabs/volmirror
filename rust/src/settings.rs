//! `%APPDATA%\VolMirror\settings.json`, the same file the C# build reads, with
//! the same keys, defaults and repairs.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::apo_config::VOLUME_FILE_NAME;
use crate::preamp::{DEFAULT_MIN_DB, SILENCE_DB};

/// Matched against the endpoint's friendly name, case-insensitively.
/// Deliberately a name and not an ID: endpoint IDs change when Windows
/// re-enumerates a device (installing Equalizer APO did exactly that to the
/// UCA202), which would strand a hard-coded ID.
pub const DEFAULT_DEVICE_NAME: &str = "USB Audio CODEC";
pub const DEFAULT_CONFIG_DIR: &str = r"C:\Program Files\EqualizerAPO\config";

pub const MIN_POLL_INTERVAL_MS: i32 = 10;
pub const MAX_POLL_INTERVAL_MS: i32 = 5000;
pub const DEFAULT_POLL_INTERVAL_MS: i32 = 50;

/// The narrowest range allowed; anything closer to 0 dB barely attenuates.
pub const MAX_MIN_DB: f64 = -6.0;

/// Where the gain is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum OutputMode {
    /// A preamp line in Equalizer APO's config. Needs Equalizer APO installed
    /// on the endpoint, and it is registered per endpoint ID, so it silently
    /// drops off when Windows re-enumerates the device.
    #[default]
    Apo,
    /// Each application's own session volume on the endpoint. Session volume is
    /// applied in software upstream of the USB stream, so it reaches outputs the
    /// device's hardware volume does not. No Equalizer APO needed, but the
    /// per-application levels in the volume mixer are taken over.
    Sessions,
}

impl OutputMode {
    /// Case-insensitive; anything unrecognised means the default.
    fn parse(text: &str) -> OutputMode {
        if text.trim().eq_ignore_ascii_case("sessions") {
            OutputMode::Sessions
        } else {
            OutputMode::Apo
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Settings {
    pub device_name_contains: String,

    /// Optional exact endpoint ID, for two identical devices that share a name.
    /// Ignored if that endpoint is not present.
    pub pinned_device_id: Option<String>,

    pub config_dir: String,
    pub poll_interval_ms: i32,

    /// Gain at the bottom of the slider. A wider range makes each step coarser;
    /// a narrower one limits how quiet it can go.
    pub min_db: f64,

    /// "Apo" or "Sessions". Missing or unknown means Apo, so files written
    /// before this setting existed keep working as before.
    pub mode: OutputMode,
}

/// What the file may contain. Every field is optional, so a missing key or a
/// JSON null falls back to its default, as in the C# build. A value of the
/// wrong type fails the whole parse, which also falls back to defaults.
/// Unknown keys (the C# build writes VolumeFilePath and ConfigFilePath) are
/// ignored.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSettings {
    #[serde(default)]
    device_name_contains: Option<String>,
    #[serde(default)]
    pinned_device_id: Option<String>,
    #[serde(default)]
    config_dir: Option<String>,
    #[serde(default)]
    poll_interval_ms: Option<i32>,
    #[serde(default)]
    min_db: Option<f64>,
    #[serde(default)]
    mode: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            device_name_contains: DEFAULT_DEVICE_NAME.to_owned(),
            pinned_device_id: None,
            config_dir: DEFAULT_CONFIG_DIR.to_owned(),
            poll_interval_ms: DEFAULT_POLL_INTERVAL_MS,
            min_db: DEFAULT_MIN_DB,
            mode: OutputMode::Apo,
        }
    }
}

impl Settings {
    pub fn volume_file_path(&self) -> PathBuf {
        Path::new(&self.config_dir).join(VOLUME_FILE_NAME)
    }

    pub fn config_file_path(&self) -> PathBuf {
        Path::new(&self.config_dir).join("config.txt")
    }

    /// `%APPDATA%\VolMirror\settings.json`.
    pub fn default_path() -> PathBuf {
        roaming_app_data().join("VolMirror").join("settings.json")
    }

    /// Reads the file, writing defaults if it does not exist. Never fails: a
    /// corrupt or unreadable file means defaults, not a dead app.
    pub fn load(path: &Path) -> Settings {
        let mut settings = if path.is_file() {
            std::fs::read(path).ok().and_then(|bytes| parse(&bytes)).unwrap_or_default()
        } else {
            let defaults = Settings::default();
            // A failed save (say, a directory where the file should be) still
            // starts the app with defaults.
            let _ = defaults.save(path);
            defaults
        };

        settings.normalize();
        settings
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        std::fs::write(path, json)
    }

    /// Repairs values that are well-formed JSON but unusable. Without this a
    /// hand-edited file could break startup, before there is a tray icon to
    /// explain why. The file itself is left as written.
    fn normalize(&mut self) {
        if self.device_name_contains.trim().is_empty() {
            self.device_name_contains = DEFAULT_DEVICE_NAME.to_owned();
        }

        if self.config_dir.trim().is_empty() {
            self.config_dir = DEFAULT_CONFIG_DIR.to_owned();
        }

        if self.pinned_device_id.as_deref().is_some_and(|id| id.trim().is_empty()) {
            self.pinned_device_id = None;
        }

        self.poll_interval_ms = self.poll_interval_ms.clamp(MIN_POLL_INTERVAL_MS, MAX_POLL_INTERVAL_MS);

        // 0 would mean no attenuation at all and a positive value would boost;
        // both are reset rather than clamped.
        if self.min_db.is_nan() || self.min_db >= 0.0 {
            self.min_db = DEFAULT_MIN_DB;
        }

        self.min_db = self.min_db.clamp(SILENCE_DB, MAX_MIN_DB);
    }
}

/// None for anything that is not a settings object, so the caller uses defaults.
fn parse(bytes: &[u8]) -> Option<Settings> {
    // Notepad and PowerShell 5 like to save with a BOM; .NET's ReadAllText
    // strips it, serde_json does not.
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);

    // A bare "null" document parses to None and means defaults.
    let raw: Option<RawSettings> = serde_json::from_slice(bytes).ok()?;
    let raw = raw?;
    let d = Settings::default();

    Some(Settings {
        device_name_contains: raw.device_name_contains.unwrap_or(d.device_name_contains),
        pinned_device_id: raw.pinned_device_id,
        config_dir: raw.config_dir.unwrap_or(d.config_dir),
        poll_interval_ms: raw.poll_interval_ms.unwrap_or(d.poll_interval_ms),
        min_db: raw.min_db.unwrap_or(d.min_db),
        mode: raw.mode.as_deref().map(OutputMode::parse).unwrap_or(d.mode),
    })
}

fn roaming_app_data() -> PathBuf {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_RoamingAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

    unsafe {
        if let Ok(p) = SHGetKnownFolderPath(&FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, None) {
            let path = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            if let Some(path) = path {
                return PathBuf::from(path);
            }
        }
    }

    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::fs;

    fn setup() -> (TempDir, PathBuf) {
        let dir = TempDir::new("settings");
        let path = dir.join("settings.json");
        (dir, path)
    }

    fn load_json(json: &str) -> Settings {
        let (_dir, path) = setup();
        fs::write(&path, json).unwrap();
        Settings::load(&path)
    }

    #[test]
    fn missing_file_writes_defaults() {
        let (_dir, path) = setup();
        let s = Settings::load(&path);

        assert_eq!(s.device_name_contains, DEFAULT_DEVICE_NAME);
        assert!(path.exists());
    }

    #[test]
    fn existing_file_is_round_tripped() {
        let (_dir, path) = setup();
        let written = Settings { device_name_contains: "Focusrite".into(), poll_interval_ms: 100, ..Default::default() };
        written.save(&path).unwrap();

        let read = Settings::load(&path);

        assert_eq!(read.device_name_contains, "Focusrite");
        assert_eq!(read.poll_interval_ms, 100);
    }

    #[test]
    fn corrupt_file_falls_back_to_defaults() {
        assert_eq!(load_json("{ not json").device_name_contains, DEFAULT_DEVICE_NAME);
    }

    #[test]
    fn derived_paths_sit_inside_the_config_dir() {
        let s = Settings { config_dir: r"C:\somewhere\config".into(), ..Default::default() };

        assert_eq!(s.volume_file_path(), PathBuf::from(r"C:\somewhere\config\volume.txt"));
        assert_eq!(s.config_file_path(), PathBuf::from(r"C:\somewhere\config\config.txt"));
    }

    #[test]
    fn out_of_range_poll_interval_is_clamped() {
        for value in [0, -5, i32::MAX] {
            let s = load_json(&format!("{{ \"PollIntervalMs\": {value} }}"));
            assert!((MIN_POLL_INTERVAL_MS..=MAX_POLL_INTERVAL_MS).contains(&s.poll_interval_ms), "{value}");
        }
    }

    #[test]
    fn null_strings_fall_back_to_defaults() {
        let s = load_json("{ \"ConfigDir\": null, \"DeviceNameContains\": null }");

        assert_eq!(s.config_dir, DEFAULT_CONFIG_DIR);
        assert_eq!(s.device_name_contains, DEFAULT_DEVICE_NAME);
    }

    #[test]
    fn blank_pinned_id_becomes_none() {
        assert_eq!(load_json("{ \"PinnedDeviceId\": \"   \" }").pinned_device_id, None);
    }

    #[test]
    fn non_negative_min_db_falls_back_to_the_default() {
        for value in ["0.0", "12.0", "0"] {
            assert_eq!(load_json(&format!("{{ \"MinDb\": {value} }}")).min_db, DEFAULT_MIN_DB, "{value}");
        }
    }

    #[test]
    fn min_db_is_clamped_into_the_usable_range() {
        for (written, expected) in [(-3.0, -6.0), (-250.0, -100.0), (-40.0, -40.0)] {
            assert_eq!(load_json(&format!("{{ \"MinDb\": {written} }}")).min_db, expected, "{written}");
        }
    }

    #[test]
    fn whitespace_strings_fall_back_to_defaults() {
        let s = load_json("{ \"ConfigDir\": \"  \", \"DeviceNameContains\": \"\\t\" }");

        assert_eq!(s.config_dir, DEFAULT_CONFIG_DIR);
        assert_eq!(s.device_name_contains, DEFAULT_DEVICE_NAME);
    }

    #[test]
    fn json_null_literal_falls_back_to_defaults() {
        let s = load_json("null");

        assert_eq!(s.device_name_contains, DEFAULT_DEVICE_NAME);
        assert_eq!(s.poll_interval_ms, DEFAULT_POLL_INTERVAL_MS);
    }

    #[test]
    fn unreadable_path_falls_back_to_defaults() {
        // A directory where the file should be: saving defaults there fails.
        let (_dir, path) = setup();
        fs::create_dir_all(&path).unwrap();

        let s = Settings::load(&path);

        assert_eq!(s.device_name_contains, DEFAULT_DEVICE_NAME);
        assert_eq!(s.config_dir, DEFAULT_CONFIG_DIR);
    }

    #[test]
    fn save_creates_missing_parent_directories() {
        let (dir, _) = setup();
        let nested = dir.path().join("a").join("b").join("settings.json");

        Settings { min_db: -45.0, pinned_device_id: Some("{x}".into()), ..Default::default() }.save(&nested).unwrap();
        let read = Settings::load(&nested);

        assert_eq!(read.min_db, -45.0);
        assert_eq!(read.pinned_device_id.as_deref(), Some("{x}"));
    }

    #[test]
    fn load_repairs_in_memory_but_does_not_rewrite_the_file() {
        let (_dir, path) = setup();
        let json = "{ \"PollIntervalMs\": 0 }";
        fs::write(&path, json).unwrap();

        assert_eq!(Settings::load(&path).poll_interval_ms, MIN_POLL_INTERVAL_MS);
        assert_eq!(fs::read_to_string(&path).unwrap(), json);
    }

    #[test]
    fn unknown_properties_are_ignored() {
        assert_eq!(load_json("{ \"Obsolete\": 1, \"DeviceNameContains\": \"Scarlett\" }").device_name_contains, "Scarlett");
    }

    #[test]
    fn a_file_written_by_the_csharp_build_is_read() {
        // System.Text.Json writes the computed path properties too, and whole
        // doubles without a fraction.
        let s = load_json(
            r#"{
  "DeviceNameContains": "USB Audio CODEC",
  "PinnedDeviceId": null,
  "ConfigDir": "C:\\Program Files\\EqualizerAPO\\config",
  "PollIntervalMs": 50,
  "MinDb": -35,
  "VolumeFilePath": "C:\\Program Files\\EqualizerAPO\\config\\volume.txt",
  "ConfigFilePath": "C:\\Program Files\\EqualizerAPO\\config\\config.txt"
}"#,
        );

        assert_eq!(s, Settings::default());
    }

    #[test]
    fn a_utf8_bom_is_tolerated() {
        assert_eq!(load_json("\u{FEFF}{ \"DeviceNameContains\": \"Scarlett\" }").device_name_contains, "Scarlett");
    }

    #[test]
    fn a_wrong_type_falls_back_to_defaults_entirely() {
        let s = load_json("{ \"DeviceNameContains\": \"Scarlett\", \"PollIntervalMs\": \"fast\" }");
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn mode_defaults_to_apo_when_missing_or_unknown() {
        assert_eq!(load_json("{}").mode, OutputMode::Apo);
        assert_eq!(load_json(r#"{"Mode":"bogus"}"#).mode, OutputMode::Apo);
        assert_eq!(load_json(r#"{"Mode":null}"#).mode, OutputMode::Apo);
    }

    #[test]
    fn mode_sessions_is_read_case_insensitively() {
        assert_eq!(load_json(r#"{"Mode":"Sessions"}"#).mode, OutputMode::Sessions);
        assert_eq!(load_json(r#"{"Mode":" sessions "}"#).mode, OutputMode::Sessions);
    }

    #[test]
    fn mode_is_saved_by_name() {
        let (_dir, path) = setup();
        let s = Settings { mode: OutputMode::Sessions, ..Default::default() };
        s.save(&path).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains(r#""Mode": "Sessions""#));
        assert_eq!(Settings::load(&path).mode, OutputMode::Sessions);
    }
}
