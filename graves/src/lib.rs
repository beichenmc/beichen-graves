#![forbid(unsafe_code)]
//! `graves` — Independent Rust/WASM timed death graves plugin for BeichenMC.
//!
//! Features:
//! - Captures player inventory + armor + offhand + configurable XP fraction on `PlayerDeath`,
//!   cancelling raw item drops (`keep_drops = false`).
//! - Safe non-fluid/non-bedrock placement with void/lava fallback.
//! - Right-click chest GUI looting or left-click punch quick-loot.
//! - Owner-only lock with configurable public-unlock timer.
//! - `/graves` GUI + `/graves list|tp|compass|remove|reload`.
//! - Automatic expiry sweep with **zero idle tick overhead** when 0 graves exist:
//!   `PlayerInteract`, `BlockBreak`, `Explode`, and the sweep timer are all disabled/cancelled
//!   whenever `store.is_empty()`.

use std::collections::HashMap;
use std::sync::LazyLock;

use beichen_plugin_bindings::Guest;
use beichen_plugin_bindings::bindings;
use beichen_plugin_bindings::bindings::beichenmc::plugin::commands::{CommandSender, SenderKind};
use beichen_plugin_bindings::bindings::beichenmc::plugin::events::{
    self, Event, EventKind, GuiClickResult, InteractAction,
};
use beichen_plugin_bindings::bindings::beichenmc::plugin::types::{
    BlockPos, ChatTarget, GuiItem, Location, Priority, SpawnKind, Vec3,
};
use beichen_plugin_bindings::bindings::beichenmc::plugin::{
    clock, entity, gui, inventory, log, player, scheduler, server, storage, world,
};
use graves_core::config::GravesConfig;
use graves_core::model::{Grave, GravePos};
use graves_core::store::{
    GravesStore, compute_retained_xp, find_safe_grave_pos, format_duration,
};
use parking_lot::Mutex;

const CONFIG_FILE: &str = "config.yml";
const DATA_FILE: &str = "graves.yml";
const SWEEP_PERIOD_TICKS: u32 = 100; // 5 seconds (only active while >= 1 grave exists)

#[derive(Debug, Clone)]
enum OpenGui {
    LootGrave { grave_id: u64 },
    ListGraves { slot_to_grave: HashMap<i32, u64> },
}

#[derive(Debug, Default)]
struct Handlers {
    player_death: u32,
    player_respawn: u32,
    player_quit: u32,
    player_interact: u32,
    block_break: u32,
    explode: u32,
    gui_click: u32,
    menu_close: u32,
}

struct Runtime {
    config: GravesConfig,
    store: GravesStore,
    handlers: Handlers,
    open_guis: HashMap<String, OpenGui>,
    sweep_task: Option<u32>,
    last_save_ms: i64,
}

static RUNTIME: LazyLock<Mutex<Option<Runtime>>> = LazyLock::new(|| Mutex::new(None));

fn mm_json(mm: &str) -> String {
    beichen_plugin_fmt::minimessage_to_json(mm)
}

fn send_mm(target: &ChatTarget, mm: &str) {
    server::send_chat(target, &mm_json(mm));
}

fn sender_target(sender: &CommandSender) -> ChatTarget {
    match sender.kind {
        SenderKind::Player => match &sender.player {
            Some(uid) => ChatTarget::Player(uid.clone()),
            None => ChatTarget::Console,
        },
        SenderKind::Console => ChatTarget::Console,
    }
}

fn escape_mm(s: &str) -> String {
    s.replace('<', "\\<")
}

fn has_perm(sender: &CommandSender, node: &str) -> bool {
    if sender.kind == SenderKind::Console {
        return true;
    }
    let Some(uid) = sender.player.as_deref() else {
        return false;
    };
    player::has_permission(uid, &format!("graves.{node}"))
        || player::has_permission(uid, "graves.admin")
}

fn has_perm_uid(uid: &str, node: &str) -> bool {
    player::has_permission(uid, &format!("graves.{node}"))
        || player::has_permission(uid, "graves.admin")
}

