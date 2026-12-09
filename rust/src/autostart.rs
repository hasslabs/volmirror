//! Start with Windows through the HKCU Run key, under the same value name as the
//! C# build.

use std::io;
use std::path::Path;

use crate::registry::{self, HKEY_CURRENT_USER};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Task Manager's Startup tab does not delete the Run value when you disable an
/// entry; it writes a flag here. Reading only the Run key would report enabled
/// for something Windows will never launch.
const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

pub const VALUE_NAME: &str = "VolMirror";

fn process_path() -> Option<String> {
    std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned())
}

pub fn current_command() -> String {
    quote(process_path().as_deref())
}

/// True only when the Run value points at *this* executable and Windows has not
/// disabled the entry. Merely checking that a value exists would report enabled
/// after the exe moved, while Windows launches a path that no longer exists.
pub fn is_enabled() -> bool {
    registry::read_string(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME)
        .is_some_and(|command| points_at(&command, process_path().as_deref()))
        && !is_disabled_by_windows()
}

pub fn set_enabled(enabled: bool) -> io::Result<()> {
    if enabled {
        registry::set_string(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME, &current_command())
    } else {
        registry::delete_value(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME)
    }
}

pub fn quote(path: Option<&str>) -> String {
    format!("\"{}\"", path.unwrap_or(""))
}

/// Compares the executable inside a Run command line against a path.
pub fn points_at(command: &str, exe_path: Option<&str>) -> bool {
    let Some(exe_path) = exe_path else {
        return false;
    };

    let from_command = extract_executable(command);
    if from_command.is_empty() {
        return false;
    }

    // std::path::absolute is GetFullPathNameW on Windows, the same call behind
    // .NET's Path.GetFullPath: it resolves . and .. and rejects embedded NULs.
    match (std::path::absolute(Path::new(from_command)), std::path::absolute(Path::new(exe_path))) {
        (Ok(a), Ok(b)) => eq_ignore_case(&a.to_string_lossy(), &b.to_string_lossy()),
        _ => false,
    }
}

/// Pulls the executable out of a Run command line, which may be quoted and may
/// carry arguments.
pub fn extract_executable(command: &str) -> &str {
    let command = command.trim();

    if let Some(rest) = command.strip_prefix('"') {
        return match rest.find('"') {
            Some(closing) => &rest[..closing],
            None => rest,
        };
    }

    match command.find(' ') {
        Some(space) if space > 0 => &command[..space],
        _ => command,
    }
}

fn eq_ignore_case(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_uppercase).eq(b.chars().flat_map(char::to_uppercase))
}

fn is_disabled_by_windows() -> bool {
    // First byte is 0x02 when enabled and 0x03 when disabled: bit 0 is the flag.
    registry::read_binary(HKEY_CURRENT_USER, APPROVED_KEY, VALUE_NAME)
        .and_then(|flag| flag.first().copied())
        .is_some_and(|b| b & 1 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_executable_handles_quotes_and_arguments() {
        for (command, expected) in [
            (r#""C:\Apps\VolMirror.exe""#, r"C:\Apps\VolMirror.exe"),
            (r"C:\Apps\VolMirror.exe", r"C:\Apps\VolMirror.exe"),
            (r#""C:\Program Files\VolMirror.exe" --tray"#, r"C:\Program Files\VolMirror.exe"),
            (r"C:\Apps\VolMirror.exe --tray", r"C:\Apps\VolMirror.exe"),
        ] {
            assert_eq!(extract_executable(command), expected, "{command}");
        }
    }

    #[test]
    fn points_at_matches_the_same_executable() {
        assert!(points_at(r#""C:\Apps\VolMirror.exe""#, Some(r"C:\Apps\VolMirror.exe")));
    }

    #[test]
    fn points_at_ignores_case_and_redundant_segments() {
        assert!(points_at(r#""c:\apps\.\VolMirror.exe""#, Some(r"C:\Apps\VolMirror.exe")));
    }

    #[test]
    fn points_at_rejects_a_different_build() {
        // Enable autostart from the debug build, then install elsewhere: checking
        // only that a Run value exists would report enabled for the old path.
        assert!(!points_at(r#""C:\repo\target\debug\VolMirror.exe""#, Some(r"C:\repo\publish\VolMirror.exe")));
    }

    #[test]
    fn points_at_rejects_garbage() {
        assert!(!points_at("", Some(r"C:\Apps\VolMirror.exe")));
        assert!(!points_at(r#""C:\Apps\VolMirror.exe""#, None));
    }

    #[test]
    fn extract_executable_edge_cases() {
        for (command, expected) in [
            (r#"  "C:\Apps\VolMirror.exe"  "#, r"C:\Apps\VolMirror.exe"),
            (r#""C:\Program Files\VolMirror.exe"#, r"C:\Program Files\VolMirror.exe"),
            (r#""""#, ""),
            ("   ", ""),
        ] {
            assert_eq!(extract_executable(command), expected, "{command:?}");
        }
    }

    #[test]
    fn extract_executable_unquoted_path_with_spaces_stops_at_the_first_space() {
        // A known limitation, not a requirement: set_enabled always writes a
        // quoted path, so an unquoted Run value under Program Files is not ours.
        assert_eq!(extract_executable(r"C:\Program Files\VolMirror.exe"), r"C:\Program");
        assert!(!points_at(r"C:\Program Files\VolMirror.exe", Some(r"C:\Program Files\VolMirror.exe")));
    }

    #[test]
    fn quote_wraps_the_path_so_it_survives_extraction() {
        let path = r"C:\Program Files\Vol Mirror\VolMirror.exe";
        let command = quote(Some(path));

        assert_eq!(command, format!("\"{path}\""));
        assert!(points_at(&command, Some(path)));
    }

    #[test]
    fn quote_of_none_is_empty_quotes_which_points_at_nothing() {
        assert_eq!(quote(None), "\"\"");
        assert!(!points_at(&quote(None), Some(r"C:\Apps\VolMirror.exe")));
    }

    #[test]
    fn points_at_ignores_arguments_after_the_executable() {
        assert!(points_at(r#""C:\Apps\VolMirror.exe" --minimized"#, Some(r"C:\Apps\VolMirror.exe")));
    }

    #[test]
    fn points_at_resolves_parent_segments() {
        assert!(points_at(r#""C:\Apps\old\..\VolMirror.exe""#, Some(r"C:\Apps\VolMirror.exe")));
    }

    #[test]
    fn points_at_invalid_path_characters_return_false_rather_than_panic() {
        assert!(!points_at("\"C:\\Apps\\Vol\0Mirror.exe\"", Some(r"C:\Apps\VolMirror.exe")));
    }
}
