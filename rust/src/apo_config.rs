//! Touches Equalizer APO's own config.txt as little as possible: one Include
//! line, prepended once. Everything else in that file belongs to the user.

use std::io;
use std::path::Path;

use crate::fsutil;

pub const VOLUME_FILE_NAME: &str = "volume.txt";
pub const INCLUDE_LINE: &str = "Include: volume.txt";

const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// Adds the Include line if it is missing. Returns true if the file was changed.
///
/// Deliberately byte-level: Equalizer APO also accepts ANSI configs, and
/// round-tripping one of those through a UTF-8 decode would replace every
/// non-ASCII byte with U+FFFD permanently, breaking the user's Device: patterns.
/// The existing bytes are never decoded; only ASCII ones are prepended.
pub fn ensure_include(config_path: &Path) -> io::Result<bool> {
    let existing = if config_path.is_file() {
        std::fs::read(config_path)?
    } else {
        Vec::new()
    };

    if has_include(&existing) {
        return Ok(false);
    }

    // Prepended, not appended: if the file ends inside a Device: or If: block, an
    // appended Include would be scoped to that block and APO would skip it.
    // Line 1 is the only position guaranteed to be global.
    let prefix = format!("{INCLUDE_LINE}\r\n");

    // A UTF-8 BOM has to stay first, or APO reads it as part of the first key.
    let offset = if existing.starts_with(&UTF8_BOM) { 3 } else { 0 };

    let mut combined = Vec::with_capacity(prefix.len() + existing.len());
    combined.extend_from_slice(&existing[..offset]);
    combined.extend_from_slice(prefix.as_bytes());
    combined.extend_from_slice(&existing[offset..]);

    atomic_write(config_path, &combined)?;
    Ok(true)
}

/// True if any line is an Include of our file. APO splits on the first colon and
/// trims, so "Include:volume.txt" and "Include :  volume.txt" are the same
/// directive. Matching only the canonical spelling would add a duplicate, and
/// preamps are additive, so the gain would be applied twice.
fn has_include(content: &[u8]) -> bool {
    content.split(|&b| b == b'\n').any(|line| {
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            return false;
        };

        latin1_trim(&line[..colon]).eq_ignore_ascii_case(b"Include")
            && latin1_trim(&line[colon + 1..]).eq_ignore_ascii_case(VOLUME_FILE_NAME.as_bytes())
    })
}

/// Trims whitespace with every byte read as Latin-1, which never fails and never
/// substitutes. Only ASCII is compared afterwards, so a mis-guessed encoding
/// cannot cause a false hit. Matches .NET's Trim, which also strips U+0085 and
/// U+00A0.
fn latin1_trim(bytes: &[u8]) -> &[u8] {
    let ws = |b: &u8| (*b as char).is_whitespace();
    let start = bytes.iter().position(|b| !ws(b)).unwrap_or(bytes.len());
    let end = bytes.iter().rposition(|b| !ws(b)).map_or(start, |i| i + 1);
    &bytes[start..end]
}