fn give_tracking_compass(uid: &str, grave: &Grave) {
    let Some(mut stack) = inventory::make_item("minecraft:compass", 1) else {
        return;
    };
    stack = inventory::set_item_name(
        &stack,
        &mm_json(&format!(
            "<gold>Grave #{} Compass</gold>",
            grave.id
        )),
    );
    stack = inventory::set_item_lore(
        &stack,
        &[
            mm_json(&format!(
                "<gray>World:</gray> <white>{}</white>",
                escape_mm(&grave.pos.world)
            )),
            mm_json(&format!(
                "<gray>Coords:</gray> <yellow>{}, {}, {}</yellow>",
                grave.pos.x, grave.pos.y, grave.pos.z
            )),
        ],
    );
    inventory::add_item(uid, &stack);
}

fn spawn_grave_hologram(grave: &Grave) -> Option<i32> {
    let text = mm_json(&format!(
        "<gold>{}'s Grave</gold>\n<gray>Right-click to loot</gray>",
        escape_mm(&grave.owner_name)
    ));
    let pos = Vec3 {
        x: f64::from(grave.pos.x) + 0.5,
        y: f64::from(grave.pos.y) + 1.3,
        z: f64::from(grave.pos.z) + 0.5,
    };
    entity::spawn_text_display(&grave.pos.world, pos, &text, 0, 3)
}

fn cleanup_grave_world(grave: &Grave, drop_items: bool) {
    let bpos = BlockPos {
        x: grave.pos.x,
        y: grave.pos.y,
        z: grave.pos.z,
    };
    let restore = if grave.original_block.is_empty() {
        "minecraft:air"
    } else {
        &grave.original_block
    };
    let _ = world::set_block(&grave.pos.world, bpos, restore);
    if let Some(eid) = grave.hologram_entity {
        entity::remove(eid);
    }
    if drop_items {
        let drop_pos = Vec3 {
            x: f64::from(grave.pos.x) + 0.5,
            y: f64::from(grave.pos.y) + 0.5,
            z: f64::from(grave.pos.z) + 0.5,
        };
        for stack in grave.decode_items() {
            let _ = entity::spawn_in(
                &grave.pos.world,
                &SpawnKind::DroppedItem((drop_pos, stack)),
            );
        }
    }
}

impl Runtime {
    /// Performance gate: keep world listeners & sweep timer disabled whenever 0 graves exist.
    fn sync_dynamic_state(&mut self) {
        let has_graves = !self.store.is_empty();
        events::set_listening(EventKind::PlayerInteract, has_graves);
        events::set_listening(EventKind::BlockBreak, has_graves);
        events::set_listening(EventKind::Explode, has_graves);

        if has_graves && self.sweep_task.is_none() {
            self.sweep_task = Some(scheduler::run_task_timer(
                SWEEP_PERIOD_TICKS,
                SWEEP_PERIOD_TICKS,
            ));
        } else if !has_graves {
            if let Some(tid) = self.sweep_task.take() {
                scheduler::cancel_task(tid);
            }
        }

        let has_guis = !self.open_guis.is_empty();
        events::set_listening(EventKind::GuiClick, has_guis);
        events::set_listening(EventKind::MenuClose, has_guis);
    }

    fn save_if_dirty(&mut self, force: bool) {
        if !self.store.dirty && !force {
            return;
        }
        let yaml = self.store.save_yaml();
        let _ = storage::write_file(DATA_FILE, yaml.as_bytes());
        self.store.dirty = false;
        self.last_save_ms = clock::now_millis();
    }

    fn quick_loot_grave(&mut self, uid: &str, grave_id: u64) {
        let prefix = self.config.prefix.clone();
        let Some(grave) = self.store.grave(grave_id).cloned() else {
            return;
        };
        let items = grave.decode_items();
        let mut leftovers = Vec::new();
        for stack in items {
            if let Some(rem) = inventory::add_item_leftover(uid, &stack, false) {
                if !rem.is_empty() {
                    leftovers.push(rem);
                }
            }
        }
        if grave.stored_xp_levels > 0 {
            player::give_exp_levels(uid, grave.stored_xp_levels);
        }

        if leftovers.is_empty() {
            if let Some(removed) = self.store.remove_grave(grave_id) {
                cleanup_grave_world(&removed, false);
            }
            self.sync_dynamic_state();
            send_mm(
                &ChatTarget::Player(uid.to_string()),
                &format!("{prefix}<green>Looted grave <white>#{grave_id}</white> completely.</green>"),
            );
        } else {
            if let Some(g) = self.store.grave_mut(grave_id) {
                g.set_items(&leftovers);
                g.stored_xp_levels = 0;
            }
            send_mm(
                &ChatTarget::Player(uid.to_string()),
                &format!(
                    "{prefix}<yellow>Inventory full — <white>{}</white> stack(s) remain in grave #{grave_id}.</yellow>",
                    leftovers.len()
                ),
            );
        }
    }

