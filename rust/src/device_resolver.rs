//! Finds an audio endpoint by name rather than by ID.
//!
//! Endpoint IDs are NOT stable: installing Equalizer APO made Windows
//! re-enumerate the UCA202 and issue it a fresh GUID, which stranded a
//! hard-coded ID. The friendly name survives that, so it is the better key.

use crate::registry::{self, HKEY_LOCAL_MACHINE};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioEndpointInfo {
    pub id: String,
    pub name: String,
}

impl AudioEndpointInfo {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        AudioEndpointInfo { id: id.into(), name: name.into() }
    }
}

const RENDER_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render";

// PKEY_Device_DeviceDesc and PKEY_DeviceInterface_FriendlyName, as the registry
// spells them.
const DESC_VALUE: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},2";
const INTERFACE_VALUE: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},6";

/// Picks an endpoint: a pinned ID if it is still present, else the first whose
/// name contains `name_contains`, case-insensitively. None if nothing matches.
pub fn pick_best_match(endpoints: &[AudioEndpointInfo], name_contains: &str, pinned_id: Option<&str>) -> Option<String> {
    if let Some(pinned) = pinned_id.filter(|p| !p.is_empty()) {
        if endpoints.iter().any(|e| e.id == pinned) {
            return Some(pinned.to_owned());
        }
    }

    let needle = name_contains.to_lowercase();
    endpoints.iter().find(|e| e.name.to_lowercase().contains(&needle)).map(|e| e.id.clone())
}

/// The friendly name Windows shows, e.g. "Högtalare (USB Audio CODEC )", read
/// from the registry like the C# build so both match the same strings. Empty if
/// the key is missing.
pub fn read_name_from_registry(endpoint_id: &str) -> String {
    // Endpoint IDs look like "{0.0.0.00000000}.{guid}"; the registry is keyed on
    // the trailing brace-wrapped GUID alone.
    let Some(last_brace) = endpoint_id.rfind('{') else {
        return String::new();
    };

    let key = format!(r"{RENDER_KEY}\{}\Properties", &endpoint_id[last_brace..]);
    let desc = registry::read_string(HKEY_LOCAL_MACHINE, &key, DESC_VALUE);
    let iface = registry::read_string(HKEY_LOCAL_MACHINE, &key, INTERFACE_VALUE);

    match (desc, iface) {
        (Some(d), Some(i)) => format!("{d} ({i})"),
        (None, Some(i)) => i,
        (Some(d), None) => d,
        (None, None) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoints() -> Vec<AudioEndpointInfo> {
        vec![
            AudioEndpointInfo::new("{0.0.0.00000000}.{aaa}", "Hogtalare (USB Audio CODEC )"),
            AudioEndpointInfo::new("{0.0.0.00000000}.{bbb}", "Hogtalare (HyperX Cloud III S Wireless)"),
            AudioEndpointInfo::new("{0.0.0.00000000}.{ccc}", "Odyssey G93SC (NVIDIA High Definition Audio)"),
        ]
    }

    fn pick(list: &[AudioEndpointInfo], name: &str, pinned: Option<&str>) -> Option<String> {
        pick_best_match(list, name, pinned)
    }

    #[test]
    fn matches_on_name_substring() {
        assert_eq!(pick(&endpoints(), "USB Audio CODEC", None).as_deref(), Some("{0.0.0.00000000}.{aaa}"));
    }

    #[test]
    fn name_match_is_case_insensitive() {
        assert_eq!(pick(&endpoints(), "usb audio codec", None).as_deref(), Some("{0.0.0.00000000}.{aaa}"));
    }

    #[test]
    fn pinned_id_wins_when_it_is_present() {
        assert_eq!(
            pick(&endpoints(), "USB Audio CODEC", Some("{0.0.0.00000000}.{bbb}")).as_deref(),
            Some("{0.0.0.00000000}.{bbb}")
        );
    }

    #[test]
    fn pinned_id_is_ignored_when_the_device_is_gone() {
        assert_eq!(
            pick(&endpoints(), "USB Audio CODEC", Some("{0.0.0.00000000}.{stale}")).as_deref(),
            Some("{0.0.0.00000000}.{aaa}")
        );
    }

    #[test]
    fn no_match_returns_none() {
        assert_eq!(pick(&endpoints(), "Focusrite Scarlett", None), None);
    }

    #[test]
    fn empty_endpoint_list_returns_none() {
        assert_eq!(pick(&[], "USB Audio CODEC", None), None);
    }

    #[test]
    fn several_name_matches_first_in_enumeration_order_wins() {
        let twins = vec![
            AudioEndpointInfo::new("{0.0.0.00000000}.{one}", "Speakers (USB Audio CODEC )"),
            AudioEndpointInfo::new("{0.0.0.00000000}.{two}", "Speakers (USB Audio CODEC )"),
        ];
        assert_eq!(pick(&twins, "USB Audio CODEC", None).as_deref(), Some("{0.0.0.00000000}.{one}"));
    }

    #[test]
    fn empty_pinned_id_is_treated_as_unpinned() {
        assert_eq!(pick(&endpoints(), "USB Audio CODEC", Some("")).as_deref(), Some("{0.0.0.00000000}.{aaa}"));
    }

    #[test]
    fn pinned_id_is_matched_exactly_including_case() {
        assert_eq!(
            pick(&endpoints(), "USB Audio CODEC", Some("{0.0.0.00000000}.{BBB}")).as_deref(),
            Some("{0.0.0.00000000}.{aaa}")
        );
    }

    #[test]
    fn pinned_id_wins_even_when_no_name_matches() {
        assert_eq!(
            pick(&endpoints(), "Focusrite Scarlett", Some("{0.0.0.00000000}.{ccc}")).as_deref(),
            Some("{0.0.0.00000000}.{ccc}")
        );
    }

    #[test]
    fn blank_name_in_settings_does_not_attach_to_an_arbitrary_device() {
        // "".contains is always true; the guarantee lives in Settings::normalize,
        // so this checks the pipeline as the app runs it.
        let dir = crate::testutil::TempDir::new("resolver");
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{ "DeviceNameContains": "   " }"#).unwrap();
        let settings = crate::settings::Settings::load(&path);

        let no_codec = &endpoints()[1..];

        assert_eq!(pick(no_codec, &settings.device_name_contains, settings.pinned_device_id.as_deref()), None);
    }

    #[test]
    fn endpoint_with_empty_name_is_skipped_by_a_non_empty_query() {
        let list = vec![
            AudioEndpointInfo::new("{0.0.0.00000000}.{noname}", ""),
            AudioEndpointInfo::new("{0.0.0.00000000}.{aaa}", "Hogtalare (USB Audio CODEC )"),
        ];
        assert_eq!(pick(&list, "USB Audio CODEC", None).as_deref(), Some("{0.0.0.00000000}.{aaa}"));
    }

    #[test]
    fn missing_registry_key_gives_an_empty_name() {
        assert_eq!(read_name_from_registry("{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}"), "");
        assert_eq!(read_name_from_registry("no brace"), "");
    }
}
