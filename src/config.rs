use crate::app::BrowseLocation;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::Write};
use termune::Result;

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub fn_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub nas_address: String,
    pub username: String,
    pub english: bool,
    pub theme: usize,
    pub layout: usize,
    #[serde(default)]
    pub layout_version: u8,
    pub professional: bool,
    pub auto_login: bool,
    pub allow_lan_http: bool,
    pub volume: u16,
    pub audio_effect: usize,
    #[serde(default)]
    pub effect_version: Option<u8>,
    pub last_category: String,
    pub remember_location: bool,
    pub browse_locations: BTreeMap<String, BrowseLocation>,
    pub category_order: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub online_sources: Vec<crate::online::Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub online_source: Option<usize>,
    pub online_quality: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub online_backup: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub online_proxy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub online_proxy_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub online_cloud_server: Option<String>,
    pub start_online: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_discovery_feed: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub online_collections: Vec<crate::online::Collection>,
    pub online_storage: crate::online::storage::Storage,
    pub playback_mode: crate::queue::Mode,
    #[serde(skip)]
    pub path_override: Option<std::path::PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            fn_id: String::new(),
            nas_address: String::new(),
            username: String::new(),
            english: false,
            theme: 0,
            layout: 0,
            layout_version: 1,
            professional: true,
            auto_login: false,
            allow_lan_http: false,
            volume: 100,
            audio_effect: 0,
            effect_version: Some(3),
            last_category: "album".into(),
            remember_location: true,
            browse_locations: BTreeMap::new(),
            category_order: Vec::new(),
            online_sources: Vec::new(),
            online_source: None,
            online_quality: "flac24bit".into(),
            online_backup: None,
            online_proxy: None,
            online_proxy_enabled: None,
            online_cloud_server: None,
            start_online: false,
            last_discovery_feed: None,
            online_collections: Vec::new(),
            online_storage: crate::online::storage::Storage::default(),
            playback_mode: crate::queue::Mode::default(),
            path_override: None,
        }
    }
}

pub(crate) fn parse_online_proxy(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().any(char::is_whitespace) {
        return None;
    }
    let url = if value.contains("://") {
        url::Url::parse(value).ok()?
    } else {
        url::Url::parse(&format!("http://{value}")).ok()?
    };
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || url.port() == Some(0)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url.as_str().trim_end_matches('/').into())
}

impl Config {
    pub(crate) fn quality_index(&self) -> usize {
        let qualities = crate::online::QUALITIES;
        qualities
            .iter()
            .position(|q| *q == self.online_quality)
            .unwrap_or(qualities.len() - 1)
    }

    pub(crate) fn backup_source(&self) -> Option<&crate::online::Source> {
        let origin = self.online_backup.as_deref()?;
        let primary = self.online_sources.get(self.online_source?)?;
        self.online_sources
            .iter()
            .find(|s| s.origin == origin && s.origin != primary.origin)
    }

    pub(crate) fn online_proxy_address(&self) -> String {
        self.online_proxy
            .as_deref()
            .and_then(parse_online_proxy)
            .unwrap_or_else(|| "http://127.0.0.1:7890".into())
    }

    pub(crate) fn active_online_proxy(&self) -> Option<String> {
        self.online_proxy_enabled
            .unwrap_or(self.online_proxy.is_some())
            .then(|| self.online_proxy_address())
    }

    pub(crate) fn connection_target(&self) -> &str {
        if self.nas_address.is_empty() {
            &self.fn_id
        } else {
            &self.nas_address
        }
    }

