use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::config::GravesConfig;
use crate::model::{Grave, GravePos, hex_encode};

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct PersistedGraves {
    next_id: u64,
    graves: BTreeMap<u64, Grave>,
}

/// Pure-Rust store for active death graves with O(1) position lookup.
#[derive(Debug, Default)]
pub struct GravesStore {
    next_id: u64,
    pub graves: BTreeMap<u64, Grave>,
    pos_index: HashMap<GravePos, u64>,
    pub dirty: bool,
}

impl GravesStore {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.graves.is_empty()
    }

    pub fn load_yaml(&mut self, yaml: &str) -> Result<(), serde_yaml::Error> {
        let state: PersistedGraves = serde_yaml::from_str(yaml)?;
        self.next_id = state.next_id.max(
            state
                .graves
                .keys()
                .copied()
                .max()
                .unwrap_or(0)
                .saturating_add(1),
        );
        self.graves = state.graves;
        self.rebuild_index();
        self.dirty = false;
        Ok(())
    }

    pub fn save_yaml(&self) -> String {
        let state = PersistedGraves {
            next_id: self.next_id,
            graves: self.graves.clone(),
        };
        serde_yaml::to_string(&state).unwrap_or_default()
    }

    fn rebuild_index(&mut self) {
        self.pos_index.clear();
        for (&id, g) in &self.graves {
            self.pos_index.insert(g.pos.clone(), id);
        }
    }

    pub fn has_grave_at(&self, pos: &GravePos) -> bool {
        self.pos_index.contains_key(pos)
    }

    pub fn grave_at(&self, pos: &GravePos) -> Option<&Grave> {
        let id = self.pos_index.get(pos)?;
        self.graves.get(id)
    }

    pub fn grave(&self, id: u64) -> Option<&Grave> {
        self.graves.get(&id)
    }

    pub fn grave_mut(&mut self, id: u64) -> Option<&mut Grave> {
        self.dirty = true;
        self.graves.get_mut(&id)
    }

    pub fn player_graves(&self, owner_uuid: &str) -> Vec<&Grave> {
        let mut list: Vec<&Grave> = self
            .graves
            .values()
            .filter(|g| g.owner_uuid == owner_uuid)
            .collect();
        list.sort_by_key(|g| std::cmp::Reverse(g.created_ms));
        list
    }

    /// Create a grave and return `(new_grave_id, Option<evicted_oldest_grave>)`.
    #[allow(clippy::too_many_arguments)]
    pub fn create_grave(
        &mut self,
        owner_uuid: String,
        owner_name: String,
        pos: GravePos,
        original_block: String,
        items: &[Vec<u8>],
        stored_xp_levels: i32,
        now_ms: i64,
        cfg: &GravesConfig,
    ) -> (u64, Option<Grave>) {
        // Evict oldest grave if player exceeds max_graves_per_player.
        let mut evicted = None;
        if cfg.max_graves_per_player > 0 {
            let owned_ids: Vec<(i64, u64)> = self
                .graves
                .values()
                .filter(|g| g.owner_uuid == owner_uuid)
                .map(|g| (g.created_ms, g.id))
                .collect();
            if owned_ids.len() >= cfg.max_graves_per_player {
                if let Some(&(_, oldest_id)) = owned_ids.iter().min_by_key(|(ts, _)| *ts) {
                    evicted = self.remove_grave(oldest_id);
                }
            }
        }

        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let public_unlock_ms = if cfg.public_unlock_seconds > 0 {
            Some(now_ms.saturating_add((cfg.public_unlock_seconds as i64).saturating_mul(1000)))
        } else {
            None
        };
        let expires_ms =
            now_ms.saturating_add((cfg.grave_lifetime_seconds.max(10) as i64).saturating_mul(1000));
        let grave = Grave {
            id,
            owner_uuid,
            owner_name,
            pos: pos.clone(),
            original_block,
            items_hex: items
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| hex_encode(s))
                .collect(),
            stored_xp_levels: stored_xp_levels.max(0),
            created_ms: now_ms,
            public_unlock_ms,
            expires_ms,
            hologram_entity: None,
        };
        self.pos_index.insert(pos, id);
        self.graves.insert(id, grave);
        self.dirty = true;
        (id, evicted)
    }

    pub fn remove_grave(&mut self, id: u64) -> Option<Grave> {
        let g = self.graves.remove(&id)?;
        self.pos_index.remove(&g.pos);
        self.dirty = true;
        Some(g)
    }

    pub fn can_access(&self, grave: &Grave, actor_uuid: &str, now_ms: i64, bypass: bool) -> bool {
        bypass || grave.owner_uuid == actor_uuid || grave.is_public_unlocked(now_ms)
    }

    pub fn drain_expired(&mut self, now_ms: i64) -> Vec<Grave> {
        let expired_ids: Vec<u64> = self
            .graves
            .values()
            .filter(|g| now_ms >= g.expires_ms)
            .map(|g| g.id)
            .collect();
        let mut out = Vec::with_capacity(expired_ids.len());
        for id in expired_ids {
            if let Some(g) = self.remove_grave(id) {
                out.push(g);
            }
        }
        out
    }
}

