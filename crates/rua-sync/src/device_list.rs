pub use rua_device_network::device_list::*;

/// Align the Device List projection with an epoch's member set.
///
/// Removing a Device rotates the epoch and the local projection must not keep
/// addressing rows outside the new member set. The local Device row is always
/// preserved even if a malformed manifest omitted it, because dropping it would
/// destroy the user's own name fact.
///
/// Returns the number of rows removed.
pub fn retain_epoch_members(
    list: &mut DeviceList,
    local_device_id: [u8; 8],
    members: &[[u8; 8]],
) -> usize {
    let before = list.devices.len();
    list.devices
        .retain(|entry| entry.device_id == local_device_id || members.contains(&entry.device_id));
    before.saturating_sub(list.devices.len())
}
