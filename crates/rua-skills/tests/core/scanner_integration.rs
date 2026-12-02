use std::io::{Cursor, Write};
use std::sync::Arc;

use rua_skills::scanner_integration::InMemoryScannerHandle;
use rua_skills::{InstallMeta, SkillBundleWrite, SkillError, SkillPoolService, SkillService};
use serde_json::{Map, Value};
use tempfile::TempDir;
use zip::write::{SimpleFileOptions, ZipWriter};
use zip::CompressionMethod;

const SAMPLE_SKILL: &str = "---
name: demo
description: demo skill for scanner integration tests
---

# Body
";

fn allow_handle() -> Arc<InMemoryScannerHandle> {
    Arc::new(InMemoryScannerHandle::allow())
}

fn block_handle() -> Arc<InMemoryScannerHandle> {
    Arc::new(InMemoryScannerHandle::block_with(
        "CRITICAL",
        "test-induced block for demo skill",
        vec!["[CRITICAL] dummy-finding".to_string()],
    ))
}

fn workspace() -> TempDir {
    tempfile::tempdir().expect("workspace tempdir")
}

fn build_zip_with(skill_name: &str, content: &str) -> Vec<u8> {
    let buf: Vec<u8> = Vec::new();
    let mut zw = ZipWriter::new(Cursor::new(buf));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zw.start_file(format!("{skill_name}/SKILL.md"), opts)
        .unwrap();
    zw.write_all(content.as_bytes()).unwrap();
    let cursor = zw.finish().unwrap();
    cursor.into_inner()
}

#[test]
fn service_create_skill_blocks_when_scanner_rejects() {
    let dir = workspace();
    let scanner = block_handle();
    let svc = SkillService::new(dir.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);

    let err = svc
        .create_skill("demo", SAMPLE_SKILL, None, false)
        .expect_err("scanner block must surface as Err");

    match &err {
        SkillError::ScanBlocked {
            skill_name,
            findings,
            max_severity,
            ..
        } => {
            assert_eq!(skill_name, "demo");
            assert_eq!(max_severity, "CRITICAL");
            assert!(!findings.is_empty());
        }
        other => panic!("expected ScanBlocked, got {other:?}"),
    }

    let installed = dir.path().join("skills").join("demo");
    assert!(!installed.exists(), "blocked skill leaked at {installed:?}");

    let calls = scanner.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].skill_name, "demo");
}

#[test]
fn service_create_skill_allows_when_scanner_accepts() {
    let dir = workspace();
    let scanner = allow_handle();
    let svc = SkillService::new(dir.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);

    let created = svc
        .create_skill("demo", SAMPLE_SKILL, None, true)
        .expect("create_skill must succeed when scanner allows");
    assert_eq!(created.as_deref(), Some("demo"));

    let installed = dir.path().join("skills").join("demo").join("SKILL.md");
    assert!(installed.exists());

    let calls = scanner.calls();
    assert_eq!(calls.len(), 1);
}

fn install_meta() -> InstallMeta {
    InstallMeta {
        installed_from: "hub".to_string(),
        source_url: "https://example.invalid/demo.zip".to_string(),
        installed_at: "2026-12-02T00:00:00Z".to_string(),
        updated_at: None,
        installed_version: "1.0.0".to_string(),
        content_hash: "deadbeef".to_string(),
        market_meta: None,
    }
}

fn bundle<'a>(
    name: &'a str,
    content: &'a str,
    references: &'a Map<String, Value>,
    scripts: &'a Map<String, Value>,
    extra_files: &'a Map<String, Value>,
    install_meta: &'a InstallMeta,
) -> SkillBundleWrite<'a> {
    SkillBundleWrite {
        name,
        content,
        references,
        scripts,
        extra_files,
        install_meta: Some(install_meta),
    }
}

