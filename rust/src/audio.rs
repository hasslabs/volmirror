//! Core Audio through the `windows` crate: finding the endpoint, reading its
//! volume, and the two notification callbacks.
//!
//! Polling stays the contract, as in the C# build: the callbacks are unproven on
//! a hardware-delegated endpoint that ignores its own volume, so they only wake
//! the message loop early. If they never fire, the poll timer still mirrors.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{implement, Interface, Ref, GUID, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, PROPERTYKEY, WPARAM};
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    eRender, EDataFlow, ERole, IAudioSessionControl, IAudioSessionManager2, IAudioSessionNotification,
    IAudioSessionNotification_Impl, IMMDevice, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, ISimpleAudioVolume, MMDeviceEnumerator, AUDIO_VOLUME_NOTIFICATION_DATA,
    DEVICE_STATE, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use volmirror::device_resolver::{pick_best_match, read_name_from_registry, AudioEndpointInfo};
use volmirror::fsutil::wide_str;
use volmirror::watcher::{ReadError, VolumeReading, VolumeSource};

/// Posted when the endpoint reports a volume or mute change.
pub const WM_APP_VOLUME: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;
/// Posted when a render device is added, removed or changes state.
pub const WM_APP_DEVICES: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 2;
/// Posted when an application opens a new audio session on the endpoint.
pub const WM_APP_SESSIONS: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 4;

/// Tags VolMirror's own session volume changes, for anyone listening.
const SESSION_EVENT_CONTEXT: GUID = GUID::from_u128(0x5f0c_2b8e_7a41_4d63_9e1a_6c3d_0b7f_a215);

/// A session counts as already at the level within this much, so the 500 ms
/// re-apply does not keep writing the same value.
const LEVEL_TOLERANCE: f32 = 0.0005;

/// Coalesces volume notifications: a fast drag fires dozens, and one pending
/// message is enough to make the loop read the current value.
pub static VOLUME_PENDING: AtomicBool = AtomicBool::new(false);

/// The window handle as an integer: HWND is not Send, and COM calls these
/// callbacks on its own threads. PostMessageW is safe from any thread.
#[derive(Clone, Copy)]
struct Target(usize);

