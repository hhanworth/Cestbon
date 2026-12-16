//! Configuration loading kept outside the UI and domain crates.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use cestbon_domain::StreamingQuality;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(remote = "StreamingQuality", rename_all = "snake_case")]
enum StreamingQualitySerde {
    HighQuality,
    Lossless,
    HiResLossless,
}

/// Persistent desktop preferences.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct AppConfig {
    /// Optional music directory scanned by the library service.
    pub library_path: Option<PathBuf>,
    /// Optional Apple catalog storefront; absent values use the initial `cn` storefront.
    pub apple_storefront: Option<String>,
    /// Pinned CPAL PipeWire device ID, or none to follow system defaults.
    pub output_device: Option<String>,
    /// Preferred quality for the next online media preparation.
    #[serde(with = "StreamingQualitySerde")]
    pub streaming_quality: StreamingQuality,
    /// Whether animated UI transitions should be reduced.
    pub reduced_motion: bool,
    /// 关闭玻璃模糊并使用不透明表面，适用于低性能或高对比度场景。
    pub reduced_transparency: bool,
    /// Use the light desktop palette (the album sleeve keeps its own tint).
    pub light_theme: bool,
    /// Hide source-supplied translations without changing lyric timing.
    pub hide_translations: bool,
    /// Last ordinary page and its library browsing state.
    pub library_view: LibraryView,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            library_path: None,
            apple_storefront: None,
            output_device: None,
            streaming_quality: StreamingQuality::default(),
            reduced_motion: false,
            reduced_transparency: false,
            light_theme: true,
            hide_translations: false,
            library_view: LibraryView::default(),
        }
    }
}

/// Browsing state restored after the corresponding library models are available.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct LibraryView {
    pub page: String,
    pub query: String,
    pub facet_query: String,
    pub sort: i32,
    pub artist_filter: Option<String>,
    pub album_filter: Option<String>,
    pub artist_id: String,
    pub album_id: String,
    pub cloud_id: String,
    pub scroll_y: i32,
    pub secondary_scroll_y: i32,
}

impl Default for LibraryView {
    fn default() -> Self {
        Self {
            page: "home".into(),
            query: String::new(),
            facet_query: String::new(),
            sort: 0,
            artist_filter: None,
            album_filter: None,
            artist_id: String::new(),
            album_id: String::new(),
            cloud_id: String::new(),
            scroll_y: 0,
            secondary_scroll_y: 0,
        }
    }
}

impl AppConfig {
    /// Parses a configuration document without accessing the filesystem.
    pub fn from_toml(source: &str) -> Result<Self, ConfigError> {
        toml::from_str(source).map_err(ConfigError::Parse)
    }

    /// Loads a configuration file from a concrete path.
    pub fn load_from_path(path: &Path) -> Result<Self, ConfigError> {
        let source = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::from_toml(&source)
    }

    /// Resolves the user configuration path according to XDG conventions.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(directory) = std::env::var_os("XDG_CONFIG_HOME") {
            return Some(PathBuf::from(directory).join("cestbon/config.toml"));
        }
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join(".config/cestbon/config.toml"))
    }

    /// Resolves the user data directory according to XDG conventions.
    pub fn default_data_directory() -> Option<PathBuf> {
        if let Some(directory) = std::env::var_os("XDG_DATA_HOME") {
            return Some(PathBuf::from(directory).join("cestbon"));
        }
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join(".local/share/cestbon"))
    }

    /// Resolves the directory for restart state separately from the music database.
    pub fn default_state_directory() -> Option<PathBuf> {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
            })
            .map(|directory| directory.join("cestbon"))
    }

    /// 应用可重建资源的 XDG 缓存目录。
    pub fn default_cache_directory() -> Option<PathBuf> {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
            .map(|directory| directory.join("cestbon"))
    }

    /// Resolves the SQLite database path used for the local music library.
    pub fn default_database_path() -> Option<PathBuf> {
        Self::default_data_directory().map(|directory| directory.join("library.sqlite3"))
    }

    /// Loads the user configuration, treating an absent file as defaults.
    pub fn load_default() -> Result<Self, ConfigError> {
        let Some(path) = Self::default_path() else {
            return Ok(Self::default());
        };
        match Self::load_from_path(&path) {
            Ok(config) => Ok(config),
            Err(ConfigError::Read { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                Ok(Self::default())
            }
            Err(error) => Err(error),
        }
    }

    /// Writes this configuration to the user XDG configuration path.
    pub fn save_default(&self) -> Result<(), ConfigError> {
        let Some(path) = Self::default_path() else {
            return Err(ConfigError::Read {
                path: PathBuf::from("$XDG_CONFIG_HOME/cestbon/config.toml"),
                source: std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no XDG configuration directory is available",
                ),
            });
        };
        self.save_to_path(&path)
    }

    /// Writes this configuration to an explicit path.
    pub fn save_to_path(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::Read {
                path: parent.to_owned(),
                source,
            })?;
        }
        let text = toml::to_string_pretty(self).map_err(ConfigError::Serialize)?;
        fs::write(path, text).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })
    }
}