    fn open_grave_loot_gui(&mut self, uid: &str, grave_id: u64) {
        let Some(grave) = self.store.grave_mut(grave_id) else {
            return;
        };
        if grave.stored_xp_levels > 0 {
            let xp = grave.stored_xp_levels;
            grave.stored_xp_levels = 0;
            player::give_exp_levels(uid, xp);
        }
        let items: Vec<GuiItem> = grave
            .decode_items()
            .into_iter()
            .take(54)
            .enumerate()
            .map(|(slot, stack)| GuiItem {
                slot: slot as i32,
                stack,
            })
            .collect();
        let title = mm_json(&format!(
            "<gold>{}'s Grave #{}</gold>",
            escape_mm(&grave.owner_name),
            grave.id
        ));
        self.open_guis
            .insert(uid.to_string(), OpenGui::LootGrave { grave_id });
        self.sync_dynamic_state();
        gui::open_free(uid, &title, 6, &items);
    }

    fn open_graves_list_gui(&mut self, uid: &str) {
        let now = clock::now_millis();
        let owned: Vec<Grave> = self
            .store
            .player_graves(uid)
            .into_iter()
            .cloned()
            .collect();
        let mut items = Vec::new();
        let mut slot_to_grave = HashMap::new();
        for (idx, g) in owned.into_iter().take(27).enumerate() {
            if let Some(mut stack) = inventory::make_item("minecraft:chest", 1) {
                let rem = format_duration(g.remaining_seconds(now));
                stack = inventory::set_item_name(
                    &stack,
                    &mm_json(&format!("<gold>Grave #{}</gold>", g.id)),
                );
                stack = inventory::set_item_lore(
                    &stack,
                    &[
                        mm_json(&format!(
                            "<gray>World:</gray> <white>{}</white>",
                            escape_mm(&g.pos.world)
                        )),
                        mm_json(&format!(
                            "<gray>Coords:</gray> <yellow>{}, {}, {}</yellow>",
                            g.pos.x, g.pos.y, g.pos.z
                        )),
                        mm_json(&format!(
                            "<gray>Items:</gray> <white>{}</white> <gray>| XP:</gray> <green>{}</green>",
                            g.items_hex.len(),
                            g.stored_xp_levels
                        )),
                        mm_json(&format!("<gray>Expires in:</gray> <yellow>{rem}</yellow>")),
                    ],
                );
                let slot = idx as i32;
                slot_to_grave.insert(slot, g.id);
                items.push(GuiItem { slot, stack });
            }
        }
        self.open_guis
            .insert(uid.to_string(), OpenGui::ListGraves { slot_to_grave });
        self.sync_dynamic_state();
        gui::open(uid, &mm_json("<gold><bold>Your Graves</bold></gold>"), 3, &items);
    }