#[test]
fn service_create_skill_bundle_scanner_block_leaves_no_half_install() {
    let dir = workspace();
    let references: Map<String, Value> = serde_json::from_value(serde_json::json!({
        "guide.md": "reference body",
    }))
    .unwrap();
    let scripts: Map<String, Value> = serde_json::from_value(serde_json::json!({
        "run.sh": "#!/bin/sh\necho hi\n",
    }))
    .unwrap();
    let meta = install_meta();

    let scanner = block_handle();
    let svc = SkillService::new(dir.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);

    let err = svc
        .create_skill_bundle(
            bundle(
                "demo",
                SAMPLE_SKILL,
                &references,
                &scripts,
                &Map::new(),
                &meta,
            ),
            false,
        )
        .expect_err("blocked bundle must not publish");
    assert!(matches!(err, SkillError::ScanBlocked { .. }));

    let skills_root = dir.path().join("skills");
    assert!(!skills_root.join("demo").exists());
    let leftovers: Vec<_> = std::fs::read_dir(&skills_root)
        .map(|entries| entries.filter_map(|e| e.ok()).collect())
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "staging leftovers after blocked bundle: {leftovers:?}"
    );
    let stage_leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(".rua_skill_stage_")
                })
                .collect()
        })
        .unwrap_or_default();
    assert!(
        stage_leftovers.is_empty(),
        "staging dirs leaked into the workspace: {stage_leftovers:?}"
    );
    let manifest = std::fs::read(dir.path().join("skill.json")).unwrap_or_default();
    assert!(
        !String::from_utf8_lossy(&manifest).contains("\"demo\""),
        "blocked bundle leaked into the manifest"
    );
    assert_eq!(scanner.calls().len(), 1);
}

#[test]
fn service_create_skill_bundle_publishes_complete_bundle() {
    let dir = workspace();
    let references: Map<String, Value> = serde_json::from_value(serde_json::json!({
        "guide.md": "reference body",
        "nested": { "deep.md": "deep body" },
    }))
    .unwrap();
    let scripts: Map<String, Value> = serde_json::from_value(serde_json::json!({
        "run.sh": "#!/bin/sh\necho hi\n",
    }))
    .unwrap();
    let meta = install_meta();

    let svc = SkillService::new(dir.path().to_path_buf()).unwrap();
    let created = svc
        .create_skill_bundle(
            bundle(
                "demo",
                SAMPLE_SKILL,
                &references,
                &scripts,
                &Map::new(),
                &meta,
            ),
            false,
        )
        .expect("create bundle");
    assert_eq!(created.as_deref(), Some("demo"));

    let skill_dir = dir.path().join("skills").join("demo");
    assert!(skill_dir.join("SKILL.md").exists());
    assert_eq!(
        std::fs::read_to_string(skill_dir.join("references/guide.md")).unwrap(),
        "reference body"
    );
    assert_eq!(
        std::fs::read_to_string(skill_dir.join("references/nested/deep.md")).unwrap(),
        "deep body"
    );
    assert!(skill_dir.join("scripts/run.sh").exists());
    assert!(skill_dir.join("_meta.json").exists());

    let manifest: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("skill.json")).unwrap()).unwrap();
    assert!(manifest.pointer("/skills/demo/metadata").is_some());
}

#[test]
fn service_create_bundle_manifest_failure_rolls_back_published_dir() {
    let dir = workspace();
    let skills_root = dir.path().join("skills");
    std::fs::create_dir_all(&skills_root).unwrap();
    // A directory at the manifest path makes the atomic manifest write fail
    // after the bundle directory has been published.
    std::fs::create_dir_all(dir.path().join("skill.json")).unwrap();

    let svc = SkillService::new(dir.path().to_path_buf()).unwrap();
    let err = svc
        .create_skill("demo", SAMPLE_SKILL, None, false)
        .expect_err("manifest write must fail");
    assert!(
        matches!(err, SkillError::Io(_)),
        "unexpected error: {err:?}"
    );
    assert!(
        !skills_root.join("demo").exists(),
        "manifest failure must not leave a half-installed skill"
    );
}