/// The user's filter chain is not regenerable; an interrupted in-place write
/// would truncate it.
fn atomic_write(path: &Path, content: &[u8]) -> io::Result<()> {
    let tmp = fsutil::with_suffix(path, ".volmirror-tmp");

    let result = std::fs::write(&tmp, content).and_then(|()| fsutil::move_replace(&tmp, path));
    if result.is_err() {
        fsutil::try_delete(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{set_readonly, TempDir};
    use std::fs;

    struct Fixture {
        dir: TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            Fixture { dir: TempDir::new("apo") }
        }

        fn config(&self) -> std::path::PathBuf {
            self.dir.join("config.txt")
        }

        fn ensure(&self) -> bool {
            ensure_include(&self.config()).unwrap()
        }

        fn write(&self, text: &str) {
            fs::write(self.config(), text).unwrap();
        }

        fn bytes(&self) -> Vec<u8> {
            fs::read(self.config()).unwrap()
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.bytes()).into_owned()
        }

        fn first_line(&self) -> String {
            self.text().lines().next().unwrap_or("").to_string()
        }
    }

    #[test]
    fn missing_config_gets_the_include_line() {
        let f = Fixture::new();
        assert!(f.ensure());
        assert!(f.text().contains("Include: volume.txt"));
    }

    #[test]
    fn existing_include_is_not_duplicated() {
        let f = Fixture::new();
        f.write("Include: volume.txt\r\n");

        assert!(!f.ensure());
        assert_eq!(f.text().lines().filter(|l| l.contains("Include: volume.txt")).count(), 1);
    }

    #[test]
    fn include_with_surrounding_whitespace_is_recognised() {
        let f = Fixture::new();
        f.write("   Include: volume.txt   \r\n");
        assert!(!f.ensure());
    }

    #[test]
    fn user_filters_are_preserved() {
        let f = Fixture::new();
        f.write("Filter 1: ON PK Fc 1000 Hz Gain -3 dB Q 1\r\nFilter 2: ON LS Fc 100 Hz Gain 2 dB\r\n");

        f.ensure();

        let text = f.text();
        assert!(text.contains("Filter 1: ON PK Fc 1000 Hz Gain -3 dB Q 1"));
        assert!(text.contains("Filter 2: ON LS Fc 100 Hz Gain 2 dB"));
        assert!(text.contains("Include: volume.txt"));
    }

    #[test]
    fn include_is_prepended_not_appended() {
        // An appended Include would land inside a trailing Device:/If: block.
        let f = Fixture::new();
        f.write("Device: Benq Monitor\r\nFilter 1: ON PK Fc 1000 Hz Gain -3 dB Q 1\r\n");

        f.ensure();

        assert_eq!(f.first_line(), "Include: volume.txt");
    }

    #[test]
    fn non_utf8_bytes_survive_untouched() {
        // "Device: Högtalare (USB Audio CODEC)" in Latin-1: the 0xF6 must survive.
        let f = Fixture::new();
        let mut ansi = b"Device: H".to_vec();
        ansi.push(0xF6);
        ansi.extend_from_slice(b"gtalare (USB Audio CODEC)\r\nPreamp: -3 dB\r\n");
        fs::write(f.config(), &ansi).unwrap();

        f.ensure();

        let after = f.bytes();
        assert!(after.contains(&0xF6));
        assert_eq!(&after[after.len() - ansi.len()..], &ansi[..]);
    }

    #[test]
    fn utf8_bom_stays_first() {
        let f = Fixture::new();
        let mut content = UTF8_BOM.to_vec();
        content.extend_from_slice(b"Preamp: 0 dB\r\n");
        fs::write(f.config(), &content).unwrap();

        f.ensure();

        let after = f.bytes();
        assert_eq!(&after[..3], &UTF8_BOM);
        assert!(after[3..].starts_with(b"Include: volume.txt"));
    }

    #[test]
    fn spacing_variants_count_as_already_present() {
        for variant in ["Include:volume.txt", "Include:  volume.txt", "Include :volume.txt", "include: VOLUME.TXT"] {
            let f = Fixture::new();
            f.write(&format!("{variant}\r\n"));
            assert!(!f.ensure(), "{variant}");
        }
    }

    #[test]
    fn no_temp_file_is_left_behind() {
        let f = Fixture::new();
        f.ensure();
        assert_eq!(f.dir.file_names(), vec!["config.txt"]);
    }

    #[test]
    fn prefix_is_exactly_the_include_line_followed_by_the_original_bytes() {
        let f = Fixture::new();
        let original = b"Preamp: -3 dB\nFilter 1: OFF\n";
        fs::write(f.config(), original).unwrap();

        assert!(f.ensure());

        let mut expected = b"Include: volume.txt\r\n".to_vec();
        expected.extend_from_slice(original);
        assert_eq!(f.bytes(), expected);
    }

    #[test]
    fn second_call_is_a_no_op() {
        let f = Fixture::new();
        f.write("Preamp: -3 dB\r\n");

        assert!(f.ensure());
        let after_first = f.bytes();

        assert!(!f.ensure());
        assert_eq!(f.bytes(), after_first);
    }

    #[test]
    fn bom_only_file_keeps_the_bom_first() {
        let f = Fixture::new();
        fs::write(f.config(), UTF8_BOM).unwrap();

        f.ensure();

        let mut expected = UTF8_BOM.to_vec();
        expected.extend_from_slice(b"Include: volume.txt\r\n");
        assert_eq!(f.bytes(), expected);
    }

    #[test]
    fn include_further_down_counts_as_present() {
        let f = Fixture::new();
        f.write("Preamp: -3 dB\nFilter 1: OFF\nInclude: volume.txt\n");
        assert!(!f.ensure());
    }

    #[test]
    fn lookalike_lines_do_not_count_as_present() {
        for line in ["Include: other.txt", "Include: volume.txt.bak", "# Include: volume.txt", "Include volume.txt"] {
            let f = Fixture::new();
            f.write(&format!("{line}\r\n"));

            assert!(f.ensure(), "{line}");
            assert_eq!(f.first_line(), "Include: volume.txt");
        }
    }

    #[test]
    fn non_breaking_space_is_trimmed_like_dotnet() {
        // .NET's Trim strips U+00A0; Latin-1 byte 0xA0 is that character.
        let f = Fixture::new();
        let mut content = b"Include:".to_vec();
        content.push(0xA0);
        content.extend_from_slice(b"volume.txt\r\n");
        fs::write(f.config(), &content).unwrap();

        assert!(!f.ensure());
    }

    #[test]
    fn read_only_config_fails_and_leaves_the_file_and_no_temp_behind() {
        let f = Fixture::new();
        let original = "Preamp: -3 dB\r\n";
        f.write(original);
        set_readonly(&f.config(), true);

        let result = ensure_include(&f.config());

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(f.text(), original);
        assert_eq!(f.dir.file_names(), vec!["config.txt"]);
    }
}