    fn handle_command(&mut self, sender: &CommandSender, label: &str, args: &[String]) -> bool {
        if !matches!(label.to_ascii_lowercase().as_str(), "graves" | "grave") {
            return false;
        }
        let target = sender_target(sender);
        let prefix = self.config.prefix.clone();

        match args.first().map(|s| s.to_ascii_lowercase()).as_deref() {
            None | Some("gui") => {
                if sender.kind != SenderKind::Player {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /graves list|reload</yellow>"));
                    return true;
                }
                let uid = sender.player.as_deref().unwrap();
                if self.store.player_graves(uid).is_empty() {
                    send_mm(&target, &format!("{prefix}<gray>You have no active graves.</gray>"));
                    return true;
                }
                self.open_graves_list_gui(uid);
                true
            }
            Some("list") => {
                let now = clock::now_millis();
                let list: Vec<Grave> = if let Some(uid) = sender.player.as_deref() {
                    self.store.player_graves(uid).into_iter().cloned().collect()
                } else {
                    self.store.graves.values().cloned().collect()
                };
                if list.is_empty() {
                    send_mm(&target, &format!("{prefix}<gray>No active graves.</gray>"));
                    return true;
                }
                let mut lines = vec![format!("{prefix}<gold>Active Graves ({}):</gold>", list.len())];
                for g in list {
                    lines.push(format!(
                        "<gray>- #{}:</gray> <white>{}</white> ({}, {}, {}) <gray>| {} items | {} left</gray>",
                        g.id,
                        g.pos.world,
                        g.pos.x,
                        g.pos.y,
                        g.pos.z,
                        g.items_hex.len(),
                        format_duration(g.remaining_seconds(now))
                    ));
                }
                send_mm(&target, &lines.join("\n"));
                true
            }
            Some("tp") => {
                if !has_perm(sender, "tp") {
                    send_mm(&target, &format!("{prefix}<red>No permission (graves.tp).</red>"));
                    return true;
                }
                let Some(uid) = sender.player.as_deref() else {
                    return true;
                };
                let Some(id) = args.get(1).and_then(|s| s.parse::<u64>().ok()) else {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /graves tp <id></yellow>"));
                    return true;
                };
                let Some(g) = self.store.grave(id).cloned() else {
                    send_mm(&target, &format!("{prefix}<red>Grave #{id} not found.</red>"));
                    return true;
                };
                if g.owner_uuid != uid && !has_perm(sender, "admin") {
                    send_mm(&target, &format!("{prefix}<red>That grave does not belong to you.</red>"));
                    return true;
                }
                let loc = Location {
                    world: g.pos.world.clone(),
                    pos: Vec3 {
                        x: f64::from(g.pos.x) + 0.5,
                        y: f64::from(g.pos.y) + 1.0,
                        z: f64::from(g.pos.z) + 0.5,
                    },
                    yaw: 0.0,
                    pitch: 0.0,
                };
                player::teleport_in(uid, &loc);
                send_mm(
                    &target,
                    &format!("{prefix}<green>Teleported to grave <white>#{id}</white>.</green>"),
                );
                true
            }
            Some("compass") => {
                let Some(uid) = sender.player.as_deref() else {
                    return true;
                };
                let Some(latest) = self.store.player_graves(uid).first().copied().cloned() else {
                    send_mm(&target, &format!("{prefix}<gray>You have no active graves.</gray>"));
                    return true;
                };
                give_tracking_compass(uid, &latest);
                send_mm(
                    &target,
                    &format!(
                        "{prefix}<green>Compass updated for grave <white>#{}</white> ({}, {}, {}).</green>",
                        latest.id, latest.pos.x, latest.pos.y, latest.pos.z
                    ),
                );
                true
            }
            Some("remove") => {
                let Some(id) = args.get(1).and_then(|s| s.parse::<u64>().ok()) else {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /graves remove <id></yellow>"));
                    return true;
                };
                let Some(g) = self.store.grave(id).cloned() else {
                    send_mm(&target, &format!("{prefix}<red>Grave #{id} not found.</red>"));
                    return true;
                };
                let is_owner = sender.player.as_deref() == Some(g.owner_uuid.as_str());
                if !is_owner && !has_perm(sender, "admin") {
                    send_mm(&target, &format!("{prefix}<red>No permission.</red>"));
                    return true;
                }
                if let Some(removed) = self.store.remove_grave(id) {
                    cleanup_grave_world(&removed, false);
                    self.sync_dynamic_state();
                    send_mm(&target, &format!("{prefix}<yellow>Removed grave #{id}.</yellow>"));
                }
                true
            }
            Some("reload") => {
                if !has_perm(sender, "admin") {
                    send_mm(&target, &format!("{prefix}<red>No permission.</red>"));
                    return true;
                }
                self.config = load_config();
                send_mm(&target, &format!("{prefix}<green>Configuration reloaded.</green>"));
                true
            }
            _ => {
                send_mm(
                    &target,
                    &format!("{prefix}<yellow>Usage: /graves [gui|list|tp <id>|compass|remove <id>|reload]</yellow>"),
                );
                true
            }
        }
    }
}