/// Compute retained XP levels for a grave given current player levels and configured fraction.
pub fn compute_retained_xp(current_levels: i32, fraction: f64) -> i32 {
    if current_levels <= 0 || !fraction.is_finite() || fraction <= 0.0 {
        return 0;
    }
    let clamped = fraction.clamp(0.0, 1.0);
    (f64::from(current_levels) * clamped).floor() as i32
}

/// True if a block state can safely be replaced by a grave marker (air, snow, grass, ferns).
pub fn is_replaceable_for_grave(state: &str) -> bool {
    let base = state.split('[').next().unwrap_or(state);
    matches!(
        base,
        "minecraft:air"
            | "minecraft:cave_air"
            | "minecraft:void_air"
            | "minecraft:short_grass"
            | "minecraft:tall_grass"
            | "minecraft:fern"
            | "minecraft:large_fern"
            | "minecraft:snow"
            | "minecraft:dead_bush"
            | "minecraft:vine"
    )
}

/// True if a block state is a fluid or bedrock (unsafe for grave placement).
pub fn is_fluid_or_bedrock(state: &str) -> bool {
    let base = state.split('[').next().unwrap_or(state);
    matches!(
        base,
        "minecraft:water"
            | "minecraft:lava"
            | "minecraft:bedrock"
            | "minecraft:end_portal"
            | "minecraft:end_portal_frame"
            | "minecraft:nether_portal"
    )
}

/// Find the nearest safe `(x, y, z)` for a grave around `(origin_x, origin_y, origin_z)`
/// within world build height `[min_y, max_y)` using a caller-provided block lookup closure.
pub fn find_safe_grave_pos<F>(
    origin_x: i32,
    origin_y: i32,
    origin_z: i32,
    min_y: i32,
    max_y: i32,
    is_occupied: impl Fn(i32, i32, i32) -> bool,
    mut get_block: F,
) -> (i32, i32, i32, String)
where
    F: FnMut(i32, i32, i32) -> String,
{
    let safe_min_y = min_y + 2;
    let safe_max_y = (max_y - 2).max(safe_min_y);
    let clamped_y = origin_y.clamp(safe_min_y, safe_max_y);

    // Search expanding rings around (origin_x, clamped_y, origin_z).
    for r in 0..=4i32 {
        for dy in [0, 1, -1, 2, -2, 3] {
            let y = (clamped_y + dy).clamp(safe_min_y, safe_max_y);
            for dx in -r..=r {
                for dz in -r..=r {
                    if r > 0 && dx.abs() != r && dz.abs() != r {
                        continue;
                    }
                    let x = origin_x + dx;
                    let z = origin_z + dz;
                    if is_occupied(x, y, z) {
                        continue;
                    }
                    let state = get_block(x, y, z);
                    if !is_replaceable_for_grave(&state) || is_fluid_or_bedrock(&state) {
                        continue;
                    }
                    let below = get_block(x, y - 1, z);
                    if !is_fluid_or_bedrock(&below) {
                        return (x, y, z, state);
                    }
                }
            }
        }
    }

    // Void/lava fallback: place above lava/void at clamped_y.
    let fallback_y = clamped_y.max(safe_min_y + 1);
    let orig = get_block(origin_x, fallback_y, origin_z);
    (origin_x, fallback_y, origin_z, orig)
}

