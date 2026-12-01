use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Config {
    #[serde(default = "default_bloom")]
    pub bloom: BloomConfig,
    #[serde(default = "default_transparency")]
    pub transparency: TransparencyConfig,
    #[serde(default = "default_explosion")]
    pub explosion: ExplosionConfig,
    #[serde(default = "default_markdown")]
    pub markdown: MarkdownConfig,
    #[serde(default = "default_shell")]
    pub shell: ShellConfig,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct BloomConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_bloom_intensity")]
    pub intensity: f32,
    #[serde(default = "default_bloom_threshold")]
    pub threshold: f32,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct TransparencyConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_transparency_opacity")]
    pub opacity: f32,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ExplosionConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct MarkdownConfig {
    #[serde(default = "default_true")]
    pub auto_preview: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ShellConfig {
    #[serde(default = "default_true")]
    pub use_brush: bool,
    #[serde(default = "default_true")]
    pub tern_prompt: bool,
}

fn default_true() -> bool {
    true
}

fn default_bloom_intensity() -> f32 {
    0.25
}

fn default_bloom_threshold() -> f32 {
    0.45
}

fn default_transparency_opacity() -> f32 {
    0.96
}

fn default_bloom() -> BloomConfig {
    BloomConfig {
        enabled: false,
        intensity: default_bloom_intensity(),
        threshold: default_bloom_threshold(),
    }
}

fn default_transparency() -> TransparencyConfig {
    TransparencyConfig {
        enabled: false,
        opacity: default_transparency_opacity(),
    }
}

fn default_explosion() -> ExplosionConfig {
    ExplosionConfig { enabled: true }
}

fn default_markdown() -> MarkdownConfig {
    MarkdownConfig { auto_preview: true }
}

fn default_shell() -> ShellConfig {
    ShellConfig {
        use_brush: true,
        tern_prompt: true,
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bloom: default_bloom(),
            transparency: default_transparency(),
            explosion: default_explosion(),
            markdown: default_markdown(),
            shell: default_shell(),
        }
    }
}

impl Config {
    pub fn load() -> Self {
        if let Some(config_path) = Self::get_path() {
            if let Ok(content) = fs::read_to_string(&config_path)
                && let Ok(config) = toml::from_str(&content)
            {
                return config;
            }

            let default = Self::default();
            if let Some(parent) = config_path.parent()
                && fs::create_dir_all(parent).is_ok()
                && let Ok(serialized) = toml::to_string(&default)
            {
                let _ = fs::write(config_path, serialized);
            }
            return default;
        }

        Self::default()
    }

    pub fn save(&self) {
        let Some(path) = Self::get_path() else {
            return;
        };
        if let Some(parent) = path.parent()
            && fs::create_dir_all(parent).is_ok()
            && let Ok(serialized) = toml::to_string(self)
        {
            let _ = fs::write(path, serialized);
        }
    }

    pub fn config_dir() -> Option<PathBuf> {
        ProjectDirs::from("com", "milkshake-terminal", "milkshake-terminal")
            .map(|dirs| dirs.config_dir().to_path_buf())
    }

    fn get_path() -> Option<PathBuf> {
        Self::config_dir().map(|dir| dir.join("config.toml"))
    }
}