#[test]
fn service_save_scan_block_preserves_existing_bundle() {
    let dir = workspace();
    let references: Map<String, Value> = serde_json::from_value(serde_json::json!({
        "guide.md": "reference body",
    }))
    .unwrap();
    let scripts = Map::new();
    let meta = install_meta();

    let setup = SkillService::new(dir.path().to_path_buf()).unwrap();
    setup
        .create_skill_bundle(
            bundle(
                "demo",
                SAMPLE_SKILL,
                &references,
                &scripts,
                &Map::new(),
                &meta,
            ),
            false,
        )
        .expect("bootstrap bundle");

    let scanner = block_handle();
    let svc = SkillService::new(dir.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);
    let new_md = format!("{SAMPLE_SKILL}\n## new section\n");
    let err = svc
        .save_skill("demo", &new_md, None, None, false)
        .expect_err("blocked save must fail");
    assert!(matches!(err, SkillError::ScanBlocked { .. }));

    let skill_dir = dir.path().join("skills").join("demo");
    assert_eq!(
        std::fs::read_to_string(skill_dir.join("SKILL.md")).unwrap(),
        SAMPLE_SKILL
    );
    assert_eq!(
        std::fs::read_to_string(skill_dir.join("references/guide.md")).unwrap(),
        "reference body"
    );
    assert!(skill_dir.join("_meta.json").exists());
    assert_eq!(scanner.calls().len(), 1);
}

#[test]
fn service_rename_scan_block_keeps_old_bundle_and_manifest() {
    let dir = workspace();
    let references: Map<String, Value> = serde_json::from_value(serde_json::json!({
        "guide.md": "reference body",
    }))
    .unwrap();
    let scripts = Map::new();
    let meta = install_meta();

    let setup = SkillService::new(dir.path().to_path_buf()).unwrap();
    setup
        .create_skill_bundle(
            bundle(
                "demo",
                SAMPLE_SKILL,
                &references,
                &scripts,
                &Map::new(),
                &meta,
            ),
            false,
        )
        .expect("bootstrap bundle");

    let scanner = block_handle();
    let svc = SkillService::new(dir.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);
    let renamed = "---\nname: renamed\ndescription: renamed skill\n---\n";
    let err = svc
        .save_skill("demo", renamed, Some("renamed"), None, false)
        .expect_err("blocked rename must fail");
    assert!(matches!(err, SkillError::ScanBlocked { .. }));

    let skills_root = dir.path().join("skills");
    assert!(skills_root.join("demo/SKILL.md").exists());
    assert!(skills_root.join("demo/references/guide.md").exists());
    assert!(!skills_root.join("renamed").exists());

    let manifest: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("skill.json")).unwrap()).unwrap();
    assert!(manifest.pointer("/skills/demo").is_some());
    assert!(manifest.pointer("/skills/renamed").is_none());
    assert_eq!(scanner.calls().len(), 1);
}

#[test]
fn service_save_skill_in_place_blocks_on_scanner() {
    let dir = workspace();

    let svc_setup = SkillService::new(dir.path().to_path_buf()).unwrap();
    svc_setup
        .create_skill("demo", SAMPLE_SKILL, None, false)
        .expect("bootstrap create");

    let scanner = block_handle();
    let svc = SkillService::new(dir.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);

    let new_md = format!("{SAMPLE_SKILL}\n## new section\n");
    let err = svc
        .save_skill("demo", &new_md, None, None, false)
        .expect_err("save_skill must propagate scanner block");
    assert!(matches!(err, SkillError::ScanBlocked { .. }));

    let on_disk =
        std::fs::read_to_string(dir.path().join("skills").join("demo").join("SKILL.md")).unwrap();
    assert_eq!(on_disk, SAMPLE_SKILL);
    assert_eq!(scanner.calls().len(), 1);
}

#[test]
fn service_enable_skill_blocks_on_scanner() {
    let dir = workspace();
    let svc_setup = SkillService::new(dir.path().to_path_buf()).unwrap();
    svc_setup
        .create_skill("demo", SAMPLE_SKILL, None, false)
        .expect("bootstrap create");

    let scanner = block_handle();
    let svc = SkillService::new(dir.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);

    let err = svc
        .enable_skill("demo")
        .expect_err("enable_skill must re-scan and propagate block");
    assert!(matches!(err, SkillError::ScanBlocked { .. }));
    assert_eq!(scanner.calls().len(), 1);
}

#[test]
fn service_import_from_zip_blocks_on_scanner() {
    let dir = workspace();
    let scanner = block_handle();
    let svc = SkillService::new(dir.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);

    let zip_bytes = build_zip_with("demo", SAMPLE_SKILL);
    let err = svc
        .import_from_zip(&zip_bytes, false)
        .expect_err("import_from_zip must propagate block");
    assert!(matches!(err, SkillError::ScanBlocked { .. }));
    assert!(!dir.path().join("skills").join("demo").exists());
    assert_eq!(scanner.calls().len(), 1);
}

