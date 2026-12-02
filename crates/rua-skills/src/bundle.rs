//! Single owner for committing a complete Skill bundle.
//!
//! A bundle is staged on the same filesystem as the target, scanned, then
//! published with a directory rename. Existing content is moved aside first and
//! restored if either the publish or the manifest write fails, so a rejected or
//! failed install never leaves a half-installed skill or loses the old one.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};
use tempfile::TempDir;

use crate::copy::copy_skill_dir_into;
use crate::error::SkillError;
use crate::install_meta::{write_install_meta, InstallMeta};
use crate::scanner_integration::{maybe_scan_skill, ScannerHandle};

/// Outcome of swapping a staged bundle into place.
pub(crate) enum PublishOutcome {
    Published(PublishedBundle),
    AlreadyExists,
}

/// A bundle staged beside the skills directory, ready to be scanned and published.
pub(crate) struct BundleCommit {
    stage_root: TempDir,
    stage_dir: PathBuf,
    skill_name: String,
    target_dir: PathBuf,
}

impl BundleCommit {
    pub(crate) fn begin(skills_root: &Path, skill_name: &str) -> Result<Self, SkillError> {
        std::fs::create_dir_all(skills_root)?;
        // Stage beside the skills directory, inside the workspace, so the final
        // rename stays on the same filesystem without exposing partial bundles
        // to catalog enumerations.
        let stage_parent = skills_root.parent().unwrap_or(skills_root);
        std::fs::create_dir_all(stage_parent)?;
        let stage_root = tempfile::Builder::new()
            .prefix(".rua_skill_stage_")
            .tempdir_in(stage_parent)?;
        let stage_dir = stage_root.path().join(skill_name);
        std::fs::create_dir_all(&stage_dir)?;
        Ok(Self {
            stage_root,
            stage_dir,
            skill_name: skill_name.to_string(),
            target_dir: skills_root.join(skill_name),
        })
    }

    pub(crate) fn write_skill_md(&self, content: &str) -> Result<(), SkillError> {
        write_skill_md(&self.stage_dir, content)
    }

    /// Write a nested tree under `subdir` (or the bundle root when `None`).
    pub(crate) fn write_value_tree(
        &self,
        subdir: Option<&str>,
        tree: &Map<String, Value>,
    ) -> Result<(), SkillError> {
        match subdir {
            Some(subdir) => write_value_tree(&self.stage_dir.join(subdir), tree),
            None => write_value_tree(&self.stage_dir, tree),
        }
    }

    pub(crate) fn write_install_meta(&self, meta: &InstallMeta) -> Result<(), SkillError> {
        write_install_meta(&self.stage_dir, meta)
    }

    /// Copy the full contents of an existing skill directory into the stage.
    pub(crate) fn copy_from(&self, source: &Path) -> Result<(), SkillError> {
        copy_skill_dir_into(source, &self.stage_dir)
    }

    pub(crate) fn scan(&self, scanner: Option<&Arc<dyn ScannerHandle>>) -> Result<(), SkillError> {
        maybe_scan_skill(scanner, &self.stage_dir, &self.skill_name)
    }

    /// Publish the staged bundle and coordinate the manifest write.
    ///
    /// `replace` allows an existing target directory to be swapped out.
    /// `retire` optionally moves another skill directory aside as part of the
    /// same transaction (rename). Returns `Ok(false)` when the target already
    /// exists and `replace` is false.
    pub(crate) fn commit<F>(
        self,
        replace: bool,
        retire: Option<&Path>,
        manifest: F,
    ) -> Result<bool, SkillError>
    where
        F: FnOnce(&Path) -> Result<(), SkillError>,
    {
        let published = match self.publish(replace, retire)? {
            PublishOutcome::AlreadyExists => return Ok(false),
            PublishOutcome::Published(published) => published,
        };
        let target_dir = published.target_dir().to_path_buf();
        if let Err(err) = manifest(&target_dir) {
            return Err(match published.rollback() {
                Ok(()) => err,
                Err(rollback) => SkillError::Consistency(format!(
                    "bundle commit failed ({err}) and rollback failed ({rollback})"
                )),
            });
        }
        published.finalize();
        Ok(true)
    }

