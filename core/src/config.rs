use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub struct GravesConfig {
    pub prefix: String,
    /// Total grave lifetime in seconds before automatic expiry.
    pub grave_lifetime_seconds: u64,
    /// Seconds after death before non-owners can loot the grave (0 = never unlocks publicly).
    pub public_unlock_seconds: u64,
    /// Fraction of player's XP levels stored in the grave (`0.0..=1.0`).
    pub xp_keep_fraction: f64,
    /// Maximum active graves per player (oldest expires when exceeded).
    pub max_graves_per_player: usize,
    /// Whether remaining items drop into the world on expiry (false = clean removal).
    pub drop_items_on_expire: bool,
    /// Block state used as the grave marker in the world.
    pub grave_block: String,
    /// Allow left-click / punch quick-looting for authorized players.
    pub allow_quick_loot_punch: bool,
    /// Give a tracking compass on respawn pointing to the player's latest grave.
    pub give_compass: bool,
    /// Worlds where graves may spawn (empty = all worlds).
    pub allowed_worlds: Vec<String>,
    pub autosave_seconds: u32,
}

impl Default for GravesConfig {
    fn default() -> Self {
        Self {
            prefix: "<gold>[Graves]</gold> ".to_string(),
            grave_lifetime_seconds: 900,
            public_unlock_seconds: 300,
            xp_keep_fraction: 0.5,
            max_graves_per_player: 5,
            drop_items_on_expire: false,
            grave_block: "minecraft:chest".to_string(),
            allow_quick_loot_punch: true,
            give_compass: true,
            allowed_worlds: vec![
                "minecraft:overworld".to_string(),
                "minecraft:the_nether".to_string(),
                "minecraft:the_end".to_string(),
            ],
            autosave_seconds: 30,
        }
    }
}

impl GravesConfig {
    pub fn from_yaml(text: &str) -> Result<Self, serde_yaml::Error> {
        serde_yaml::from_str(text)
    }

    pub fn to_yaml(&self) -> String {
        serde_yaml::to_string(self).unwrap_or_default()
    }

    pub fn is_world_allowed(&self, world: &str) -> bool {
        self.allowed_worlds.is_empty() || self.allowed_worlds.iter().any(|w| w == world)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrips_yaml() {
        let cfg = GravesConfig::default();
        let yaml = cfg.to_yaml();
        let parsed = GravesConfig::from_yaml(&yaml).expect("valid yaml");
        assert_eq!(cfg, parsed);
        assert!(parsed.is_world_allowed("minecraft:overworld"));
    }
}
