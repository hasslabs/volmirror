//! File helpers shared by the two writers.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};

/// Moves `from` onto `to`, replacing it.
///
/// MoveFileExW directly rather than std::fs::rename, because that is what the C#
/// version's File.Move(overwrite: true) calls, and the two must behave the same
/// against Equalizer APO: a read-only or locked destination fails instead of
/// being replaced through POSIX rename semantics.
pub fn move_replace(from: &Path, to: &Path) -> io::Result<()> {
    let from = wide(from.as_os_str());
    let to = wide(to.as_os_str());

    unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), MOVEFILE_REPLACE_EXISTING) }
        .map_err(|e| io::Error::from_raw_os_error(hresult_to_win32(e.code().0)))
}

/// Best-effort delete; a temp file that is already gone is fine.
pub fn try_delete(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// `path` with `suffix` appended to the file name, e.g. volume.txt -> volume.txt.tmp.
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s: OsString = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// NUL-terminated UTF-16 for a Win32 call.
pub fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// NUL-terminated UTF-16 from a &str.
pub fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Turns HRESULT_FROM_WIN32 back into the Win32 code, so io::Error::kind works.
fn hresult_to_win32(hr: i32) -> i32 {
    let hr = hr as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        (hr & 0xFFFF) as i32
    } else {
        hr as i32
    }
}