    pub(crate) fn publish(
        self,
        replace: bool,
        retire: Option<&Path>,
    ) -> Result<PublishOutcome, SkillError> {
        let BundleCommit {
            stage_root,
            stage_dir,
            target_dir,
            ..
        } = self;
        let mut retired = Vec::new();
        if let Some(path) = retire {
            if path.exists() {
                let holding = stage_root.path().join("retired");
                if let Err(err) = std::fs::rename(path, &holding) {
                    return Err(err.into());
                }
                retired.push((path.to_path_buf(), holding));
            }
        }

        let backup = if target_dir.exists() {
            if !replace {
                if let Err(err) = restore_retired(&retired) {
                    return Err(preserve_stage(stage_root, err));
                }
                return Ok(PublishOutcome::AlreadyExists);
            }
            let backup = stage_root.path().join("previous");
            if let Err(err) = std::fs::rename(&target_dir, &backup) {
                return Err(match restore_retired(&retired) {
                    Ok(()) => err.into(),
                    Err(restore) => preserve_stage(
                        stage_root,
                        SkillError::Consistency(format!(
                            "publish failed ({err}) and restoring retired bundle failed ({restore})"
                        )),
                    ),
                });
            }
            Some(backup)
        } else {
            None
        };

        if let Err(err) = std::fs::rename(&stage_dir, &target_dir) {
            let restored = match backup.as_ref() {
                Some(backup) => std::fs::rename(backup, &target_dir).map_err(SkillError::from),
                None => Ok(()),
            }
            .and_then(|()| restore_retired(&retired));
            return Err(match restored {
                Ok(()) => err.into(),
                Err(restore) => preserve_stage(
                    stage_root,
                    SkillError::Consistency(format!(
                        "publish failed ({err}) and restoring previous bundle failed ({restore})"
                    )),
                ),
            });
        }

        Ok(PublishOutcome::Published(PublishedBundle {
            stage_root,
            target_dir,
            backup,
            retired,
        }))
    }
}

/// A published bundle kept inside its staging directory until finalized, so a
/// manifest failure can restore the previous directory contents.
pub(crate) struct PublishedBundle {
    stage_root: TempDir,
    target_dir: PathBuf,
    backup: Option<PathBuf>,
    retired: Vec<(PathBuf, PathBuf)>,
}

impl PublishedBundle {
    pub(crate) fn target_dir(&self) -> &Path {
        &self.target_dir
    }

    /// Keep the published bundle and discard the previous contents.
    pub(crate) fn finalize(self) {}

    /// Undo the publish: remove the new directory and restore the previous one
    /// (plus any retired source directory).
    pub(crate) fn rollback(self) -> Result<(), SkillError> {
        let PublishedBundle {
            stage_root,
            target_dir,
            backup,
            retired,
        } = self;
        let restore = (|| -> Result<(), SkillError> {
            if target_dir.exists() {
                let discard = stage_root.path().join("discard");
                std::fs::rename(&target_dir, &discard)?;
            }
            if let Some(backup) = backup.as_ref() {
                std::fs::rename(backup, &target_dir)?;
            }
            restore_retired(&retired)
        })();
        match restore {
            Ok(()) => Ok(()),
            Err(err) => Err(preserve_stage(stage_root, err)),
        }
    }
}

/// Keep the staging directory (and any directories moved into it) on an
/// unexpected failure instead of letting `TempDir` delete the only copy of the
/// previous bundle.
fn preserve_stage(stage_root: TempDir, err: SkillError) -> SkillError {
    let kept = stage_root.keep();
    tracing::error!(
        "skill bundle commit failed; previous contents preserved at {}: {err}",
        kept.display()
    );
    err
}

fn restore_retired(retired: &[(PathBuf, PathBuf)]) -> Result<(), SkillError> {
    for (original, holding) in retired {
        if holding.exists() {
            std::fs::rename(holding, original)?;
        }
    }
    Ok(())
}

pub(crate) fn write_skill_md(skill_dir: &Path, content: &str) -> Result<(), SkillError> {
    std::fs::create_dir_all(skill_dir)?;
    std::fs::write(skill_dir.join("SKILL.md"), content)?;
    Ok(())
}

pub(crate) fn write_value_tree(root: &Path, tree: &Map<String, Value>) -> Result<(), SkillError> {
    if tree.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(root)?;
    for (key, value) in tree {
        if key == "." || key == ".." || key.contains('/') || key.contains('\\') {
            continue;
        }
        let path = root.join(key);
        match value {
            Value::Object(child) => write_value_tree(&path, child)?,
            Value::String(body) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(path, body)?;
            }
            _ => {}
        }
    }
    Ok(())
}
