use rua_sync::sync_blob_store::resolve_sync_blob_store_dir;

#[test]
fn resolves_new_blob_store_dir_by_default() {
    let dir = tempfile::tempdir().unwrap();

    assert_eq!(
        resolve_sync_blob_store_dir(dir.path()),
        dir.path().join("blobs")
    );
}