/// Error returned when configuration cannot be read or parsed.
#[derive(Debug)]
pub enum ConfigError {
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse(toml::de::Error),
    Serialize(toml::ser::Error),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => {
                write!(
                    formatter,
                    "could not read config {}: {source}",
                    path.display()
                )
            }
            Self::Parse(source) => write!(formatter, "could not parse config: {source}"),
            Self::Serialize(source) => write!(formatter, "could not serialize config: {source}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::Parse(source) => Some(source),
            Self::Serialize(source) => Some(source),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_optional_library_path() {
        let config = AppConfig::from_toml("library_path = '/music'").expect("valid config");
        assert_eq!(config.library_path, Some(PathBuf::from("/music")));
    }

    #[test]
    fn missing_optional_values_use_defaults() {
        let config = AppConfig::from_toml("").expect("empty config is valid");
        assert_eq!(config, AppConfig::default());
    }

    #[test]
    fn library_view_round_trips_stable_selection_and_scroll() {
        let config = AppConfig {
            library_view: LibraryView {
                page: "local-detail".into(),
                query: "夜".into(),
                facet_query: "现场".into(),
                sort: 2,
                artist_filter: Some("艺人".into()),
                album_filter: Some("专辑".into()),
                artist_id: "artist:艺人".into(),
                album_id: "album:cloud:l.ab123".into(),
                cloud_id: "apple-music:library-playlist:p.123".into(),
                scroll_y: -825,
                secondary_scroll_y: -120,
            },
            ..AppConfig::default()
        };
        let saved = toml::to_string(&config).unwrap();
        assert_eq!(AppConfig::from_toml(&saved).unwrap(), config);
    }

    #[test]
    fn removed_visualization_preference_does_not_break_existing_settings() {
        let config = AppConfig::from_toml(
            "visualization_enabled = true\noutput_device = 'pipewire:headphones'\nstreaming_quality = 'lossless'",
        )
        .unwrap();
        assert_eq!(config.output_device.as_deref(), Some("pipewire:headphones"));
        assert_eq!(config.streaming_quality, StreamingQuality::Lossless);
        let saved = toml::to_string(&config).unwrap();
        assert!(!saved.contains("visualization_enabled"));
        assert_eq!(AppConfig::from_toml(&saved).unwrap(), config);
    }

    #[test]
    fn streaming_quality_defaults_and_round_trips_all_choices() {
        assert_eq!(
            AppConfig::from_toml("").unwrap().streaming_quality,
            StreamingQuality::Lossless
        );
        for (name, quality) in [
            ("high_quality", StreamingQuality::HighQuality),
            ("lossless", StreamingQuality::Lossless),
            ("hi_res_lossless", StreamingQuality::HiResLossless),
        ] {
            let config = AppConfig::from_toml(&format!("streaming_quality = '{name}'")).unwrap();
            assert_eq!(config.streaming_quality, quality);
            let saved = toml::to_string(&config).unwrap();
            assert_eq!(AppConfig::from_toml(&saved).unwrap(), config);
        }
        assert!(AppConfig::from_toml("streaming_quality = 'unknown'").is_err());
    }

    #[test]
    fn malformed_config_is_reported() {
        let result = AppConfig::from_toml("library_path = [");
        assert!(matches!(result, Err(ConfigError::Parse(_))));
    }

    #[test]
    fn saves_and_reloads_an_explicit_config_path() {
        let path = std::env::temp_dir().join(format!(
            "cestbon-config-{}-{}.toml",
            std::process::id(),
            1_u64
        ));
        let config = AppConfig {
            library_path: Some(PathBuf::from("/music")),
            apple_storefront: Some("cn".to_owned()),
            output_device: Some("pipewire:example".into()),
            streaming_quality: StreamingQuality::HiResLossless,
            reduced_motion: true,
            reduced_transparency: true,
            light_theme: true,
            hide_translations: true,
            library_view: LibraryView::default(),
        };
        config.save_to_path(&path).expect("config saves");
        assert_eq!(
            AppConfig::load_from_path(&path).expect("config loads"),
            config
        );
        let _ = fs::remove_file(path);
    }
}
