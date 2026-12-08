//! The handful of registry reads and writes VolMirror needs.

use std::io;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};

pub use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

use crate::fsutil::wide_str;

/// A REG_SZ (or expanded REG_EXPAND_SZ) value. None if it is missing or of
/// another type.
pub fn read_string(root: HKEY, subkey: &str, value: &str) -> Option<String> {
    let bytes = read_raw(root, subkey, value, RRF_RT_REG_SZ.0)?;
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

/// A REG_BINARY value. None if it is missing or of another type.
pub fn read_binary(root: HKEY, subkey: &str, value: &str) -> Option<Vec<u8>> {
    read_raw(root, subkey, value, RRF_RT_REG_BINARY.0)
}

fn read_raw(root: HKEY, subkey: &str, value: &str, flags: u32) -> Option<Vec<u8>> {
    let subkey = wide_str(subkey);
    let value = wide_str(value);
    let flags = windows::Win32::System::Registry::REG_ROUTINE_FLAGS(flags);

    // The value can grow between the size query and the read (Windows rewrites
    // these keys under us), so loop on ERROR_MORE_DATA.
    let mut size: u32 = 0;
    for _ in 0..4 {
        let mut buf = vec![0u8; size as usize];
        let mut len = size;
        let status = unsafe {
            RegGetValueW(
                root,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(value.as_ptr()),
                flags,
                None,
                if size == 0 { None } else { Some(buf.as_mut_ptr().cast()) },
                Some(&mut len),
            )
        };

        if status == ERROR_SUCCESS && size != 0 {
            buf.truncate(len as usize);
            return Some(buf);
        }
        if status == ERROR_SUCCESS || status == ERROR_MORE_DATA {
            // An empty value still needs one real read to confirm its type.
            size = len.max(2);
            continue;
        }
        return None;
    }
    None
}

pub fn set_string(root: HKEY, subkey: &str, value: &str, data: &str) -> io::Result<()> {
    let subkey = wide_str(subkey);
    let value = wide_str(value);
    let data = wide_str(data);
    let status = unsafe {
        RegSetKeyValueW(
            root,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
    };
    check(status)
}

/// Deletes a value; one that is already gone is fine.
pub fn delete_value(root: HKEY, subkey: &str, value: &str) -> io::Result<()> {
    let subkey = wide_str(subkey);
    let value = wide_str(value);
    let status = unsafe { RegDeleteKeyValueW(root, PCWSTR(subkey.as_ptr()), PCWSTR(value.as_ptr())) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(status)
}

fn check(status: WIN32_ERROR) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status.0 as i32))
    }
}
