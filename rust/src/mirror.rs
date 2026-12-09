//! What the tray app does with readings: write the preamp, pause and resume,
//! retry failed writes, keep the Include line in place, and say what is going
//! on in the tooltip. The Win32 shell in main.rs only forwards events here and
//! shows the results, so this is the part the C# TrayApp tests cover.

use std::io;

use crate::apo_config;
use crate::preamp::{scalar_to_db, to_preamp_line, to_session_level};
use crate::preamp_writer::PreampWriter;
use crate::settings::{OutputMode, Settings};
use crate::watcher::VolumeReading;

/// Failures in a row before the user is told. A collision with Equalizer APO's
/// own reload is normal and self-corrects on the retry timer, so a couple of
/// seconds of failures (at the 500 ms retry) is the threshold.
pub const WRITE_FAILURE_THRESHOLD: u32 = 4;

/// Something the shell should tell the user about, once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// Writing volume.txt keeps failing.
    WriteFailing,
}

pub struct Mirror {
    settings: Settings,
    writer: PreampWriter,
    paused: bool,
    latest: Option<VolumeReading>,
    consecutive_write_failures: u32,
    write_error_reported: bool,
    include_ensured: bool,
}

impl Mirror {
    pub fn new(settings: Settings) -> Self {
        let writer = PreampWriter::new(settings.volume_file_path());
        Mirror {
            settings,
            writer,
            paused: false,
            latest: None,
            consecutive_write_failures: 0,
            write_error_reported: false,
            include_ensured: false,
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn mode(&self) -> OutputMode {
        self.settings.mode
    }

    /// The level every session on the endpoint should have, in Sessions mode.
    /// None means leave the sessions alone: another mode, paused, or no reading
    /// yet (a default would blast everything to full volume on startup).
    pub fn session_level(&self) -> Option<f32> {
        if self.settings.mode != OutputMode::Sessions || self.paused {
            return None;
        }
        let r = self.latest?;
        Some(to_session_level(r.scalar as f64, r.muted, self.settings.min_db))
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn pause_label(&self) -> &'static str {
        if self.paused {
            "Resume mirroring"
        } else {
            "Pause mirroring"
        }
    }

    /// Returns true once the Include line is known to be in place. Never fails:
    /// Equalizer APO may not be installed yet, or config.txt may not be writable,
    /// and the retry timer keeps asking.
    ///
    /// In Sessions mode Equalizer APO is not used, so config.txt is never
    /// touched. A volume.txt left over from Apo mode is reset to 0 dB once, or
    /// it would keep attenuating on top of the session volume wherever
    /// Equalizer APO is still active.
    pub fn try_ensure_include(&mut self) -> bool {
        if self.include_ensured {
            return true;
        }

        if self.settings.mode == OutputMode::Sessions {
            if self.writer.path().is_file() {
                let _ = self.restore_apo_unity_gain();
            }
            self.include_ensured = true;
            return true;
        }

        if !std::path::Path::new(&self.settings.config_dir).is_dir() {
            return false;
        }

        if apo_config::ensure_include(&self.settings.config_file_path()).is_ok() {
            self.include_ensured = true;
        }
        self.include_ensured
    }

    pub fn on_volume_changed(&mut self, reading: VolumeReading) -> Option<Notice> {
        self.latest = Some(reading);
        if self.paused {
            None
        } else {
            self.write_current()
        }
    }

    /// Writes volume.txt in Apo mode. In Sessions mode the shell applies
    /// `session_level` itself, so there is nothing to write.
    pub fn write_current(&mut self) -> Option<Notice> {
        if self.settings.mode != OutputMode::Apo {
            return None;
        }
        let reading = self.latest?;
        let line = to_preamp_line(reading.scalar as f64, reading.muted, self.settings.min_db);

        match self.writer.write(&line) {
            Ok(_) => {
                self.consecutive_write_failures = 0;
                self.write_error_reported = false;
                None
            }
            Err(_) => {
                // Already retried inside the writer. Warn only once the failure
                // has persisted, and only once rather than on every retry.
                self.consecutive_write_failures += 1;

                if self.consecutive_write_failures >= WRITE_FAILURE_THRESHOLD && !self.write_error_reported {
                    self.write_error_reported = true;
                    Some(Notice::WriteFailing)
                } else {
                    None
                }
            }
        }
    }

    /// The 500 ms retry tick. A write can fail while Equalizer APO holds the
    /// file, and changes only arrive on movement, so without this a failure on
    /// the last change of a drag would strand the volume at the wrong level.
    pub fn retry_tick(&mut self) -> Option<Notice> {
        // Also covers installing Equalizer APO while VolMirror is running:
        // otherwise the Include line would never be written.
        if !self.include_ensured && self.try_ensure_include() {
            self.writer.invalidate();
        }

        if (self.consecutive_write_failures > 0 || !self.include_ensured) && !self.paused {
            self.write_current()
        } else {
            None
        }
    }

    pub fn toggle_pause(&mut self) -> Option<Notice> {
        self.paused = !self.paused;

        if self.paused {
            // Deliberately leave volume.txt alone. Resetting to 0 dB would make
            // pausing at a low volume produce a sudden loud jump.
            None
        } else {
            // The file may have drifted while paused; force the next write through.
            self.writer.invalidate();
            self.write_current()
        }
    }

    /// Hands the volume back before leaving. The Include line stays live and the
    /// DAC's own volume is inert, so quitting while muted would otherwise leave
    /// the audio silent with no visible cause.
    ///
    /// In Sessions mode the shell sets the sessions back to full; the file is
    /// not Mirror's to touch then.
    pub fn restore_unity_gain(&mut self) -> io::Result<()> {
        if self.settings.mode != OutputMode::Apo {
            return Ok(());
        }
        self.restore_apo_unity_gain()
    }

    fn restore_apo_unity_gain(&mut self) -> io::Result<()> {
        self.writer.invalidate();
        // Scalar 1.0 is the top of the slider, i.e. 0 dB; 0.0 would be silence.
        self.writer.write(&to_preamp_line(1.0, false, self.settings.min_db)).map(|_| ())
    }

    /// "VolMirror - <state>", most important state first.
    pub fn tooltip(&self, device_attached: bool) -> String {
        let state = if self.consecutive_write_failures >= WRITE_FAILURE_THRESHOLD {
            "write failing".to_owned()
        } else if !self.include_ensured {
            "waiting for Equalizer APO".to_owned()
        } else if self.paused {
            "paused".to_owned()
        } else if !device_attached {
            "device not present".to_owned()
        } else {
            match self.latest {
                Some(r) if r.muted => "muted".to_owned(),
                Some(r) => format!("{:.1} dB", scalar_to_db(r.scalar as f64, self.settings.min_db)),
                None => "waiting".to_owned(),
            }
        };

        format!("VolMirror - {state}")
    }

    pub fn write_error_message(&self) -> String {
        format!("Cannot write to {}. Check folder permissions.", self.writer.path().display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{set_readonly, TempDir};
    use std::fs;

    struct Fixture {
        dir: TempDir,
        app: Mirror,
        attached: bool,
    }

    impl Fixture {
        /// Include already ensured and the device attached, like the C# tests.
        fn new() -> Self {
            let dir = TempDir::new("tray");
            let settings = Settings { config_dir: dir.path().to_string_lossy().into_owned(), min_db: -60.0, ..Default::default() };
            let mut app = Mirror::new(settings);
            app.include_ensured = true;
            Fixture { dir, app, attached: true }
        }

        fn volume_changed(&mut self, scalar: f32, muted: bool) -> Option<Notice> {
            self.app.on_volume_changed(VolumeReading { scalar, muted })
        }

        fn volume_file(&self) -> String {
            fs::read_to_string(self.app.settings.volume_file_path()).unwrap().trim_end().to_string()
        }

        fn tooltip(&self) -> String {
            self.app.tooltip(self.attached)
        }

        fn break_the_writer(&mut self) {
            self.app.writer = PreampWriter::new(self.dir.join("missing").join("volume.txt"));
        }

        fn set_min_db(&mut self, min_db: f64) {
            self.app.settings.min_db = min_db;
        }
    }

    // ---- mirroring ----

    #[test]
    fn volume_change_writes_the_mapped_preamp_and_shows_it_in_the_tooltip() {
        let mut f = Fixture::new();
        f.volume_changed(0.5, false);

        assert_eq!(f.volume_file(), "Preamp: -30.0 dB");
        assert_eq!(f.tooltip(), "VolMirror - -30.0 dB");
    }

    #[test]
    fn volume_change_uses_the_configured_min_db() {
        let mut f = Fixture::new();
        f.set_min_db(-40.0);
        f.volume_changed(0.5, false);

        assert_eq!(f.volume_file(), "Preamp: -20.0 dB");
    }

    #[test]
    fn mute_writes_silence_and_says_muted() {
        let mut f = Fixture::new();
        f.volume_changed(0.8, true);

        assert_eq!(f.volume_file(), "Preamp: -100.0 dB");
        assert_eq!(f.tooltip(), "VolMirror - muted");
    }

    #[test]
    fn write_current_before_any_reading_touches_nothing() {
        // Writing a default would blast the output to 0 dB on startup.
        let mut f = Fixture::new();
        f.app.write_current();

        assert!(!f.app.settings.volume_file_path().exists());
    }

    // ---- write failures ----

    #[test]
    fn write_failures_warn_only_from_the_fourth_in_a_row() {
        let mut f = Fixture::new();
        f.break_the_writer();
        assert_eq!(f.volume_changed(0.5, false), None);
        assert_eq!(f.app.write_current(), None);
        assert_eq!(f.app.write_current(), None);

        assert_eq!(f.app.consecutive_write_failures, 3);
        assert!(!f.app.write_error_reported);
        assert_eq!(f.tooltip(), "VolMirror - -30.0 dB");

        assert_eq!(f.app.write_current(), Some(Notice::WriteFailing));
        assert!(f.app.write_error_reported);
        assert_eq!(f.tooltip(), "VolMirror - write failing");

        // Not re-raised on every 500 ms retry.
        assert_eq!(f.app.write_current(), None);
        assert_eq!(f.app.consecutive_write_failures, 5);
        assert!(f.app.write_error_reported);
    }

    #[test]
    fn successful_write_clears_the_failure_state() {
        let mut f = Fixture::new();
        f.break_the_writer();
        f.volume_changed(0.5, false);
        f.app.write_current();
        f.app.write_current();

        f.app.writer = PreampWriter::new(f.app.settings.volume_file_path());
        f.app.write_current();

        assert_eq!(f.app.consecutive_write_failures, 0);
        assert!(!f.app.write_error_reported);
        assert_eq!(f.volume_file(), "Preamp: -30.0 dB");
        assert_eq!(f.tooltip(), "VolMirror - -30.0 dB");
    }

    #[test]
    fn retry_tick_rewrites_after_a_failure() {
        let mut f = Fixture::new();
        let good = f.app.settings.volume_file_path();
        f.break_the_writer();
        f.volume_changed(0.5, false);
        assert_eq!(f.app.consecutive_write_failures, 1);

        f.app.writer = PreampWriter::new(good);
        f.app.retry_tick();

        assert_eq!(f.volume_file(), "Preamp: -30.0 dB");
        assert_eq!(f.app.consecutive_write_failures, 0);
    }

    #[test]
    fn retry_tick_without_failures_writes_nothing() {
        let mut f = Fixture::new();
        f.volume_changed(0.5, false);
        fs::write(f.app.settings.volume_file_path(), "Preamp: 0.0 dB\r\n").unwrap();

        f.app.retry_tick();

        assert_eq!(f.volume_file(), "Preamp: 0.0 dB");
    }

    // ---- pause / resume ----

    #[test]
    fn while_paused_changes_are_not_written_and_the_file_is_left_alone() {
        let mut f = Fixture::new();
        f.volume_changed(0.5, false);
        f.app.toggle_pause();

        f.volume_changed(0.9, false);

        assert_eq!(f.volume_file(), "Preamp: -30.0 dB");
        assert_eq!(f.tooltip(), "VolMirror - paused");
        assert_eq!(f.app.pause_label(), "Resume mirroring");
    }

    #[test]
    fn resume_writes_the_latest_reading() {
        let mut f = Fixture::new();
        f.volume_changed(0.5, false);
        f.app.toggle_pause();
        f.volume_changed(0.9, false);

        f.app.toggle_pause();

        assert_eq!(f.volume_file(), "Preamp: -6.0 dB");
        assert_eq!(f.app.pause_label(), "Pause mirroring");
        assert!(!f.app.is_paused());
    }

    #[test]
    fn resume_rewrites_even_an_unchanged_value_when_the_file_drifted() {
        let mut f = Fixture::new();
        f.volume_changed(0.5, false);
        f.app.toggle_pause();
        fs::write(f.app.settings.volume_file_path(), "Preamp: 0.0 dB\r\n").unwrap();

        f.app.toggle_pause();

        assert_eq!(f.volume_file(), "Preamp: -30.0 dB");
    }

    #[test]
    fn retry_tick_while_paused_writes_nothing() {
        let mut f = Fixture::new();
        f.break_the_writer();
        f.volume_changed(0.5, false);
        f.app.toggle_pause();
        let failures = f.app.consecutive_write_failures;

        f.app.retry_tick();

        assert_eq!(f.app.consecutive_write_failures, failures);
    }

    // ---- tooltip precedence ----

    #[test]
    fn tooltip_before_any_reading_says_waiting() {
        assert_eq!(Fixture::new().tooltip(), "VolMirror - waiting");
    }

    #[test]
    fn tooltip_without_the_device_says_device_not_present() {
        let mut f = Fixture::new();
        f.volume_changed(0.5, false);
        f.attached = false;

        assert_eq!(f.tooltip(), "VolMirror - device not present");
    }

    #[test]
    fn tooltip_paused_beats_device_not_present() {
        let mut f = Fixture::new();
        f.attached = false;
        f.app.toggle_pause();

        assert_eq!(f.tooltip(), "VolMirror - paused");
    }

    #[test]
    fn tooltip_waiting_for_apo_beats_paused() {
        let mut f = Fixture::new();
        f.app.toggle_pause();
        f.app.include_ensured = false;

        assert_eq!(f.tooltip(), "VolMirror - waiting for Equalizer APO");
    }

    #[test]
    fn tooltip_write_failing_beats_everything() {
        let mut f = Fixture::new();
        f.app.toggle_pause();
        f.attached = false;
        f.app.include_ensured = false;
        f.app.consecutive_write_failures = 4;

        assert_eq!(f.tooltip(), "VolMirror - write failing");
    }

    // ---- Include line ----

    #[test]
    fn try_ensure_include_without_the_apo_folder_returns_false() {
        let mut f = Fixture::new();
        f.app.include_ensured = false;
        f.app.settings.config_dir = f.dir.join("not-installed").to_string_lossy().into_owned();

        assert!(!f.app.try_ensure_include());
        assert!(!f.dir.join("not-installed").exists());
    }

    #[test]
    fn try_ensure_include_writes_the_include_once_and_remembers_it() {
        let mut f = Fixture::new();
        f.app.include_ensured = false;
        let config = f.app.settings.config_file_path();

        assert!(f.app.try_ensure_include());
        assert!(fs::read_to_string(&config).unwrap().starts_with("Include: volume.txt"));

        // Once ensured it must not keep rewriting config.txt, which APO watches.
        fs::remove_file(&config).unwrap();
        assert!(f.app.try_ensure_include());
        assert!(!config.exists());
    }

    #[test]
    fn try_ensure_include_on_an_unwritable_config_returns_false() {
        let mut f = Fixture::new();
        f.app.include_ensured = false;
        let config = f.app.settings.config_file_path();
        fs::write(&config, "Preamp: -3 dB\r\n").unwrap();
        set_readonly(&config, true);

        assert!(!f.app.try_ensure_include());
        assert!(!f.app.include_ensured);
    }

    #[test]
    fn retry_tick_writes_once_apo_appears() {
        // Equalizer APO installed while VolMirror runs: the next tick adds the
        // Include and mirrors the current volume.
        let mut f = Fixture::new();
        let apo_dir = f.dir.join("apo");
        f.app.include_ensured = false;
        f.app.settings.config_dir = apo_dir.to_string_lossy().into_owned();
        f.app.writer = PreampWriter::new(f.app.settings.volume_file_path());
        f.volume_changed(0.5, false);
        assert!(!apo_dir.join("volume.txt").exists());

        fs::create_dir_all(&apo_dir).unwrap();
        f.app.retry_tick();

        assert!(fs::read_to_string(apo_dir.join("config.txt")).unwrap().starts_with("Include: volume.txt"));
        assert_eq!(fs::read_to_string(apo_dir.join("volume.txt")).unwrap().trim_end(), "Preamp: -30.0 dB");
    }

    // ---- quitting ----

    #[test]
    fn restore_unity_gain_leaves_the_output_at_zero_db() {
        let mut f = Fixture::new();
        f.volume_changed(0.5, true);

        f.app.restore_unity_gain().unwrap();

        assert_eq!(f.volume_file(), "Preamp: 0.0 dB");
    }

    #[test]
    fn restore_unity_gain_from_a_quiet_unmuted_volume_still_raises_to_zero_db() {
        let mut f = Fixture::new();
        f.volume_changed(0.1, false);

        f.app.restore_unity_gain().unwrap();

        assert_eq!(f.volume_file(), "Preamp: 0.0 dB");
    }

    #[test]
    fn restore_unity_gain_on_an_unwritable_folder_returns_an_error_instead_of_panicking() {
        let mut f = Fixture::new();
        f.break_the_writer();

        assert!(f.app.restore_unity_gain().is_err());
    }

    // ---- Sessions mode ----

    fn sessions_fixture() -> Fixture {
        let mut f = Fixture::new();
        f.app.settings.mode = OutputMode::Sessions;
        f
    }

    #[test]
    fn sessions_mode_reports_the_level_and_writes_no_file() {
        let mut f = sessions_fixture();
        f.volume_changed(0.5, false);

        assert!((f.app.session_level().unwrap() - 0.031_622_8).abs() < 1e-6);
        assert!(!f.app.settings.volume_file_path().exists());
        assert_eq!(f.tooltip(), "VolMirror - -30.0 dB");
    }

    #[test]
    fn sessions_mode_has_no_level_before_a_reading_or_while_paused() {
        let mut f = sessions_fixture();
        assert_eq!(f.app.session_level(), None);

        f.volume_changed(0.5, false);
        f.app.toggle_pause();
        assert_eq!(f.app.session_level(), None);

        f.app.toggle_pause();
        assert!(f.app.session_level().is_some());
    }

    #[test]
    fn sessions_mode_mute_gives_level_zero() {
        let mut f = sessions_fixture();
        f.volume_changed(0.8, true);

        assert_eq!(f.app.session_level(), Some(0.0));
    }

    #[test]
    fn apo_mode_has_no_session_level() {
        let mut f = Fixture::new();
        f.volume_changed(0.5, false);

        assert_eq!(f.app.session_level(), None);
    }

    #[test]
    fn sessions_mode_resets_a_leftover_volume_file_once_and_never_touches_config() {
        let mut f = sessions_fixture();
        f.app.include_ensured = false;
        fs::write(f.app.settings.volume_file_path(), "Preamp: -18.0 dB\r\n").unwrap();

        assert!(f.app.try_ensure_include());

        assert_eq!(f.volume_file(), "Preamp: 0.0 dB");
        assert!(!f.app.settings.config_file_path().exists());
        assert_eq!(f.tooltip(), "VolMirror - waiting");
    }

    #[test]
    fn sessions_mode_without_equalizer_apo_does_not_wait_for_it() {
        let mut f = sessions_fixture();
        f.app.include_ensured = false;
        f.app.settings.config_dir = f.dir.join("not-installed").to_string_lossy().into_owned();
        f.app.writer = PreampWriter::new(f.app.settings.volume_file_path());

        assert!(f.app.try_ensure_include());
        assert!(!f.dir.join("not-installed").exists());
        assert_eq!(f.tooltip(), "VolMirror - waiting");
    }

    #[test]
    fn sessions_mode_restore_unity_gain_leaves_the_file_alone() {
        let mut f = sessions_fixture();
        fs::write(f.app.settings.volume_file_path(), "Preamp: -18.0 dB\r\n").unwrap();
        f.volume_changed(0.5, false);

        f.app.restore_unity_gain().unwrap();

        assert_eq!(f.volume_file(), "Preamp: -18.0 dB");
    }
}