fn load_config() -> GravesConfig {
    match storage::read_config(CONFIG_FILE) {
        Some(text) => GravesConfig::from_yaml(&text).unwrap_or_default(),
        None => {
            let cfg = GravesConfig::default();
            let _ = storage::write_file(CONFIG_FILE, cfg.to_yaml().as_bytes());
            cfg
        }
    }
}

fn load_store() -> GravesStore {
    let mut store = GravesStore::new();
    if let Some(bytes) = storage::read_file(DATA_FILE) {
        if let Ok(s) = std::str::from_utf8(&bytes) {
            let _ = store.load_yaml(s);
        }
    }
    store
}

struct GravesPlugin;

impl Guest for GravesPlugin {
    fn on_enable() {
        let config = load_config();
        let store = load_store();
        let handlers = Handlers {
            player_death: events::register(EventKind::PlayerDeath, Priority::High, false),
            player_respawn: events::register(EventKind::PlayerRespawn, Priority::Monitor, false),
            player_quit: events::register(EventKind::PlayerQuit, Priority::Monitor, false),
            player_interact: events::register(EventKind::PlayerInteract, Priority::Normal, true),
            block_break: events::register(EventKind::BlockBreak, Priority::Low, true),
            explode: events::register(EventKind::Explode, Priority::Low, true),
            gui_click: events::register(EventKind::GuiClick, Priority::Normal, false),
            menu_close: events::register(EventKind::MenuClose, Priority::Monitor, false),
        };
        let count = store.graves.len();
        let mut rt = Runtime {
            config,
            store,
            handlers,
            open_guis: HashMap::new(),
            sweep_task: None,
            last_save_ms: clock::now_millis(),
        };
        // Performance gate: mute world/GUI listeners & keep sweep timer off when 0 graves exist.
        rt.sync_dynamic_state();
        *RUNTIME.lock() = Some(rt);
        log::log(
            log::Level::Info,
            &format!("[graves] enabled ({count} active graves)"),
        );
    }

    fn on_disable() {
        if let Some(mut rt) = RUNTIME.lock().take() {
            if let Some(tid) = rt.sweep_task.take() {
                scheduler::cancel_task(tid);
            }
            rt.save_if_dirty(true);
        }
    }