impl Target {
    fn post(self, msg: u32) {
        unsafe {
            let _ = PostMessageW(Some(HWND(self.0 as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCallback {
    target: Target,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
    fn OnNotify(&self, _data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if !VOLUME_PENDING.swap(true, Ordering::AcqRel) {
            self.target.post(WM_APP_VOLUME);
        }
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceEvents {
    target: Target,
}

// Must not block: these run on the audio service's notification thread.
impl IMMNotificationClient_Impl for DeviceEvents_Impl {
    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> windows::core::Result<()> {
        self.target.post(WM_APP_DEVICES);
        Ok(())
    }

    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        self.target.post(WM_APP_DEVICES);
        Ok(())
    }

    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        self.target.post(WM_APP_DEVICES);
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, _flow: EDataFlow, _role: ERole, _id: &PCWSTR) -> windows::core::Result<()> {
        // Irrelevant by design: VolMirror follows one named device, not the default.
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

#[implement(IAudioSessionNotification)]
struct SessionEvents {
    target: Target,
}

// Runs on the audio service's thread: only wake the message loop, which sets
// the new session's volume along with the rest.
impl IAudioSessionNotification_Impl for SessionEvents_Impl {
    fn OnSessionCreated(&self, _session: Ref<IAudioSessionControl>) -> windows::core::Result<()> {
        self.target.post(WM_APP_SESSIONS);
        Ok(())
    }
}

/// The endpoint's audio sessions, one per application playing on it. Setting
/// their volume is what Sessions mode uses in place of Equalizer APO.
pub struct Sessions {
    manager: IAudioSessionManager2,
    notification: Option<IAudioSessionNotification>,
}

impl Sessions {
    fn open(device: &IMMDevice, target: Target) -> Option<Sessions> {
        unsafe {
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_INPROC_SERVER, None).ok()?;

            // The session manager only reports new sessions to a client that has
            // enumerated them at least once.
            let _ = manager.GetSessionEnumerator();

            // Optional: without it a new application is still caught by the
            // 500 ms re-apply, just not at once.
            let notification: IAudioSessionNotification = SessionEvents { target }.into();
            let notification = manager.RegisterSessionNotification(&notification).ok().map(|()| notification);

            Some(Sessions { manager, notification })
        }
    }

    /// Sets every session on the endpoint to `level` (0.0-1.0, amplitude).
    /// Sessions already there are skipped. Best effort: a session that ends
    /// mid-loop just fails its call.
    pub fn apply(&self, level: f32) {
        unsafe {
            let Ok(sessions) = self.manager.GetSessionEnumerator() else { return };
            let Ok(count) = sessions.GetCount() else { return };

            for i in 0..count {
                let Ok(control) = sessions.GetSession(i) else { continue };
                let Ok(volume) = control.cast::<ISimpleAudioVolume>() else { continue };

                let current = volume.GetMasterVolume().unwrap_or(-1.0);
                if (current - level).abs() > LEVEL_TOLERANCE {
                    let _ = volume.SetMasterVolume(level, &SESSION_EVENT_CONTEXT);
                }
            }
        }
    }
}

impl Drop for Sessions {
    fn drop(&mut self) {
        if let Some(notification) = self.notification.take() {
            unsafe {
                let _ = self.manager.UnregisterSessionNotification(&notification);
            }
        }
    }
}

/// The device enumerator plus our registration for device-change events.
pub struct Audio {
    enumerator: IMMDeviceEnumerator,
    device_events: Option<IMMNotificationClient>,
    target: Target,
}

impl Audio {
    /// Needs COM initialised on this thread.
    pub fn new(hwnd: HWND) -> windows::core::Result<Self> {
        let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let target = Target(hwnd.0 as usize);

        // Optional: without it, a returning device is still picked up by the
        // once-a-second re-attach, just not instantly.
        let client: IMMNotificationClient = DeviceEvents { target }.into();
        let device_events = unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }.ok().map(|()| client);

        Ok(Audio { enumerator, device_events, target })
    }

    /// Active render endpoints, with names read from the registry.
    pub fn list_active_render_endpoints(&self) -> Vec<AudioEndpointInfo> {
        let mut result = Vec::new();
        unsafe {
            let Ok(collection) = self.enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
                return result;
            };
            let Ok(count) = collection.GetCount() else {
                return result;
            };

            for i in 0..count {
                let Ok(device) = collection.Item(i) else { continue };
                let Ok(id) = device.GetId() else { continue };
                let text = id.to_string();
                CoTaskMemFree(Some(id.0 as *const _));

                if let Ok(id) = text {
                    let name = read_name_from_registry(&id);
                    result.push(AudioEndpointInfo { id, name });
                }
            }
        }
        result
    }

    /// Resolves the configured device (by name every time: the ID changes when
    /// Windows re-enumerates it) and opens its volume control, plus its session
    /// manager when `with_sessions` is set.
    pub fn open(&self, name_contains: &str, pinned_id: Option<&str>, with_sessions: bool) -> Option<Endpoint> {
        let id = pick_best_match(&self.list_active_render_endpoints(), name_contains, pinned_id)?;
        let wide_id = wide_str(&id);

        unsafe {
            let device = self.enumerator.GetDevice(PCWSTR(wide_id.as_ptr())).ok()?;
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_INPROC_SERVER, None).ok()?;

            let callback: IAudioEndpointVolumeCallback = VolumeCallback { target: self.target }.into();
            let callback = volume.RegisterControlChangeNotify(&callback).ok().map(|()| callback);

            let sessions = if with_sessions { Sessions::open(&device, self.target) } else { None };

            Some(Endpoint { volume, callback, sessions })
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        if let Some(client) = self.device_events.take() {
            unsafe {
                let _ = self.enumerator.UnregisterEndpointNotificationCallback(&client);
            }
        }
    }
}

/// One opened endpoint. Dropping it unregisters the callback and releases it.
pub struct Endpoint {
    volume: IAudioEndpointVolume,
    callback: Option<IAudioEndpointVolumeCallback>,
    sessions: Option<Sessions>,
}

impl Endpoint {
    pub fn sessions(&self) -> Option<&Sessions> {
        self.sessions.as_ref()
    }
}

impl VolumeSource for Endpoint {
    fn read(&mut self) -> Result<VolumeReading, ReadError> {
        unsafe {
            let scalar = self.volume.GetMasterVolumeLevelScalar().map_err(|e| ReadError(e.code().0))?;
            let muted = self.volume.GetMute().map_err(|e| ReadError(e.code().0))?.as_bool();
            Ok(VolumeReading { scalar, muted })
        }
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(callback) = self.callback.take() {
            unsafe {
                let _ = self.volume.UnregisterControlChangeNotify(&callback);
            }
        }
    }
}
