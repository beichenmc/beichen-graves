use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct GravePos {
    pub world: String,
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// Persisted grave record (item stacks encoded as compact lowercase hex strings in YAML).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Grave {
    pub id: u64,
    pub owner_uuid: String,
    pub owner_name: String,
    pub pos: GravePos,
    pub original_block: String,
    /// Protocol-encoded non-empty ItemStack bytes, hex-encoded for compact YAML persistence.
    pub items_hex: Vec<String>,
    pub stored_xp_levels: i32,
    pub created_ms: i64,
    pub public_unlock_ms: Option<i64>,
    pub expires_ms: i64,
    #[serde(skip)]
    pub hologram_entity: Option<i32>,
}

impl Default for Grave {
    fn default() -> Self {
        Self {
            id: 0,
            owner_uuid: String::new(),
            owner_name: String::new(),
            pos: GravePos {
                world: "minecraft:overworld".to_string(),
                x: 0,
                y: 64,
                z: 0,
            },
            original_block: "minecraft:air".to_string(),
            items_hex: Vec::new(),
            stored_xp_levels: 0,
            created_ms: 0,
            public_unlock_ms: None,
            expires_ms: 0,
            hologram_entity: None,
        }
    }
}

impl Grave {
    pub fn decode_items(&self) -> Vec<Vec<u8>> {
        self.items_hex
            .iter()
            .filter_map(|h| hex_decode(h))
            .filter(|b| !b.is_empty())
            .collect()
    }

    pub fn set_items(&mut self, stacks: &[Vec<u8>]) {
        self.items_hex = stacks
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| hex_encode(s))
            .collect();
    }

    pub fn remaining_seconds(&self, now_ms: i64) -> u64 {
        let rem_ms = self.expires_ms.saturating_sub(now_ms).max(0) as u64;
        rem_ms.div_ceil(1000)
    }

    pub fn is_public_unlocked(&self, now_ms: i64) -> bool {
        self.public_unlock_ms
            .map(|t| now_ms >= t)
            .unwrap_or(false)
    }
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