    fn on_event(handler: u32, mut event: Event) -> Event {
        let mut guard = RUNTIME.lock();
        let Some(rt) = guard.as_mut() else {
            return event;
        };

        match &mut event {
            Event::PlayerDeath(ev) if handler == rt.handlers.player_death => {
                if !has_perm_uid(&ev.player, "use") {
                    return event;
                }
                let world_id = player::world_of(&ev.player)
                    .unwrap_or_else(|| "minecraft:overworld".to_string());
                if !rt.config.is_world_allowed(&world_id) {
                    return event;
                }
                let non_empty_drops: Vec<Vec<u8>> = ev
                    .drops
                    .iter()
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .collect();
                let cur_xp = player::xp_level(&ev.player);
                let retained_xp = compute_retained_xp(cur_xp, rt.config.xp_keep_fraction);
                if non_empty_drops.is_empty() && retained_xp == 0 {
                    return event;
                }

                // Suppress raw item drops now that a grave is capturing them.
                ev.keep_drops = false;

                let (min_y, max_y) = world::height_range(&world_id).unwrap_or((-64, 320));
                let ox = ev.pos.x.floor() as i32;
                let oy = ev.pos.y.floor() as i32;
                let oz = ev.pos.z.floor() as i32;

                let (gx, gy, gz, orig_block) = find_safe_grave_pos(
                    ox,
                    oy,
                    oz,
                    min_y,
                    max_y,
                    |x, y, z| {
                        rt.store.has_grave_at(&GravePos {
                            world: world_id.clone(),
                            x,
                            y,
                            z,
                        })
                    },
                    |x, y, z| world::get_block(&world_id, BlockPos { x, y, z }),
                );

                let owner_name = server::get_player_info(&ev.player)
                    .map(|i| i.name)
                    .unwrap_or_else(|| ev.player.clone());
                let pos = GravePos {
                    world: world_id.clone(),
                    x: gx,
                    y: gy,
                    z: gz,
                };
                let now = clock::now_millis();
                let (id, evicted) = rt.store.create_grave(
                    ev.player.clone(),
                    owner_name,
                    pos,
                    orig_block,
                    &non_empty_drops,
                    retained_xp,
                    now,
                    &rt.config,
                );
                if let Some(old) = evicted {
                    cleanup_grave_world(&old, rt.config.drop_items_on_expire);
                }

                let _ = world::set_block(
                    &world_id,
                    BlockPos {
                        x: gx,
                        y: gy,
                        z: gz,
                    },
                    &rt.config.grave_block,
                );
                if let Some(g) = rt.store.grave(id).cloned() {
                    if let Some(holo) = spawn_grave_hologram(&g) {
                        if let Some(gm) = rt.store.grave_mut(id) {
                            gm.hologram_entity = Some(holo);
                        }
                    }
                }
                rt.sync_dynamic_state();
                rt.save_if_dirty(false);

                send_mm(
                    &ChatTarget::Player(ev.player.clone()),
                    &format!(
                        "{}<gold>A grave <white>#{id}</white> was created at <yellow>{gx}, {gy}, {gz}</yellow> in <white>{world_id}</white> ({} items, expires in {}).</gold>",
                        rt.config.prefix,
                        non_empty_drops.len(),
                        format_duration(rt.config.grave_lifetime_seconds)
                    ),
                );
            }

            Event::PlayerRespawn(ev) if handler == rt.handlers.player_respawn => {
                if rt.config.give_compass {
                    if let Some(latest) = rt.store.player_graves(&ev.player).first().copied().cloned() {
                        give_tracking_compass(&ev.player, &latest);
                    }
                }
            }

            Event::PlayerQuit(ev) if handler == rt.handlers.player_quit => {
                if rt.open_guis.remove(&ev.player).is_some() {
                    rt.sync_dynamic_state();
                }
            }

            Event::PlayerInteract(ev) if handler == rt.handlers.player_interact => {
                let Some(pos) = ev.pos else {
                    return event;
                };
                let Some(world_id) = player::world_of(&ev.player) else {
                    return event;
                };
                let gpos = GravePos {
                    world: world_id,
                    x: pos.x,
                    y: pos.y,
                    z: pos.z,
                };
                let Some(grave) = rt.store.grave_at(&gpos).cloned() else {
                    return event;
                };
                ev.cancelled = true;

                let now = clock::now_millis();
                let bypass = has_perm_uid(&ev.player, "admin");
                if !rt.store.can_access(&grave, &ev.player, now, bypass) {
                    let rem_lock = grave
                        .public_unlock_ms
                        .map(|t| format_duration(t.saturating_sub(now).max(0) as u64 / 1000))
                        .unwrap_or_else(|| "never".to_string());
                    send_mm(
                        &ChatTarget::Player(ev.player.clone()),
                        &format!(
                            "{}<red>This grave belongs to <white>{}</white> (unlocks in {rem_lock}).</red>",
                            rt.config.prefix,
                            escape_mm(&grave.owner_name)
                        ),
                    );
                    return event;
                }

                match ev.action {
                    InteractAction::LeftClickBlock if rt.config.allow_quick_loot_punch => {
                        rt.quick_loot_grave(&ev.player, grave.id);
                    }
                    InteractAction::RightClickBlock => {
                        rt.open_grave_loot_gui(&ev.player, grave.id);
                    }
                    _ => {}
                }
            }

            Event::BlockBreak(ev) if handler == rt.handlers.block_break => {
                let Some(world_id) = player::world_of(&ev.player) else {
                    return event;
                };
                let gpos = GravePos {
                    world: world_id,
                    x: ev.pos.x,
                    y: ev.pos.y,
                    z: ev.pos.z,
                };
                if let Some(grave) = rt.store.grave_at(&gpos).cloned() {
                    ev.cancelled = true;
                    let now = clock::now_millis();
                    let bypass = has_perm_uid(&ev.player, "admin");
                    if rt.config.allow_quick_loot_punch
                        && rt.store.can_access(&grave, &ev.player, now, bypass)
                    {
                        rt.quick_loot_grave(&ev.player, grave.id);
                    }
                }
            }

            Event::Explode(ev) if handler == rt.handlers.explode => {
                ev.blocks.retain(|pos| {
                    !rt.store.graves.values().any(|g| {
                        g.pos.x == pos.x && g.pos.y == pos.y && g.pos.z == pos.z
                    })
                });
            }

            Event::GuiClick(ev) if handler == rt.handlers.gui_click => {
                match rt.open_guis.get(&ev.player).cloned() {
                    Some(OpenGui::LootGrave { .. }) => {
                        ev.result = GuiClickResult::Allow;
                    }
                    Some(OpenGui::ListGraves { slot_to_grave }) => {
                        ev.result = GuiClickResult::Cancel;
                        if let Some(&grave_id) = slot_to_grave.get(&ev.slot) {
                            if let Some(g) = rt.store.grave(grave_id).cloned() {
                                if has_perm_uid(&ev.player, "tp") {
                                    let loc = Location {
                                        world: g.pos.world.clone(),
                                        pos: Vec3 {
                                            x: f64::from(g.pos.x) + 0.5,
                                            y: f64::from(g.pos.y) + 1.0,
                                            z: f64::from(g.pos.z) + 0.5,
                                        },
                                        yaw: 0.0,
                                        pitch: 0.0,
                                    };
                                    player::teleport_in(&ev.player, &loc);
                                    ev.result = GuiClickResult::Close;
                                } else {
                                    send_mm(
                                        &ChatTarget::Player(ev.player.clone()),
                                        &format!(
                                            "{}<yellow>Grave #{}: <white>{}, {}, {}</white> in <white>{}</white>.</yellow>",
                                            rt.config.prefix, g.id, g.pos.x, g.pos.y, g.pos.z, g.pos.world
                                        ),
                                    );
                                }
                            }
                        }
                    }
                    None => {}
                }
            }

            Event::MenuClose(ev) if handler == rt.handlers.menu_close => {
                if let Some(open) = rt.open_guis.remove(&ev.player) {
                    if let OpenGui::LootGrave { grave_id } = open {
                        let remaining: Vec<Vec<u8>> = ev
                            .items
                            .iter()
                            .filter(|i| !i.stack.is_empty())
                            .map(|i| i.stack.clone())
                            .collect();
                        if remaining.is_empty() {
                            if let Some(removed) = rt.store.remove_grave(grave_id) {
                                cleanup_grave_world(&removed, false);
                            }
                        } else if let Some(g) = rt.store.grave_mut(grave_id) {
                            g.set_items(&remaining);
                        }
                    }
                    rt.sync_dynamic_state();
                }
            }

            _ => {}
        }

        event
    }

