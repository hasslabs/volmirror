//! Diagnostics: lists render endpoints, then samples the configured device's
//! volume, volume.txt and the session volumes (Sessions mode) side by side.
//!
//!     cargo run --example probe -- [seconds]

use std::time::{Duration, Instant};

use volmirror::device_resolver::{pick_best_match, read_name_from_registry, AudioEndpointInfo};
use volmirror::fsutil::wide_str;
use volmirror::settings::Settings;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eConsole, eRender, AudioSessionStateExpired, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};

fn main() -> windows::core::Result<()> {
    let seconds: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(30);
    let settings = Settings::load(&Settings::default_path());

    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;

        let default_id = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?.GetId()?;
        let default_id_s = default_id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(default_id.0 as *const _));

        let collection = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let mut list = Vec::new();
        for i in 0..collection.GetCount()? {
            let id = collection.Item(i)?.GetId()?;
            let s = id.to_string().unwrap_or_default();
            CoTaskMemFree(Some(id.0 as *const _));
            let name = read_name_from_registry(&s);
            println!("{} {s}  {name}", if s == default_id_s { "*default*" } else { "         " });
            list.push(AudioEndpointInfo { id: s, name });
        }

        let Some(id) = pick_best_match(&list, &settings.device_name_contains, settings.pinned_device_id.as_deref()) else {
            println!("no endpoint matches {:?}", settings.device_name_contains);
            return Ok(());
        };
        println!("matched: {id}  default: {}", id == default_id_s);

        let wide = wide_str(&id);
        let device = enumerator.GetDevice(PCWSTR(wide.as_ptr()))?;
        let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
        let sessions: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let path = settings.volume_file_path();

        // "probe <seconds> <scalar>": set the endpoint volume first, to drive the
        // whole chain without touching the slider. Restored to the old value after.
        let set: Option<f32> = std::env::args().nth(2).and_then(|s| s.parse().ok());
        let original = volume.GetMasterVolumeLevelScalar()?;
        if let Some(v) = set {
            volume.SetMasterVolumeLevelScalar(v, std::ptr::null())?;
            println!("set scalar to {v} (was {original:.3})");
        }

        let start = Instant::now();
        let mut last = String::new();
        while start.elapsed() < Duration::from_secs(seconds) {
            let scalar = volume.GetMasterVolumeLevelScalar()?;
            let muted = volume.GetMute()?.as_bool();
            let file = std::fs::read_to_string(&path).unwrap_or_default().trim().to_string();
            let line = format!("scalar={scalar:.3} muted={muted}  file={file}  sessions=[{}]", session_levels(&sessions));
            if line != last {
                println!("{:6.1}s  {line}", start.elapsed().as_secs_f32());
                last = line;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        if set.is_some() {
            volume.SetMasterVolumeLevelScalar(original, std::ptr::null())?;
            std::thread::sleep(Duration::from_millis(500));
            let file = std::fs::read_to_string(&path).unwrap_or_default();
            println!("restored scalar to {original:.3}  file={}", file.trim());
        }
    }
    Ok(())
}

/// "pid:level" for every live session on the endpoint.
unsafe fn session_levels(manager: &IAudioSessionManager2) -> String {
    let mut out = Vec::new();
    unsafe {
        let Ok(list) = manager.GetSessionEnumerator() else { return String::new() };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(control) = list.GetSession(i) else { continue };
            if control.GetState().is_ok_and(|s| s == AudioSessionStateExpired) {
                continue;
            }
            let pid = control.cast::<IAudioSessionControl2>().and_then(|c| c.GetProcessId()).unwrap_or(0);
            let level = control.cast::<ISimpleAudioVolume>().and_then(|v| v.GetMasterVolume()).unwrap_or(-1.0);
            out.push(format!("{pid}:{level:.4}"));
        }
    }
    out.join(" ")
}