pub fn format_duration(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    if mins > 0 {
        format!("{mins}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grave_lifecycle_lock_and_expiry() {
        let mut cfg = GravesConfig::default();
        cfg.public_unlock_seconds = 60;
        cfg.grave_lifetime_seconds = 120;
        cfg.max_graves_per_player = 2;

        let mut store = GravesStore::new();
        assert!(store.is_empty());

        let pos = GravePos {
            world: "minecraft:overworld".into(),
            x: 10,
            y: 64,
            z: -5,
        };
        let items = vec![vec![1u8, 2, 3, 4], vec![0xab, 0xcd]];
        let (id1, evicted) = store.create_grave(
            "u1".into(),
            "Alice".into(),
            pos.clone(),
            "minecraft:air".into(),
            &items,
            7,
            10_000,
            &cfg,
        );
        assert!(evicted.is_none());
        assert!(!store.is_empty());

        let g = store.grave_at(&pos).unwrap();
        assert_eq!(g.id, id1);
        assert_eq!(g.decode_items(), items);
        assert!(store.can_access(g, "u1", 20_000, false));
        assert!(!store.can_access(g, "u2", 20_000, false));
        assert!(store.can_access(g, "u2", 20_000, true));
        // Publicly unlocked at 10_000 + 60_000 = 70_000
        assert!(store.can_access(g, "u2", 70_000, false));

        // Expiry at 10_000 + 120_000 = 130_000
        assert!(store.drain_expired(129_999).is_empty());
        let expired = store.drain_expired(130_000);
        assert_eq!(expired.len(), 1);
        assert!(store.is_empty());
    }

    #[test]
    fn max_graves_evicts_oldest() {
        let mut cfg = GravesConfig::default();
        cfg.max_graves_per_player = 1;
        let mut store = GravesStore::new();

        let p1 = GravePos { world: "w".into(), x: 1, y: 64, z: 1 };
        let p2 = GravePos { world: "w".into(), x: 2, y: 64, z: 2 };
        let (id1, _) = store.create_grave("u1".into(), "A".into(), p1, "minecraft:air".into(), &[vec![1]], 0, 1000, &cfg);
        let (_, evicted) = store.create_grave("u1".into(), "A".into(), p2, "minecraft:air".into(), &[vec![2]], 0, 2000, &cfg);
        assert_eq!(evicted.unwrap().id, id1);
        assert_eq!(store.graves.len(), 1);
    }

    #[test]
    fn safe_placement_avoids_lava_and_void() {
        let (x, y, z, _) = find_safe_grave_pos(
            0,
            -80,
            0,
            -64,
            320,
            |_, _, _| false,
            |x, y, z| {
                if x == 0 && z == 0 && y <= -60 {
                    "minecraft:lava".to_string()
                } else if y <= -63 {
                    "minecraft:bedrock".to_string()
                } else {
                    "minecraft:air".to_string()
                }
            },
        );
        assert!(y >= -62);
        assert!(x != 0 || z != 0 || y > -60);
    }

    #[test]
    fn yaml_roundtrip_and_xp_fraction() {
        let cfg = GravesConfig::default();
        let mut store = GravesStore::new();
        let pos = GravePos { world: "minecraft:overworld".into(), x: 5, y: 70, z: 9 };
        let (id, _) = store.create_grave("u1".into(), "Alice".into(), pos.clone(), "minecraft:air".into(), &[vec![0xde, 0xad]], 10, 5000, &cfg);
        let yaml = store.save_yaml();

        let mut loaded = GravesStore::new();
        loaded.load_yaml(&yaml).unwrap();
        let g = loaded.grave_at(&pos).unwrap();
        assert_eq!(g.id, id);
        assert_eq!(g.decode_items(), vec![vec![0xde, 0xad]]);
        assert_eq!(compute_retained_xp(15, 0.5), 7);
        assert_eq!(compute_retained_xp(15, 0.0), 0);
    }
}