    pub(crate) fn path() -> Result<std::path::PathBuf> {
        Ok(directories::ProjectDirs::from("", "", "termune")
            .ok_or("无法确定配置目录")?
            .config_dir()
            .join("config.toml"))
    }
    fn migrate_effects(&mut self) {
        if self.effect_version.is_none() {
            // v1 removed the old "headphone" preset at index 1.
            self.audio_effect = match self.audio_effect {
                1 | 6 => 5,
                index @ 2..=5 => index - 1,
                _ => 0,
            };
            self.effect_version = Some(1);
        }
        if self.effect_version == Some(1) {
            // Keep the old stage sound, now named Livehouse, and retire its short-room variant.
            self.audio_effect = match self.audio_effect {
                3 => 2,
                index @ 4..=7 => index - 1,
                index => index,
            };
            self.effect_version = Some(2);
        }
        if self.effect_version == Some(2) {
            // Both former spatial presets now select the renamed Space 3D preset.
            self.audio_effect = match self.audio_effect {
                5 => 4,
                6 => 5,
                index => index,
            };
            self.effect_version = Some(3);
        }
    }
    pub fn load() -> Result<Self> {
        let path = Self::path()?;
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(_) => return Err("读取 config.toml 失败".into()),
        };
        let mut config: Self = toml::from_str(&text).map_err(|_| "config.toml 格式错误")?;
        config.migrate_effects();
        config.audio_effect = crate::effects::Effect::from_index(config.audio_effect) as usize;
        config.theme %= 5;
        if config.layout_version == 0 {
            config.layout = match config.layout {
                0 | 1 => 0,
                n => n.saturating_sub(1).min(3),
            };
        }
        config.layout %= 4;
        config.layout_version = 1;
        Ok(config)
    }
    pub fn save(&self) -> Result<()> {
        let path = self
            .path_override
            .clone()
            .map(Ok)
            .unwrap_or_else(Self::path)?;
        let directory = path.parent().unwrap();
        std::fs::create_dir_all(directory).map_err(|_| "创建配置目录失败")?;
        let text = toml::to_string_pretty(self).map_err(|_| "配置编码失败")?;
        let mut staging =
            tempfile::NamedTempFile::new_in(directory).map_err(|_| "保存 config.toml 失败")?;
        staging
            .write_all(text.as_bytes())
            .map_err(|_| "保存 config.toml 失败")?;
        staging.persist(path).map_err(|_| "保存 config.toml 失败")?;
        Ok(())
    }
    pub fn text<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.english { en } else { zh }
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, parse_online_proxy};
    #[test]
    fn saved_proxy_addresses_from_older_configs_stay_enabled() {
        let config: Config = toml::from_str(r#"online_proxy = "127.0.0.1:8888""#).unwrap();
        assert_eq!(
            config.active_online_proxy().as_deref(),
            Some("http://127.0.0.1:8888")
        );
    }

    #[test]
    fn proxy_addresses_accept_domains_and_preserve_https() {
        for (input, expected) in [
            ("lx.example.com:18195", "http://lx.example.com:18195"),
            ("lx.example.com", "http://lx.example.com"),
            ("https://lx.example.com/", "https://lx.example.com"),
            ("[::1]:18195", "http://[::1]:18195"),
        ] {
            assert_eq!(parse_online_proxy(input).as_deref(), Some(expected));
        }
        for input in [
            "127.0.0.1:0",
            "https://lx.example.com/admin",
            "https://lx.example.com?admin=1",
            "https://me@lx.example.com",
            "socks5://lx.example.com:1080",
        ] {
            assert_eq!(parse_online_proxy(input), None);
        }
    }

    #[test]
    fn legacy_effect_indices_migrate_once() {
        let mut config: Config = toml::from_str("audio_effect = 6").unwrap();
        assert!(config.effect_version.is_none());
        config.migrate_effects();
        assert_eq!(config.audio_effect, 4);
        assert_eq!(config.effect_version, Some(3));
        config.migrate_effects();
        assert_eq!(config.audio_effect, 4);
    }

    #[test]
    fn saved_effect_indices_migrate_once() {
        for (version, indices) in [
            (1, [0, 1, 2, 2, 3, 4, 4, 5].as_slice()),
            (2, [0, 1, 2, 3, 4, 4, 5].as_slice()),
        ] {
            for (index, &expected) in indices.iter().enumerate() {
                let mut config: Config = toml::from_str(&format!(
                    "audio_effect = {index}\neffect_version = {version}"
                ))
                .unwrap();
                config.migrate_effects();
                assert_eq!(config.audio_effect, expected);
                assert_eq!(config.effect_version, Some(3));
                config.migrate_effects();
                assert_eq!(config.audio_effect, expected);
            }
        }
    }
}
