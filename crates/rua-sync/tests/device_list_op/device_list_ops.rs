use rua_sync::device_list::{DeviceEntry, DeviceList};

fn make_entry(id: u8) -> DeviceEntry {
    DeviceEntry {
        device_id: [id; 8],
        public_key: [id; 32],
        label: String::new(),
        friendly_name: String::new(),
        added_at_ms: 0,
        last_seen_ms: 0,
        direct_addrs: vec![],
    }
}

#[test]
fn add_device_deduplicates() {
    let mut list = DeviceList::new();
    let entry = make_entry(1);
    list.add_device(entry.clone());
    list.add_device(entry.clone());
    assert_eq!(list.devices.len(), 1);
}

#[test]
fn contains_device_works() {
    let mut list = DeviceList::new();
    let entry = make_entry(5);
    assert!(!list.contains_device(&[5; 8]));
    list.add_device(entry);
    assert!(list.contains_device(&[5; 8]));
}

#[test]
fn public_keys_returns_all() {
    let mut list = DeviceList::new();
    list.add_device(make_entry(1));
    list.add_device(make_entry(2));
    let keys = list.public_keys();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0], [1u8; 32]);
    assert_eq!(keys[1], [2u8; 32]);
}

#[test]
fn add_device_writes_current_name_record() {
    use rua_sync::hlc::HlcTimestamp;

    let mut list = DeviceList::new();
    list.add_device(DeviceEntry {
        friendly_name: "android-01010101".into(),
        added_at_ms: 1_700_000_000_000,
        ..make_entry(1)
    });

    let record = list
        .name_records
        .get("0101010101010101")
        .expect("new membership must carry its initial name fact");
    assert_eq!(record.friendly_name, "android-01010101");
    assert_eq!(
        HlcTimestamp::from_sortable_bytes(&record.revision),
        HlcTimestamp {
            wall_ms: 1_700_000_000_000,
            counter: 0,
            device_id: [1; 8],
        }
    );
}

#[test]
fn add_device_keeps_existing_rename_record() {
    use rua_sync::hlc::HlcTimestamp;

    let mut list = DeviceList::new();
    list.add_device(DeviceEntry {
        friendly_name: "default".into(),
        added_at_ms: 10,
        ..make_entry(1)
    });
    let renamed = HlcTimestamp {
        wall_ms: 500,
        counter: 0,
        device_id: [2; 8],
    };
    list.name_records
        .get_mut("0101010101010101")
        .unwrap()
        .friendly_name = "My Phone".into();
    list.name_records
        .get_mut("0101010101010101")
        .unwrap()
        .revision = renamed.to_sortable_bytes();
    list.rename_device(&[1; 8], "My Phone");

    list.add_device(DeviceEntry {
        friendly_name: "default".into(),
        added_at_ms: 10,
        ..make_entry(1)
    });

    let record = &list.name_records["0101010101010101"];
    assert_eq!(record.friendly_name, "My Phone");
    assert_eq!(record.revision, renamed.to_sortable_bytes());
    assert_eq!(list.devices[0].friendly_name, "My Phone");
}

#[test]
fn add_device_without_name_does_not_invent_a_name_record() {
    let mut list = DeviceList::new();
    list.add_device(make_entry(3));
    assert!(list.name_records.is_empty());
}