    fn on_command(sender: CommandSender, label: String, args: Vec<String>) -> bool {
        let mut guard = RUNTIME.lock();
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        rt.handle_command(&sender, &label, &args)
    }

    fn on_tab_complete(_sender: CommandSender, label: String, args: Vec<String>) -> Vec<String> {
        if !matches!(label.to_ascii_lowercase().as_str(), "graves" | "grave") {
            return Vec::new();
        }
        let pfx = args
            .last()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if args.len() <= 1 {
            return ["gui", "list", "tp", "compass", "remove", "reload"]
                .into_iter()
                .filter(|s| s.starts_with(&pfx))
                .map(str::to_string)
                .collect();
        }
        Vec::new()
    }

    fn on_task(task_id: u32) {
        let mut guard = RUNTIME.lock();
        let Some(rt) = guard.as_mut() else {
            return;
        };
        if rt.sweep_task != Some(task_id) {
            return;
        }
        let now = clock::now_millis();
        let expired = rt.store.drain_expired(now);
        let drop_on_expire = rt.config.drop_items_on_expire;
        let prefix = rt.config.prefix.clone();
        for g in expired {
            cleanup_grave_world(&g, drop_on_expire);
            if server::get_player_info(&g.owner_uuid).is_some() {
                send_mm(
                    &ChatTarget::Player(g.owner_uuid),
                    &format!("{prefix}<gray>Your grave #{} has expired.</gray>", g.id),
                );
            }
        }
        rt.sync_dynamic_state();
        let save_interval = i64::from(rt.config.autosave_seconds.max(5)) * 1000;
        if rt.store.dirty && now.saturating_sub(rt.last_save_ms) >= save_interval {
            rt.save_if_dirty(false);
        }
    }
}

bindings::export!(GravesPlugin with_types_in bindings);
