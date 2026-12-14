use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AtrophyConfig {
    pub ollama_url: String,
    pub model: String,
    pub timeout_seconds: u64,
    pub hotkey: String,
    pub max_context_files: usize,
    pub think: bool,
}

impl Default for AtrophyConfig {
    fn default() -> Self {
        Self {
            ollama_url: "http://127.0.0.1:11434".to_string(),
            model: "qwen2.5-coder:7b".to_string(),
            timeout_seconds: 60,
            hotkey: "Alt+a".to_string(),
            max_context_files: 40,
            think: false,
        }
    }
}

impl AtrophyConfig {
    pub fn user_config_path() -> Option<PathBuf> {
        env::var_os("USERPROFILE")
            .or_else(|| env::var_os("HOME"))
            .map(|h| PathBuf::from(h).join(".atrophy.json"))
    }

    pub fn load_file() -> Result<Self, String> {
        let Some(path) = Self::user_config_path() else {
            return Ok(Self::default());
        };
        Self::load_from_path(&path)
    }

    fn load_from_path(path: &Path) -> Result<Self, String> {
        let raw = match fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("Failed to read {}: {e}", path.display())),
        };

        let mut cfg = serde_json::from_str::<AtrophyConfig>(&raw)
            .map_err(|e| format!("Invalid config in {}: {e}", path.display()))?;

        if cfg.timeout_seconds == 0 {
            cfg.timeout_seconds = Self::default().timeout_seconds;
        }
        Ok(cfg)
    }

    fn apply_env_with<F>(&mut self, get_env: F)
    where
        F: Fn(&str) -> Option<String>,
    {
        if let Some(url) = get_env("ATROPHY_OLLAMA_URL") {
            let trimmed = url.trim();
            if !trimmed.is_empty() {
                self.ollama_url = trimmed.to_string();
            }
        }

        if let Some(model) = get_env("ATROPHY_MODEL") {
            let trimmed = model.trim();
            if !trimmed.is_empty() {
                self.model = trimmed.to_string();
            }
        }

        if let Some(think) = get_env("ATROPHY_THINK") {
            match think.trim().to_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => self.think = true,
                "0" | "false" | "no" | "off" => self.think = false,
                _ => {}
            }
        }
    }

    pub fn load() -> Self {
        let mut cfg = match Self::load_file() {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("  Warning: {err} (falling back to defaults)");
                Self::default()
            }
        };

        cfg.apply_env_with(|key| env::var(key).ok());
        cfg
    }

    pub fn save(&self) -> Result<PathBuf, String> {
        let path = Self::user_config_path()
            .ok_or_else(|| "Could not determine home directory.".to_string())?;
        self.save_to_path(&path)?;
        Ok(path)
    }

    fn save_to_path(&self, path: &Path) -> Result<(), String> {
        if self.timeout_seconds == 0 {
            return Err("timeout_seconds must be at least 1.".to_string());
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize config: {e}"))?;
        fs::write(path, json)
            .map_err(|e| format!("Failed to write {}: {e}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::AtrophyConfig;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_config_path(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "atrophy-test-{label}-{}-{nanos}.json",
            std::process::id()
        ))
    }

    #[test]
    fn missing_file_returns_defaults() {
        let path = temp_config_path("missing");
        let cfg = AtrophyConfig::load_from_path(&path).unwrap();
        assert_eq!(cfg, AtrophyConfig::default());
    }

    #[test]
    fn partial_json_preserves_defaults_for_omitted_fields() {
        let path = temp_config_path("partial");
        fs::write(&path, r#"{ "model": "qwen3.5:9b", "think": true }"#).unwrap();
        let cfg = AtrophyConfig::load_from_path(&path).unwrap();
        let _ = fs::remove_file(&path);

        assert_eq!(cfg.model, "qwen3.5:9b");
        assert!(cfg.think);
        assert_eq!(cfg.ollama_url, AtrophyConfig::default().ollama_url);
        assert_eq!(cfg.timeout_seconds, AtrophyConfig::default().timeout_seconds);
        assert_eq!(cfg.hotkey, AtrophyConfig::default().hotkey);
        assert_eq!(
            cfg.max_context_files,
            AtrophyConfig::default().max_context_files
        );
    }

    #[test]
    fn invalid_json_returns_error_instead_of_silent_default() {
        let path = temp_config_path("invalid");
        fs::write(&path, "{ invalid json").unwrap();
        let res = AtrophyConfig::load_from_path(&path);
        let _ = fs::remove_file(&path);

        assert!(res.is_err());
    }

    #[test]
    fn zero_timeout_in_file_falls_back_to_default_and_save_rejects_zero() {
        let path = temp_config_path("zero-timeout");
        fs::write(&path, r#"{ "timeoutSeconds": 0 }"#).unwrap();
        let cfg = AtrophyConfig::load_from_path(&path).unwrap();
        assert_eq!(cfg.timeout_seconds, AtrophyConfig::default().timeout_seconds);

        let bad = AtrophyConfig {
            timeout_seconds: 0,
            ..Default::default()
        };
        assert!(bad.save_to_path(&path).is_err());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn env_overrides_apply_without_mutating_file() {
        let mut cfg = AtrophyConfig::default();
        cfg.apply_env_with(|k| match k {
            "ATROPHY_MODEL" => Some("llama3.2:3b".to_string()),
            "ATROPHY_OLLAMA_URL" => Some(" http://localhost:11435 ".to_string()),
            "ATROPHY_THINK" => Some("true".to_string()),
            _ => None,
        });
        assert_eq!(cfg.model, "llama3.2:3b");
        assert_eq!(cfg.ollama_url, "http://localhost:11435");
        assert!(cfg.think);
    }
}