#[test]
fn pool_create_skill_blocks_on_scanner() {
    let pool = workspace();
    let scanner = block_handle();
    let svc = SkillPoolService::new_in(pool.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);

    let err = svc
        .create_skill(
            "demo",
            SAMPLE_SKILL,
            None,
            rua_skills::SkillSource::Customized,
        )
        .expect_err("pool create must propagate block");
    assert!(matches!(err, SkillError::ScanBlocked { .. }));

    assert!(!pool.path().join("demo").exists());
    assert_eq!(scanner.calls().len(), 1);
}

#[test]
fn pool_upload_blocks_on_scanner() {
    let workspace_dir = workspace();
    let pool = workspace();

    let ws = SkillService::new(workspace_dir.path().to_path_buf()).unwrap();
    ws.create_skill("demo", SAMPLE_SKILL, None, false).unwrap();

    let scanner = block_handle();
    let pool_svc = SkillPoolService::new_in(pool.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);
    let err = pool_svc
        .upload_from_workspace(workspace_dir.path(), "demo", None, false)
        .expect_err("pool upload must propagate block");
    assert!(matches!(err, SkillError::ScanBlocked { .. }));
    assert!(!pool.path().join("demo").exists());
    assert_eq!(scanner.calls().len(), 1);
}

#[test]
fn pool_download_blocks_on_scanner_and_keeps_workspace_clean() {
    let workspace_dir = workspace();
    let pool = workspace();

    let pool_setup = SkillPoolService::new_in(pool.path().to_path_buf()).unwrap();
    pool_setup
        .create_skill(
            "demo",
            SAMPLE_SKILL,
            None,
            rua_skills::SkillSource::Customized,
        )
        .expect("seed pool skill");

    let scanner = block_handle();
    let pool_svc = SkillPoolService::new_in(pool.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);

    let err = pool_svc
        .download_to_workspace(workspace_dir.path(), "demo", None, false)
        .expect_err("download must propagate scanner block");
    assert!(matches!(err, SkillError::ScanBlocked { .. }));

    let installed = workspace_dir.path().join("skills").join("demo");
    assert!(
        !installed.exists(),
        "blocked download leaked at {installed:?}"
    );

    assert_eq!(scanner.calls().len(), 1);
}

#[test]
fn no_scanner_means_no_calls_and_no_blocks() {
    let dir = workspace();
    let svc = SkillService::new(dir.path().to_path_buf()).unwrap();
    let created = svc.create_skill("demo", SAMPLE_SKILL, None, true).unwrap();
    assert_eq!(created.as_deref(), Some("demo"));
    assert!(dir
        .path()
        .join("skills")
        .join("demo")
        .join("SKILL.md")
        .exists());
}

#[test]
fn pool_download_overwrite_scan_block_keeps_previous_workspace_bundle() {
    let workspace_dir = workspace();
    let pool = workspace();

    let pool_setup = SkillPoolService::new_in(pool.path().to_path_buf()).unwrap();
    pool_setup
        .create_skill(
            "demo",
            SAMPLE_SKILL,
            None,
            rua_skills::SkillSource::Customized,
        )
        .expect("seed pool skill");
    pool_setup
        .download_to_workspace(workspace_dir.path(), "demo", None, false)
        .expect("first download");

    let scanner = block_handle();
    let pool_svc = SkillPoolService::new_in(pool.path().to_path_buf())
        .unwrap()
        .with_scanner(scanner.clone() as Arc<_>);
    let err = pool_svc
        .download_to_workspace(workspace_dir.path(), "demo", None, true)
        .expect_err("blocked overwrite must propagate scanner block");
    assert!(matches!(err, SkillError::ScanBlocked { .. }));

    let kept = workspace_dir.path().join("skills/demo/SKILL.md");
    let content = std::fs::read_to_string(&kept)
        .expect("a rejected overwrite must keep the previous workspace bundle");
    assert_eq!(content, SAMPLE_SKILL);
}
