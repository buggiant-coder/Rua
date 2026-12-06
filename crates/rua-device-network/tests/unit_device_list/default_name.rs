use rua_device_network::device_list::{
    default_friendly_name_from, DeviceEntry, DeviceList, DeviceNameRecord,
};

fn public_key(bytes: [u8; 4]) -> [u8; 32] {
    let mut key = [0u8; 32];
    key[..4].copy_from_slice(&bytes);
    key
}

fn entry(device_id: u8, friendly_name: &str) -> DeviceEntry {
    DeviceEntry {
        device_id: [device_id; 8],
        public_key: [device_id; 32],
        label: "test".into(),
        friendly_name: friendly_name.into(),
        added_at_ms: 1_000,
        last_seen_ms: 1_000,
        direct_addrs: Vec::new(),
    }
}

#[test]
fn platform_friendly_name_wins_over_hostname() {
    assert_eq!(
        default_friendly_name_from(
            "macos",
            &public_key([0xab; 4]),
            Some("192.168.1.4"),
            Some("admin的Mac Mini"),
        ),
        "admin的Mac Mini"
    );
}

#[test]
fn valid_hostname_is_used_when_platform_name_is_unavailable() {
    assert_eq!(
        default_friendly_name_from(
            "linux",
            &public_key([1, 2, 3, 4]),
            Some("workstation"),
            None
        ),
        "workstation"
    );
}

#[test]
fn ip_literal_hostname_is_never_an_automatic_name() {
    for hostname in ["192.168.1.4", "::1", "fe80::1", "  10.0.0.7  "] {
        assert_eq!(
            default_friendly_name_from("macos", &public_key([0xab; 4]), Some(hostname), None),
            "macos-abababab",
            "hostname {hostname:?} must not be adopted automatically"
        );
    }
}

#[test]
fn placeholder_hostnames_are_never_automatic_names() {
    for hostname in [
        "localhost",
        "localhost.localdomain",
        "unknown",
        "UNKNOWN",
        "",
        "   ",
    ] {
        assert_eq!(
            default_friendly_name_from("linux", &public_key([1, 2, 3, 4]), Some(hostname), None),
            "linux-01020304",
            "hostname {hostname:?} must not be adopted automatically"
        );
    }
}

#[test]
fn unusable_platform_name_falls_through_to_hostname() {
    assert_eq!(
        default_friendly_name_from(
            "linux",
            &public_key([1, 2, 3, 4]),
            Some("workstation"),
            Some("192.168.1.4"),
        ),
        "workstation"
    );
    assert_eq!(
        default_friendly_name_from(
            "linux",
            &public_key([1, 2, 3, 4]),
            Some("workstation"),
            Some("  ")
        ),
        "workstation"
    );
}

#[test]
fn fallback_is_platform_plus_public_key_prefix() {
    assert_eq!(
        default_friendly_name_from("macos", &public_key([0xde, 0xad, 0xbe, 0xef]), None, None),
        "macos-deadbeef"
    );
}

#[test]
fn display_name_prefers_name_records_then_entry_and_trims() {
    let mut list = DeviceList::default();
    list.add_device(entry(1, "entry name"));
    assert_eq!(list.display_name(&[1; 8]), Some("entry name"));

    let id = hex::encode([1; 8]);
    list.name_records.insert(
        id.clone(),
        DeviceNameRecord {
            friendly_name: "  record name  ".into(),
            ..Default::default()
        },
    );
    assert_eq!(list.display_name(&[1; 8]), Some("record name"));

    list.name_records.get_mut(&id).unwrap().friendly_name = "   ".into();
    assert_eq!(list.display_name(&[1; 8]), Some("entry name"));

    assert_eq!(list.display_name(&[9; 8]), None);
}

#[test]
fn explicitly_saved_ip_style_name_is_preserved() {
    let mut list = DeviceList::default();
    list.add_device(entry(1, "192.168.1.4"));
    assert_eq!(list.display_name(&[1; 8]), Some("192.168.1.4"));
}
