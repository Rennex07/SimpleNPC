//! Plugin configuration loaded from `config.yml`.

use crate::yaml::{self, Value};

pub const DEFAULT_CONFIG: &str = r#"# SimpleNPC configuration
# Radius in blocks for look-at-player NPCs when not overridden per NPC.
look_distance: 8.0
# Ticks between look-at-player updates (2 = 10 times/sec).
look_interval_ticks: 2
# Default cooldown in milliseconds between player interactions on the same NPC.
click_cooldown_ms: 500
# Whether to integrate with SimpleHolograms over IPC when it is installed.
use_simple_holograms: true
# Height offset above the NPC's feet for SimpleHolograms nametags.
hologram_height_offset: 2.35
# Pool of Mojang usernames used by `/npc edit skin set random pool`.
random_skins:
  - Notch
  - Jeb_
  - Dinnerbone
  - Alex
  - Steve
  - Grian
  - Mumbo
  - Technoblade
  - Dream
  - EthosLab
"#;

#[derive(Debug, Clone)]
pub struct Config {
    pub look_distance: f64,
    pub look_interval_ticks: u64,
    pub click_cooldown_ms: u64,
    pub use_simple_holograms: bool,
    pub hologram_height_offset: f64,
    pub random_skins: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            look_distance: 8.0,
            look_interval_ticks: 2,
            click_cooldown_ms: 500,
            use_simple_holograms: true,
            hologram_height_offset: 2.35,
            random_skins: vec![
                "Notch".to_string(),
                "Jeb_".to_string(),
                "Alex".to_string(),
                "Steve".to_string(),
                "Grian".to_string(),
                "Mumbo".to_string(),
            ],
        }
    }
}

impl Config {
    pub fn parse_checked(source: &str) -> Result<Self, String> {
        let mut cfg = Self::default();
        let doc = yaml::parse(source)?;
        if let Some(v) = doc
            .get("look_distance")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<f64>().ok())
            && v.is_finite()
            && v >= 0.0
        {
            cfg.look_distance = v;
        }
        if let Some(v) = doc
            .get("look_interval_ticks")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            && v >= 1
        {
            cfg.look_interval_ticks = v;
        }
        if let Some(v) = doc
            .get("click_cooldown_ms")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
        {
            cfg.click_cooldown_ms = v;
        }
        if let Some(v) = doc.get("use_simple_holograms").and_then(Value::as_str) {
            cfg.use_simple_holograms =
                matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1");
        }
        if let Some(v) = doc
            .get("hologram_height_offset")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<f64>().ok())
            && v.is_finite()
        {
            cfg.hologram_height_offset = v;
        }
        if let Some(Value::List(list)) = doc.get("random_skins") {
            let names: Vec<String> = list
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            if !names.is_empty() {
                cfg.random_skins = names;
            }
        }
        Ok(cfg)
    }

    pub fn parse(source: &str) -> Self {
        Self::parse_checked(source).unwrap_or_default()
    }
}
