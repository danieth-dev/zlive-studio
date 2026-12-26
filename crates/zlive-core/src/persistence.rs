use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::model::StudioConfig;

pub fn config_dir() -> PathBuf {
    directories::ProjectDirs::from("com", "ZLive", "ZLive")
        .map(|dirs| dirs.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".zlive"))
}

pub fn config_path() -> PathBuf {
    config_dir().join("studio.json")
}

pub fn logs_dir() -> PathBuf {
    config_dir().join("logs")
}

pub fn log_file_path() -> PathBuf {
    logs_dir().join("zlive.log")
}

pub fn load_or_default(primary_display_device: &str, primary_display_label: &str) -> StudioConfig {
    let path = config_path();
    match load_from(&path) {
        Ok(cfg) if !cfg.scenes.is_empty() => cfg,
        _ => StudioConfig::default_studio(primary_display_device, primary_display_label),
    }
}

pub fn load_from(path: &Path) -> Result<StudioConfig> {
    let data = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let cfg: StudioConfig =
        serde_json::from_str(&data).with_context(|| format!("parsing {}", path.display()))?;
    Ok(cfg)
}

pub fn save_atomic(cfg: &StudioConfig) -> Result<PathBuf> {
    let path = config_path();
    save_atomic_to(&path, cfg)?;
    Ok(path)
}

pub fn save_atomic_to(path: &Path, cfg: &StudioConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating directory {}", parent.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(cfg).context("serializing studio config")?;

    {
        let mut file =
            fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        file.write_all(json.as_bytes())
            .with_context(|| format!("writing {}", tmp.display()))?;
        file.sync_all().with_context(|| format!("syncing {}", tmp.display()))?;
    }

    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)
        .with_context(|| format!("renaming {} to {}", tmp.display(), path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_roundtrip_preserves_config() {
        let dir = std::env::temp_dir().join(format!("zlive-core-test-{}", uuid::Uuid::new_v4()));
        let file = dir.join("studio.json");
        let cfg = StudioConfig::default_studio(r"\\.\DISPLAY1", "Monitor 1 (1920x1080)");

        save_atomic_to(&file, &cfg).expect("save atomic");
        let loaded = load_from(&file).expect("load back");
        assert_eq!(cfg, loaded);

        let _ = fs::remove_dir_all(dir);
    }
}
