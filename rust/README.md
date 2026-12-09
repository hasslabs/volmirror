# VolMirror in Rust

A port of the C# tray app in `src/VolMirror/` that does the same thing. It is a
single native executable and needs no .NET runtime. It is the build
`install.ps1` installs; the C# build stays in the repo as the fallback.

## Build

```powershell
cargo test
cargo build --release
```

The output is `target\release\VolMirror.exe`. The release profile uses
`opt-level = "z"`, LTO, one codegen unit, `panic = "abort"` and stripped
symbols. `.cargo/config.toml` links the C runtime statically, so the exe imports
only system DLLs (user32, kernel32, ole32, shell32, combase, advapi32, oleaut32)
and needs no VC++ redistributable.

## Compared with the C# build

Both builds were measured side by side on 2026-12-08, attached to the same
UCA202 endpoint at the default 50 ms poll interval. The C# process had been
running for three days. The Rust process was a copy with its own mutex name,
writing to a scratch folder, so the installed app was left alone.

| | C# (.NET 10, WinForms) | Rust |
|---|---|---|
| Executable | 238 KB, framework-dependent | 342 KB, self-contained |
| Needs installed | .NET 10 Desktop Runtime | nothing |
| Working set | 43.3 MB | 14.4 MB |
| Private bytes | 13.6 MB | 2.2 MB |
| Threads / handles | 6 / 341 | 5 / 202 |
| CPU over 30 s, idle | 0.016 s | below timer resolution |

Most of the Rust build's working set is shared system DLLs: Core Audio, the
shell, and COM. The private bytes are the memory the process actually owns.

## Behaviour

The behaviour is the same unless the next list says otherwise. The settings
file (`%APPDATA%\VolMirror\settings.json`) and its keys, defaults and repairs
are the same. So are the dB curve, the line format, the byte-level edit of
`config.txt`, the atomic writes (`MoveFileExW` with `MOVEFILE_REPLACE_EXISTING`,
the call behind .NET's `File.Move(overwrite: true)`), the retries, pause and
resume, the tooltip states, the 4-failure warning, and the restore to 0 dB on
Quit and on logout or shutdown.

The two builds deliberately share three names, so the Rust exe can replace the
C# one in place:

- **Mutex `VolMirror.SingleInstance`.** The two builds can never run at once and
  fight over `volume.txt`. Quit the C# app before starting this one; otherwise
  it exits silently.
- **Run value `VolMirror`.** Ticking "Start with Windows" in either build points
  autostart at that build's exe.
- **The settings file.**

## What differs

- **Change notification.** The C# build only polls. This build polls on the
  same timer, since polling stays the contract, but it also registers
  `IAudioEndpointVolumeCallback`, which reads at once when Windows reports a
  change, and `IMMNotificationClient`, which detaches and re-attaches as soon as
  a device is unplugged or returns instead of up to a second later. The
  callbacks have not yet been seen firing on the UCA202. If they do, the poll
  interval could be raised.
- **Errors are values.** There is no exception filter to keep in step: every
  COM failure while reading detaches, and every I/O failure while writing counts
  as a failed write. The C# test `UnexpectedException_IsNotSwallowed` has no
  Rust counterpart.
- **"Start with Windows" is read when the menu opens**, not only at startup, so
  it reflects a change made in Task Manager meanwhile.
- **Settings parsing** tolerates a UTF-8 BOM, and treats a JSON `null` for
  `PollIntervalMs` or `MinDb` as the default instead of discarding the whole
  file. When it writes defaults, it leaves out the two computed path properties
  that System.Text.Json adds.
- **Sessions mode.** `"Mode": "Sessions"` in settings.json sets every
  application's session volume on the endpoint instead of writing
  `volume.txt`, so Equalizer APO is not needed. The C# build has no such mode
  and ignores the key. See the main README.
- **Installer.** `install.ps1` now installs this build; `install.ps1 -CSharp`
  puts the C# build back.

## Not verified yet

These were tested by hand on the C# build and need the same check here: the
slider, media keys and mute audibly tracking over TOSLINK; unplugging and
replugging the DAC; the tray menu; and the restore to 0 dB at logout.

## Layout

| Rust | C# | Tests |
|---|---|---|
| `src/preamp.rs` | `PreampMapper.cs` | `PreampMapperTests` |
| `src/apo_config.rs` | `ApoConfig.cs` | `ApoConfigTests` |
| `src/preamp_writer.rs` | `PreampWriter.cs` | `PreampWriterTests` |
| `src/settings.rs` | `Settings.cs` | `SettingsTests` |
| `src/autostart.rs` | `Autostart.cs` | `AutostartTests` |
| `src/device_resolver.rs` | `DeviceResolver.cs` | `DeviceResolverTests` |
| `src/watcher.rs` | `EndpointWatcher.cs` (poll logic) | `EndpointWatcherTests` |
| `src/mirror.rs` | `TrayApp.cs` (logic) | `TrayAppTests` |
| `src/audio.rs` | `EndpointWatcher.cs` + `Interop/CoreAudio.cs` (COM) | none, by hand |
| `src/main.rs` | `TrayApp.cs` + `Program.cs` (Win32 tray) | none, by hand |

The C# tests reach private state through reflection. Here the logic is split
from the COM and Win32 shell instead (`Watcher<S: VolumeSource>`, `Mirror`), so
the tests drive it directly, with a fake endpoint.
