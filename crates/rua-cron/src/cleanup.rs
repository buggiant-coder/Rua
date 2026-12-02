use std::path::Path;
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Default)]
pub struct CleanupResult {
    pub files_removed: u64,
    pub bytes_freed: u64,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WorkspaceMaintenanceConfig {
    pub temp_max_age: Duration,
    pub lock_max_age: Duration,

    pub retention_days: Duration,
}

impl Default for WorkspaceMaintenanceConfig {
    fn default() -> Self {
        Self {
            temp_max_age: Duration::from_secs(24 * 3600),
            lock_max_age: Duration::from_secs(3600),
            retention_days: Duration::from_secs(5 * 24 * 3600),
        }
    }
}

pub async fn run_workspace_maintenance(
    workspace_dir: &Path,
    config: &WorkspaceMaintenanceConfig,
) -> CleanupResult {
    let mut result = CleanupResult::default();

    if !workspace_dir.exists() {
        tracing::debug!(path = %workspace_dir.display(), "Workspace directory does not exist, nothing to maintain");
        return result;
    }

    let now = SystemTime::now();
    cleanup_dir_recursive(workspace_dir, &now, config, &mut result).await;

    let rua_dirs: &[(&str, &str)] = &[
        ("tool_calls", "json"),
        ("tool_result", "txt"),
        ("dialog", "jsonl"),
    ];
    for (subdir, ext) in rua_dirs {
        let dir = workspace_dir.join(subdir);
        cleanup_rua_subdir(&dir, ext, &now, config.retention_days, &mut result).await;
    }

    tracing::info!(
        path = %workspace_dir.display(),
        removed = result.files_removed,
        bytes_freed = result.bytes_freed,
        errors = result.errors.len(),
        "Workspace maintenance complete"
    );

    result
}

async fn cleanup_rua_subdir(
    dir: &Path,
    extension: &str,
    now: &SystemTime,
    max_age: Duration,
    result: &mut CleanupResult,
) {
    if !dir.exists() {
        return;
    }

    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(e) => e,
        Err(e) => {
            result.errors.push(format!("{}: {e}", dir.display()));
            return;
        }
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();

        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext != extension {
            continue;
        }

        let metadata = match tokio::fs::metadata(&path).await {
            Ok(m) => m,
            Err(_) => continue,
        };

        if metadata.is_dir() {
            continue;
        }

        let modified = match metadata.modified() {
            Ok(t) => t,
            Err(_) => continue,
        };

        let age = now.duration_since(modified).unwrap_or(Duration::ZERO);

        if age > max_age {
            let size = metadata.len();
            if let Err(e) = tokio::fs::remove_file(&path).await {
                result.errors.push(format!("{}: {e}", path.display()));
            } else {
                result.files_removed += 1;
                result.bytes_freed += size;
                tracing::debug!(path = %path.display(), age_secs = age.as_secs(), "Removed expired rua file");
            }
        }
    }
}

fn cleanup_dir_recursive<'a>(
    dir: &'a Path,
    now: &'a SystemTime,
    config: &'a WorkspaceMaintenanceConfig,
    result: &'a mut CleanupResult,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    Box::pin(async move {
        let mut entries = match tokio::fs::read_dir(dir).await {
            Ok(e) => e,
            Err(e) => {
                result.errors.push(format!("{}: {e}", dir.display()));
                return;
            }
        };

        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();

            let metadata = match tokio::fs::metadata(&path).await {
                Ok(m) => m,
                Err(_) => continue,
            };

            if metadata.is_dir() {
                cleanup_dir_recursive(&path, now, config, result).await;
                continue;
            }

            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            let max_age = match ext {
                "tmp" | "temp" => config.temp_max_age,
                "lock" => config.lock_max_age,
                _ => continue,
            };

            let modified = match metadata.modified() {
                Ok(t) => t,
                Err(_) => continue,
            };

            let age = now.duration_since(modified).unwrap_or(Duration::ZERO);

            if age > max_age {
                let size = metadata.len();
                if let Err(e) = tokio::fs::remove_file(&path).await {
                    result.errors.push(format!("{}: {e}", path.display()));
                } else {
                    result.files_removed += 1;
                    result.bytes_freed += size;
                    tracing::debug!(path = %path.display(), ext = ext, age_secs = age.as_secs(), "Removed stale file");
                }
            }
        }
    })
}
