//! Live NPC state, entity spawning, mob AI control, glow teams, look-at ticking,
//! equipment application/GUI tracking, and click action execution.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::data::{
    ActionKind, DEFAULT_PUSH_STRENGTH, EquipSlot, EquippedItem, Location, NpcData, SkinData,
};
use crate::{hologram, packet, store, text};
use pumpkin_plugin_api::common::{EntityPose, Hand, NamedColor};
use pumpkin_plugin_api::inventory_wit::Inventory;
use pumpkin_plugin_api::permission::PermissionLevel;
use pumpkin_plugin_api::scoreboard::{CollisionRule, NametagVisibility};
use pumpkin_plugin_api::text::TextComponent;
use pumpkin_plugin_api::uuid::Uuid;
use pumpkin_plugin_api::{
    Attribute, Entity, ItemStack, Player, Server, TeamSettingsBuilder, World,
};

/// Scoreboard tag on owned entities for crash-recovery cleanup.
const MARKER_TAG: &str = "simplenpc";

/// Maximum allowed position drift on any single axis before an NPC is snapped back.
pub const POSITION_DRIFT_LIMIT: f64 = 0.05;
/// Horizontal radius (in blocks) within which `push_back` NPCs repel players.
pub const PUSH_RADIUS_XZ: f64 = 0.85;
/// Vertical tolerance (in blocks) for `push_back` repulsion.
pub const PUSH_MAX_DY: f64 = 2.2;
/// Upward velocity component added when pushing a player back.
pub const PUSH_VELOCITY_Y: f64 = 0.12;
/// Minimum distance (in blocks) within which players receive NPC rotation packets.
pub const ROTATION_BROADCAST_MIN_DIST: f64 = 64.0;
/// Interval in ticks between coalesced background saves of dirty YAML files (~5s at 20 TPS).
pub const SAVE_FLUSH_INTERVAL_TICKS: u64 = 100;

/// Returns `true` if `current` has drifted more than [`POSITION_DRIFT_LIMIT`] blocks
/// from `anchor` on any axis (X, Y, or Z).
pub fn has_drifted(anchor: (f64, f64, f64), current: (f64, f64, f64)) -> bool {
    (current.0 - anchor.0).abs() > POSITION_DRIFT_LIMIT
        || (current.1 - anchor.1).abs() > POSITION_DRIFT_LIMIT
        || (current.2 - anchor.2).abs() > POSITION_DRIFT_LIMIT
}

/// Computes the repulsion velocity `(vx, vy, vz)` for a player at `player_pos` near an NPC at
/// `npc_pos`, or `None` if the player is outside the push zone.
pub fn push_back_velocity(
    npc_pos: (f64, f64, f64),
    player_pos: (f64, f64, f64),
    strength: f64,
) -> Option<(f64, f64, f64)> {
    let dx = player_pos.0 - npc_pos.0;
    let dy = player_pos.1 - npc_pos.1;
    let dz = player_pos.2 - npc_pos.2;
    if dy.abs() >= PUSH_MAX_DY {
        return None;
    }
    let dist_sq = dx * dx + dz * dz;
    if dist_sq > PUSH_RADIUS_XZ * PUSH_RADIUS_XZ {
        return None;
    }
    let (ux, uz) = if dist_sq == 0.0 {
        (1.0, 0.0)
    } else {
        let dist = dist_sq.sqrt();
        (dx / dist, dz / dist)
    };
    Some((ux * strength, PUSH_VELOCITY_Y, uz * strength))
}

/// Chunk coordinates `(chunk_x, chunk_z)` containing block position `(x, z)`.
pub fn chunk_coords(x: f64, z: f64) -> (i32, i32) {
    let bx = x.floor() as i64;
    let bz = z.floor() as i64;
    (bx.div_euclid(16) as i32, bz.div_euclid(16) as i32)
}

fn fnv1a_64(seed: u64, bytes: &[u8]) -> u64 {
    let mut hash = seed;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    // Finalizer mix (splitmix64-style)
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94D0_49BB_1331_11EB);
    hash ^ (hash >> 31)
}

/// Deterministic UUID for an NPC key so Pumpkin's chunk entity merge deduplicates by UUID
/// instead of accumulating duplicate NBT copies across unloads or restarts.
pub fn deterministic_npc_uuid(npc_key: &str) -> Uuid {
    let hi_raw = fnv1a_64(0xCBF2_9CE4_8422_2325, npc_key.as_bytes());
    let lo_raw = fnv1a_64(0x8422_2325_CBF2_9CE4, npc_key.as_bytes());
    // Stamp RFC 4122 version 4 and variant 10 bits.
    let high = (hi_raw & !0x0000_0000_0000_F000) | 0x0000_0000_0000_4000;
    let low = (lo_raw & !0xC000_0000_0000_0000) | 0x8000_0000_0000_0000;
    Uuid { high, low }
}

/// Reconciliation action for a single NPC against its chunk and live entity handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileAction {
    /// Leave current state untouched (either healthy live entity or unloaded with no handle).
    Keep,
    /// Chunk is no longer loaded; remove stale tracked handle so it won't linger as dead.
    DespawnUnloaded,
    /// Chunk is loaded and we have no valid live entity; spawn a fresh entity.
    Respawn,
}

/// Decides how to reconcile an NPC's tracked handle given chunk load state and handle liveness.
pub fn reconcile_decision(
    chunk_loaded: bool,
    has_handle: bool,
    entity_alive: bool,
) -> ReconcileAction {
    if !chunk_loaded {
        if has_handle {
            ReconcileAction::DespawnUnloaded
        } else {
            ReconcileAction::Keep
        }
    } else if has_handle && entity_alive {
        ReconcileAction::Keep
    } else {
        ReconcileAction::Respawn
    }
}

pub fn uuid_key(id: &Uuid) -> String {
    format!("{:016x}{:016x}", id.high, id.low)
}

fn uuid_hyphenated(id: &Uuid) -> String {
    let hi = id.high;
    let lo = id.low;
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        (hi >> 32) as u32,
        ((hi >> 16) & 0xFFFF) as u16,
        (hi & 0xFFFF) as u16,
        ((lo >> 48) & 0xFFFF) as u16,
        lo & 0xFFFF_FFFF_FFFF
    )
}

/// Delay in ticks after player join before sending mannequin metadata and virtual seat packets
/// so initial chunks and `CSpawnEntity` arrive on the client first.
const JOIN_METADATA_DELAY_TICKS: u64 = 20;

/// Shared mutable plugin state behind one lock (never held across `.await`).
pub struct State {
    pub config: Config,
    pub data_folder: PathBuf,
    pub npcs: BTreeMap<String, NpcData>,
    pub entities: BTreeMap<String, Entity>,
    /// Maps live entity ID -> lowercased NPC key.
    pub by_entity_id: BTreeMap<i32, String>,
    /// Maps NPC key -> entity UUID string (for scoreboard glow teams).
    pub team_entries: BTreeMap<String, String>,
    /// Cached Mojang skin lookups keyed by lowercased username.
    pub skin_cache: BTreeMap<String, SkinData>,
    /// Tracks which player_uuid -> npc_key already received the current entity_id's mannequin metadata.
    pub sent_metadata: BTreeMap<String, BTreeMap<String, i32>>,
    /// Remaining ticks to wait before sending mannequin metadata for a newly spawned NPC.
    pub metadata_due_tick: BTreeMap<String, u64>,
    /// Remaining ticks to wait before sending mannequin metadata/seats to a newly joined player.
    pub player_meta_delay: BTreeMap<String, u64>,
    /// Per-player_uuid -> npc_key last interaction time in milliseconds.
    pub cooldowns: BTreeMap<String, BTreeMap<String, u128>>,
    /// Active equipment GUIs keyed by player UUID string -> (npc_key, backing inventory).
    pub open_equip_guis: BTreeMap<String, (String, Inventory)>,
    /// Currently selected NPC key per sender (player UUID string or `"console"`).
    pub selected_npcs: BTreeMap<String, String>,
    /// Cached parsed glow gradients keyed by the raw `glow_color` specification.
    pub glow_gradient_cache: BTreeMap<String, Option<Vec<NamedColor>>>,
    /// Active virtual seat entity IDs for sitting mannequins keyed by lowercased NPC key.
    pub active_seats: BTreeMap<String, i32>,
    pub save_blocked: bool,
    pub dirty: bool,
    pub skin_cache_dirty: bool,
    pub has_holograms: bool,
    pub ticks_since_reconcile: u64,
    pub ticks_since_save: u64,
    pub glow_tick_acc: u64,
    pub glow_step: usize,
    pub rng_state: u64,
}

impl State {
    pub fn new(config: Config, data_folder: PathBuf) -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0x517C_C1B7_2722_0A95, |d| d.as_nanos() as u64);
        Self {
            config,
            data_folder,
            npcs: BTreeMap::new(),
            entities: BTreeMap::new(),
            by_entity_id: BTreeMap::new(),
            team_entries: BTreeMap::new(),
            skin_cache: BTreeMap::new(),
            sent_metadata: BTreeMap::new(),
            metadata_due_tick: BTreeMap::new(),
            player_meta_delay: BTreeMap::new(),
            cooldowns: BTreeMap::new(),
            open_equip_guis: BTreeMap::new(),
            selected_npcs: BTreeMap::new(),
            glow_gradient_cache: BTreeMap::new(),
            active_seats: BTreeMap::new(),
            save_blocked: false,
            dirty: false,
            skin_cache_dirty: false,
            has_holograms: false,
            ticks_since_reconcile: 0,
            ticks_since_save: 0,
            glow_tick_acc: 0,
            glow_step: 0,
            rng_state: seed.max(1),
        }
    }

    pub fn prune_player(&mut self, player_uuid: &str) {
        self.sent_metadata.remove(player_uuid);
        self.player_meta_delay.remove(player_uuid);
        self.cooldowns.remove(player_uuid);
        self.selected_npcs.remove(player_uuid);
        self.open_equip_guis.remove(player_uuid);
    }

    pub fn remove_npc_metadata_cache(&mut self, npc_key: &str) {
        for map in self.sent_metadata.values_mut() {
            map.remove(npc_key);
        }
    }

    pub fn remove_npc_cooldowns(&mut self, npc_key: &str) {
        for map in self.cooldowns.values_mut() {
            map.remove(npc_key);
        }
    }

    pub fn cached_glow_gradient(&mut self, spec: &str) -> Option<&[NamedColor]> {
        if !self.glow_gradient_cache.contains_key(spec) {
            let parsed = crate::data::parse_glow_gradient(spec);
            self.glow_gradient_cache.insert(spec.to_string(), parsed);
        }
        self.glow_gradient_cache
            .get(spec)
            .and_then(Option::as_deref)
    }

    /// Returns `(flush_npcs, flush_skins)` when debounced dirty saves are due to flush.
    pub fn should_flush_dirty(&mut self, tick_step: u64) -> (bool, bool) {
        if !self.dirty && !self.skin_cache_dirty {
            self.ticks_since_save = 0;
            return (false, false);
        }
        self.ticks_since_save += tick_step;
        if self.ticks_since_save >= SAVE_FLUSH_INTERVAL_TICKS {
            self.ticks_since_save = 0;
            (self.dirty, self.skin_cache_dirty)
        } else {
            (false, false)
        }
    }

    pub fn key(id: &str) -> String {
        id.to_ascii_lowercase()
    }

    pub fn get(&self, id: &str) -> Option<&NpcData> {
        self.npcs.get(&Self::key(id))
    }

    /// Resolves an NPC by exact ID (case-insensitive) first, falling back to stripped display name.
    pub fn find_npc(&self, query: &str) -> Option<&NpcData> {
        if let Some(npc) = self.get(query) {
            return Some(npc);
        }
        let target = query.trim().to_ascii_lowercase();
        if target.is_empty() {
            return None;
        }
        self.npcs.values().find(|npc| {
            npc.display_name.as_deref().is_some_and(|raw| {
                let plain: String = text::parse_spans(raw).into_iter().map(|s| s.text).collect();
                plain.trim().to_ascii_lowercase() == target
            })
        })
    }

    /// Auto-generates a unique, valid NPC ID from a display name (e.g. `&6Shop Keeper` -> `shop_keeper`).
    pub fn generate_npc_id(&self, display_name: &str) -> String {
        let plain: String = text::parse_spans(display_name)
            .into_iter()
            .map(|s| s.text)
            .collect();
        let mut slug = String::new();
        let mut prev_sep = false;
        for ch in plain.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
                prev_sep = false;
            } else if matches!(ch, '_' | '-' | '.') && !slug.is_empty() && !prev_sep {
                slug.push(ch);
                prev_sep = true;
            } else if ch.is_whitespace() && !slug.is_empty() && !prev_sep {
                slug.push('_');
                prev_sep = true;
            }
            if slug.len() >= 24 {
                break;
            }
        }
        let base = slug.trim_matches(|c| matches!(c, '_' | '-' | '.'));
        let base = if base.is_empty() { "npc" } else { base };
        if !self.npcs.contains_key(base) {
            return base.to_string();
        }
        for n in 2..=9999u32 {
            let candidate = format!("{base}_{n}");
            if !self.npcs.contains_key(&candidate) {
                return candidate;
            }
        }
        format!("npc_{:x}", self.rng_state & 0xFFFF_FFFF)
    }

    pub fn select_npc(&mut self, sender_key: String, npc_id: &str) {
        self.selected_npcs.insert(sender_key, Self::key(npc_id));
    }

    pub fn selected_npc(&self, sender_key: &str) -> Option<&NpcData> {
        let key = self.selected_npcs.get(sender_key)?;
        self.npcs.get(key)
    }

    pub fn clear_selection_for_npc(&mut self, npc_key: &str) {
        self.selected_npcs.retain(|_, selected| selected != npc_key);
    }

    pub fn npcs_file(&self) -> PathBuf {
        self.data_folder.join(store::NPCS_FILE)
    }

    pub fn skin_cache_file(&self) -> PathBuf {
        self.data_folder.join(store::SKIN_CACHE_FILE)
    }

    pub fn next_random_u64(&mut self) -> u64 {
        // xorshift64
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x
    }

    pub fn next_random_index(&mut self, len: usize) -> usize {
        if len <= 1 {
            return 0;
        }
        (self.next_random_u64() as usize) % len
    }
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

pub fn init(config: Config, data_folder: PathBuf) {
    let skin_cache = store::load_skin_cache(&data_folder.join(store::SKIN_CACHE_FILE));
    let mut state = State::new(config, data_folder);
    state.skin_cache = skin_cache;
    let _ = STATE.set(Mutex::new(state));
}

pub fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let cell = STATE.get_or_init(|| Mutex::new(State::new(Config::default(), PathBuf::from("."))));
    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
}

/// Removes all per-player tracking state when a player disconnects.
pub fn prune_player(player_uuid: &str) {
    with_state(|s| s.prune_player(player_uuid));
}

pub fn load_config(data_folder: &Path) -> Config {
    let path = data_folder.join("config.yml");
    if !path.exists() {
        let _ = std::fs::create_dir_all(data_folder);
        if let Err(err) = std::fs::write(&path, crate::config::DEFAULT_CONFIG) {
            tracing::warn!("Could not write {}: {err}", path.display());
        }
        return Config::parse(crate::config::DEFAULT_CONFIG);
    }
    match std::fs::read_to_string(&path) {
        Ok(source) => match Config::parse_checked(&source) {
            Ok(cfg) => cfg,
            Err(err) => {
                tracing::warn!("Could not parse {}: {err}; using defaults", path.display());
                Config::default()
            }
        },
        Err(err) => {
            tracing::warn!("Could not read {}: {err}; using defaults", path.display());
            Config::default()
        }
    }
}

/// Attempts to reload `config.yml`, returning `Err` instead of resetting to defaults on error.
pub fn try_reload_config(data_folder: &Path) -> Result<Config, String> {
    let path = data_folder.join("config.yml");
    if !path.exists() {
        return Ok(load_config(data_folder));
    }
    let source = std::fs::read_to_string(&path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    Config::parse_checked(&source).map_err(|e| format!("Could not parse {}: {e}", path.display()))
}

fn resolve_world_from_list<'a>(
    worlds: &'a [World],
    world_name: &str,
    dimension: Option<&str>,
) -> Option<&'a World> {
    match dimension {
        Some(dim) => worlds
            .iter()
            .find(|w| w.get_id() == world_name && w.get_dimension() == dim),
        None => worlds.iter().find(|w| w.get_id() == world_name),
    }
}

pub fn resolve_world(server: &Server, loc: &Location) -> Option<World> {
    match &loc.dimension {
        Some(dim) => server
            .get_all_worlds()
            .into_iter()
            .find(|w| w.get_id() == loc.world && w.get_dimension() == *dim),
        None => server.get_world_by_name(&loc.world),
    }
}

fn team_name_for(npc_key: &str) -> String {
    let mut name = format!("snpc_{npc_key}");
    name.truncate(16);
    name
}

fn sync_glow_team(world: &World, npc: &NpcData, entity: &Entity) {
    let scoreboard = world.get_scoreboard();
    let key = State::key(&npc.id);
    let team_name = team_name_for(&key);
    let entry = uuid_hyphenated(&entity.get_uuid());

    // Clean up any previous entry/team
    if let Some(prev_entry) = with_state(|s| s.team_entries.remove(&key)) {
        scoreboard.remove_player_from_team(&team_name, &prev_entry);
    }

    if npc.glowing {
        let step = with_state(|s| s.glow_step);
        let color = npc.parsed_glow_color_at(step);
        let settings = TeamSettingsBuilder::new()
            .display_name(TextComponent::text(&npc.id))
            .color(color)
            .collision_rule(CollisionRule::Never)
            .nametag_visibility(NametagVisibility::Always)
            .build();
        if scoreboard.get_team(&team_name).is_some() {
            scoreboard.update_team(&team_name, settings);
        } else {
            scoreboard.create_team(&team_name, settings);
        }
        scoreboard.add_player_to_team(&team_name, &entry);
        with_state(|s| s.team_entries.insert(key, entry));
    } else if scoreboard.get_team(&team_name).is_some() {
        scoreboard.remove_team(&team_name);
    }
}

fn remove_glow_team(server: &Server, npc_key: &str) {
    let team_name = team_name_for(npc_key);
    let prev_entry = with_state(|s| s.team_entries.remove(npc_key));
    for world in server.get_all_worlds() {
        let scoreboard = world.get_scoreboard();
        if let Some(ref entry) = prev_entry {
            scoreboard.remove_player_from_team(&team_name, entry);
        }
        if scoreboard.get_team(&team_name).is_some() {
            scoreboard.remove_team(&team_name);
        }
    }
}

/// Removes entities carrying the SimpleNPC marker tag that are not tracked as live NPCs.
/// Catches leftover entities loaded from disk after a crash or unclean shutdown.
pub fn sweep_tagged_entities(server: &Server) -> usize {
    let mut removed = 0;
    for world in server.get_all_worlds() {
        for entity in world.get_entities() {
            if entity.has_scoreboard_tag(MARKER_TAG) {
                let id = entity.get_id() as i32;
                let tracked = with_state(|s| s.by_entity_id.contains_key(&id));
                if !tracked {
                    entity.remove();
                    removed += 1;
                }
            }
        }
    }
    removed
}

fn format_marker_name(npc: &NpcData) -> String {
    npc.display_name.clone().unwrap_or_else(|| npc.id.clone())
}

/// Applies non-packet properties (pose, glow, equipment, name, AI freeze) to an entity.
pub async fn apply_entity_properties(world: &World, npc: &NpcData, entity: &Entity) {
    let _ = entity.add_scoreboard_tag(MARKER_TAG);
    entity.set_invulnerable(true);
    entity.set_silent(npc.silent);
    entity.set_has_gravity(false);
    entity.set_glowing(npc.glowing);
    entity.set_pose(npc.parsed_pose()).await;
    entity.set_rotation(npc.location.yaw, npc.location.pitch);

    // If SimpleHolograms is active and multi-line text is set, hide the built-in single-line name.
    let use_holo =
        with_state(|s| s.has_holograms && s.config.use_simple_holograms) && !npc.lines.is_empty();
    if use_holo || !npc.show_name {
        entity.clear_custom_name();
        entity.set_custom_name_visible(false);
    } else {
        let label = npc
            .lines
            .first()
            .cloned()
            .unwrap_or_else(|| format_marker_name(npc));
        entity.set_custom_name(text::format(&label));
        entity.set_custom_name_visible(true);
    }

    if let Some(mob) = entity.as_mob() {
        mob.clear_ai_goals().await;
        mob.set_ai_disabled(true);
    }

    if let Some(living) = entity.as_living() {
        living.set_attribute_base(Attribute::Scale, npc.effective_scale());
        living.clear_equipment();
        for (slot_name, eq) in &npc.equipment {
            if let Some(slot) = EquipSlot::parse(slot_name) {
                let stack = ItemStack::new(&eq.item_id, eq.count.max(1));
                living.set_equipment(slot.to_wit(), Some(stack)).await;
            }
        }
    }

    sync_glow_team(world, npc, entity);
}

#[derive(Debug, Clone, Copy)]
struct VirtualSeat {
    entity_id: i32,
    entity_uuid: Uuid,
    pos: (f64, f64, f64),
    yaw: f32,
    pitch: f32,
}

fn virtual_seat_for(npc_key: &str, npc: &NpcData) -> Option<VirtualSeat> {
    if !npc.is_mannequin() || npc.parsed_pose() != EntityPose::Sitting {
        return None;
    }
    Some(VirtualSeat {
        entity_id: packet::seat_entity_id(npc_key),
        entity_uuid: packet::seat_entity_uuid(npc_key),
        pos: npc.location.position(),
        yaw: npc.location.yaw,
        pitch: npc.location.pitch,
    })
}

async fn broadcast_remove_seat(server: &Server, seat_id: i32) {
    for player in server.get_all_players() {
        packet::send_remove_virtual_seat(&player, seat_id).await;
    }
}

/// Sends pre-encoded mannequin metadata and optional virtual seat mount packets to one player.
async fn send_encoded_npc_packets_to_player(
    player: &Player,
    entity_id: i32,
    metadata: Option<Vec<u8>>,
    seat: Option<VirtualSeat>,
) {
    if let Some(bytes) = metadata {
        packet::send_encoded_mannequin_metadata(player, entity_id, bytes).await;
    }
    if let Some(s) = seat {
        packet::send_virtual_seat(
            player,
            s.entity_id,
            s.entity_uuid,
            entity_id,
            s.pos,
            s.yaw,
            s.pitch,
        )
        .await;
    }
}

/// Sends client-side NPC packets (mannequin metadata + optional virtual seat) to one player.
pub async fn send_mannequin_packets_to_player(player: &Player, npc: &NpcData, entity_id: i32) {
    let key = State::key(&npc.id);
    let metadata = if npc.is_mannequin() {
        // Always hide vanilla's default "NPC" subtitle so SimpleNPC owns the nameplate/hologram.
        Some(packet::encode_mannequin_metadata(
            &npc.skin,
            npc.skin_layers,
            npc.left_hand,
            true,
            true,
        ))
    } else {
        None
    };
    let seat = virtual_seat_for(&key, npc);
    send_encoded_npc_packets_to_player(player, entity_id, metadata, seat).await;
}

/// Broadcasts mannequin metadata and optional virtual seat packets to all online Java players
/// in the same world, encoding the metadata bytes once per NPC.
pub async fn broadcast_mannequin_metadata(server: &Server, npc: &NpcData, entity_id: i32) {
    let key = State::key(&npc.id);
    let is_mannequin = npc.is_mannequin();
    let seat = virtual_seat_for(&key, npc);
    if !is_mannequin && seat.is_none() {
        return;
    }
    let targets: Vec<Player> = server
        .get_all_players()
        .into_iter()
        .filter(|player| {
            let pworld = player.get_world();
            pworld.get_id() == npc.location.world
                && npc
                    .location
                    .dimension
                    .as_deref()
                    .is_none_or(|d| pworld.get_dimension() == d)
        })
        .collect();
    if targets.is_empty() {
        return;
    }
    let mut metadata = if is_mannequin {
        Some(packet::encode_mannequin_metadata(
            &npc.skin,
            npc.skin_layers,
            npc.left_hand,
            true,
            true,
        ))
    } else {
        None
    };
    let last_idx = targets.len() - 1;
    for (idx, player) in targets.iter().enumerate() {
        let meta = if idx == last_idx {
            metadata.take()
        } else {
            metadata.clone()
        };
        send_encoded_npc_packets_to_player(player, entity_id, meta, seat).await;
    }
}

/// Reconciles NPCs on player join and schedules mannequin metadata + virtual seat delivery
/// after a short delay so initial chunks and `CSpawnEntity` arrive on the client first.
pub async fn sync_all_to_player(server: &Server, player: &Player) {
    let puuid = uuid_key(&player.get_id());
    with_state(|s| {
        s.sent_metadata.remove(&puuid);
        s.player_meta_delay
            .insert(puuid.clone(), JOIN_METADATA_DELAY_TICKS);
    });
    reconcile_npcs(server).await;
}

struct ReconcileEntry {
    key: String,
    id: String,
    world: String,
    dimension: Option<String>,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    look_at_player: bool,
    has_handle: bool,
    alive: bool,
}

/// Ensures every configured NPC's live entity matches whether its chunk is currently loaded.
/// Prevents dead `UnloadedToChunk` handles from causing `sweep_tagged_entities` to delete
/// newly reloaded NPCs after a cold restart or chunk unload.
pub async fn reconcile_npcs(server: &Server) {
    let snapshot: Vec<ReconcileEntry> = with_state(|s| {
        s.npcs
            .iter()
            .map(|(k, npc)| {
                let (has_handle, alive) = match s.entities.get(k) {
                    Some(ent) => (true, ent.is_valid() && !ent.is_dead()),
                    None => (false, false),
                };
                ReconcileEntry {
                    key: k.clone(),
                    id: npc.id.clone(),
                    world: npc.location.world.clone(),
                    dimension: npc.location.dimension.clone(),
                    x: npc.location.x,
                    y: npc.location.y,
                    z: npc.location.z,
                    yaw: npc.location.yaw,
                    pitch: npc.location.pitch,
                    look_at_player: npc.look_at_player,
                    has_handle,
                    alive,
                }
            })
            .collect()
    });
    if snapshot.is_empty() {
        return;
    }

    let worlds = server.get_all_worlds();
    for entry in snapshot {
        let Some(world) =
            resolve_world_from_list(&worlds, &entry.world, entry.dimension.as_deref())
        else {
            if entry.has_handle {
                let removed = with_state(|s| {
                    let ent = s.entities.remove(&entry.key);
                    if let Some(ref e) = ent {
                        s.by_entity_id.remove(&(e.get_id() as i32));
                    }
                    s.remove_npc_metadata_cache(&entry.key);
                    ent
                });
                if let Some(ent) = removed {
                    ent.remove();
                }
                remove_glow_team(server, &entry.key);
            }
            continue;
        };

        let (cx, cz) = chunk_coords(entry.x, entry.z);
        let chunk_loaded = world.is_chunk_loaded(cx, cz);
        match reconcile_decision(chunk_loaded, entry.has_handle, entry.alive) {
            ReconcileAction::Keep => {
                if entry.has_handle && entry.alive {
                    let pos = (entry.x, entry.y, entry.z);
                    let drifted = with_state(|s| {
                        let ent = s.entities.get(&entry.key)?;
                        if has_drifted(pos, ent.get_position()) {
                            let yaw = if entry.look_at_player {
                                ent.get_yaw()
                            } else {
                                entry.yaw
                            };
                            let pitch = if entry.look_at_player {
                                ent.get_pitch()
                            } else {
                                entry.pitch
                            };
                            Some((ent.get_uuid(), yaw, pitch))
                        } else {
                            None
                        }
                    });
                    if let Some((uuid, yaw, pitch)) = drifted
                        && let Some(ent) = world.get_entity_by_uuid(uuid)
                    {
                        let mut loc =
                            Location::new(entry.world.clone(), pos.0, pos.1, pos.2, yaw, pitch);
                        loc.dimension = entry.dimension.clone();
                        if let Some(target_world) = resolve_world(server, &loc) {
                            ent.teleport_with_rotation(pos, yaw, pitch, target_world)
                                .await;
                        }
                    }
                }
            }
            ReconcileAction::DespawnUnloaded => {
                let (removed, seat_id) = with_state(|s| {
                    let ent = s.entities.remove(&entry.key);
                    if let Some(ref e) = ent {
                        s.by_entity_id.remove(&(e.get_id() as i32));
                    }
                    s.remove_npc_metadata_cache(&entry.key);
                    let seat_id = s.active_seats.remove(&entry.key);
                    (ent, seat_id)
                });
                if let Some(ent) = removed {
                    ent.remove();
                }
                if let Some(sid) = seat_id {
                    broadcast_remove_seat(server, sid).await;
                }
                remove_glow_team(server, &entry.key);
                tracing::debug!(
                    "Deferred NPC '{}' because chunk ({cx}, {cz}) unloaded",
                    entry.id
                );
            }
            ReconcileAction::Respawn => {
                let Some(npc) = with_state(|s| s.npcs.get(&entry.key).cloned()) else {
                    continue;
                };
                if let Err(err) = sync_npc(server, &npc).await {
                    tracing::warn!("Could not respawn NPC '{}': {err}", npc.id);
                } else {
                    tracing::debug!("Spawned NPC '{}' in loaded chunk ({cx}, {cz})", npc.id);
                }
            }
        }
    }
}

/// Spawns or updates a single NPC entity, its mannequin packets, glow team, and hologram.
/// Defers entity spawning until the NPC's chunk is loaded so Pumpkin does not unload and
/// persist stale copies into chunk NBT before players join.
pub async fn sync_npc(server: &Server, npc: &NpcData) -> Result<(), String> {
    let key = State::key(&npc.id);
    let Some(entity_type) = npc.parsed_entity_type() else {
        return Err(format!("Unknown entity type '{}'", npc.entity_type));
    };
    let Some(world) = resolve_world(server, &npc.location) else {
        return Err(format!("World '{}' is not loaded", npc.location.world));
    };

    // Remove previous tracked entity and any virtual seat if present.
    let (prev, prev_seat) = with_state(|s| {
        let ent = s.entities.remove(&key);
        if let Some(ref e) = ent {
            s.by_entity_id.remove(&(e.get_id() as i32));
        }
        s.remove_npc_metadata_cache(&key);
        let seat_id = s.active_seats.remove(&key);
        (ent, seat_id)
    });
    if let Some(old) = prev {
        old.remove();
    }
    if let Some(sid) = prev_seat {
        broadcast_remove_seat(server, sid).await;
    }

    // Optional SimpleHolograms IPC sync works even before the chunk loads.
    let use_holo = with_state(|s| s.has_holograms && s.config.use_simple_holograms);
    if use_holo {
        let offset = with_state(|s| s.config.hologram_height_offset);
        if let Err(err) = hologram::upsert_for_npc(npc, offset).await {
            tracing::warn!("Could not sync hologram for NPC '{}': {err}", npc.id);
        }
    }

    let (cx, cz) = chunk_coords(npc.location.x, npc.location.z);
    if !world.is_chunk_loaded(cx, cz) {
        remove_glow_team(server, &key);
        tracing::debug!(
            "Chunk ({cx}, {cz}) not loaded yet for NPC '{}'; spawn deferred",
            npc.id
        );
        return Ok(());
    }

    let npc_uuid = deterministic_npc_uuid(&key);
    // Remove any leftover disk-loaded entity with this NPC's deterministic UUID before respawning.
    if let Some(stale) = world.get_entity_by_uuid(npc_uuid) {
        stale.remove();
    }

    let entity = world
        .spawn_entity_with_uuid(
            entity_type,
            npc.location.position(),
            npc_uuid,
            npc.location.yaw,
            npc.location.pitch,
        )
        .await
        .ok_or_else(|| format!("Spawn of NPC '{}' was cancelled or UUID was busy", npc.id))?;
    let entity_id = entity.get_id() as i32;
    apply_entity_properties(&world, npc, &entity).await;
    entity
        .teleport_with_rotation(
            npc.location.position(),
            npc.location.yaw,
            npc.location.pitch,
            world,
        )
        .await;

    broadcast_mannequin_metadata(server, npc, entity_id).await;

    let new_seat = virtual_seat_for(&key, npc);
    with_state(|s| {
        s.by_entity_id.insert(entity_id, key.clone());
        s.entities.insert(key.clone(), entity);
        if let Some(seat) = new_seat {
            s.active_seats.insert(key.clone(), seat.entity_id);
        } else {
            s.active_seats.remove(&key);
        }
        // Clear sent_metadata and defer re-sending so CSpawnEntity arrives first.
        s.remove_npc_metadata_cache(&key);
        let delay = s.config.look_interval_ticks.max(2) * 2;
        s.metadata_due_tick.insert(key, delay);
    });

    Ok(())
}

/// Removes an NPC's live entity, virtual seat, glow team, and linked hologram.
pub async fn despawn_npc(server: &Server, npc_id: &str) {
    let key = State::key(npc_id);
    let (entity, seat_id) = with_state(|s| {
        let ent = s.entities.remove(&key);
        if let Some(ref e) = ent {
            s.by_entity_id.remove(&(e.get_id() as i32));
        }
        s.remove_npc_metadata_cache(&key);
        s.metadata_due_tick.remove(&key);
        s.remove_npc_cooldowns(&key);
        let sid = s.active_seats.remove(&key);
        (ent, sid)
    });
    if let Some(ent) = entity {
        ent.remove();
    }
    if let Some(sid) = seat_id {
        broadcast_remove_seat(server, sid).await;
    }
    remove_glow_team(server, &key);
    if with_state(|s| s.has_holograms && s.config.use_simple_holograms) {
        let _ = hologram::remove_for_npc(npc_id).await;
    }
}

/// Despawns all NPC entities, virtual seats, and glow teams (used on unload/reload).
pub fn despawn_all(server: &Server) {
    let (entities, keys, seat_ids): (Vec<Entity>, Vec<String>, Vec<i32>) = with_state(|s| {
        s.by_entity_id.clear();
        s.sent_metadata.clear();
        s.metadata_due_tick.clear();
        s.player_meta_delay.clear();
        let keys: Vec<String> = s.entities.keys().cloned().collect();
        let ents: Vec<Entity> = std::mem::take(&mut s.entities).into_values().collect();
        let sids: Vec<i32> = std::mem::take(&mut s.active_seats).into_values().collect();
        (ents, keys, sids)
    });
    for ent in entities {
        ent.remove();
    }
    for key in keys {
        remove_glow_team(server, &key);
    }
    if !seat_ids.is_empty() {
        let players = server.get_all_players();
        if !players.is_empty() {
            pumpkin_plugin_api::scheduler::schedule_delayed_task(1, move |_| async move {
                for player in players {
                    for sid in &seat_ids {
                        packet::send_remove_virtual_seat(&player, *sid).await;
                    }
                }
            });
        }
    }
}

/// Saves `npcs.yml` (refusing to overwrite if initial load failed).
pub fn save_npcs_to_disk() -> bool {
    let (blocked, path, npcs) = with_state(|s| {
        (
            s.save_blocked,
            s.npcs_file(),
            s.npcs.values().cloned().collect::<Vec<_>>(),
        )
    });
    if blocked {
        tracing::warn!("Refusing to overwrite an incompletely loaded npcs.yml");
        return false;
    }
    match store::save_npcs(&path, &npcs) {
        Ok(()) => {
            with_state(|s| s.dirty = false);
            true
        }
        Err(err) => {
            tracing::warn!("Could not save {}: {err}", path.display());
            false
        }
    }
}

/// Saves `skin_cache.yml`.
pub fn save_skin_cache() -> bool {
    let (path, cache) = with_state(|s| (s.skin_cache_file(), s.skin_cache.clone()));
    match store::save_skin_cache(&path, &cache) {
        Ok(()) => {
            with_state(|s| s.skin_cache_dirty = false);
            true
        }
        Err(err) => {
            tracing::warn!("Could not save {}: {err}", path.display());
            false
        }
    }
}

/// Synchronously flushes any dirty `npcs.yml` and `skin_cache.yml` buffers to disk.
pub fn flush_dirty_saves() {
    let (flush_npcs, flush_skins) = with_state(|s| {
        s.ticks_since_save = 0;
        (s.dirty, s.skin_cache_dirty)
    });
    if flush_npcs {
        save_npcs_to_disk();
    }
    if flush_skins {
        save_skin_cache();
    }
}

/// Loads `npcs.yml`, detects SimpleHolograms IPC, and spawns all NPCs.
pub async fn load_all(server: &Server, initial: bool) -> bool {
    let path = with_state(|s| s.npcs_file());
    let report = store::load_npcs(&path);
    for warning in &report.warnings {
        tracing::warn!("{warning}");
    }
    if report.save_blocked && !initial {
        with_state(|s| s.save_blocked = true);
        return false;
    }

    if !initial {
        despawn_all(server);
        let swept = sweep_tagged_entities(server);
        if swept > 0 {
            tracing::info!("Removed {swept} stale SimpleNPC entities");
        }
    }

    let holo_enabled = with_state(|s| s.config.use_simple_holograms);
    let holo_available = if holo_enabled {
        hologram::is_available().await
    } else {
        false
    };

    with_state(|s| {
        s.npcs.clear();
        s.glow_gradient_cache.clear();
        s.save_blocked = report.save_blocked;
        s.dirty = false;
        s.ticks_since_save = 0;
        s.has_holograms = holo_available;
        for npc in &report.npcs {
            s.npcs.insert(State::key(&npc.id), npc.clone());
        }
    });

    if holo_available {
        tracing::info!(
            "Detected SimpleHolograms! Successfully hooked into SimpleHolograms IPC — multi-line NPC holograms enabled."
        );
    } else if holo_enabled {
        tracing::info!("SimpleHolograms not detected; using built-in 1-line NPC nametags.");
    }

    for npc in &report.npcs {
        if let Err(err) = sync_npc(server, npc).await {
            tracing::warn!("Could not spawn NPC '{}': {err}", npc.id);
        }
    }
    tracing::info!("Loaded {} NPCs", report.npcs.len());
    true
}

/// Computes yaw and pitch (in Minecraft degrees) from `from` looking toward `to`.
pub fn look_angles(from: (f64, f64, f64), to: (f64, f64, f64)) -> (f32, f32) {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let dz = to.2 - from.2;
    let horiz = (dx * dx + dz * dz).sqrt();
    let yaw = (-dx.atan2(dz)).to_degrees() as f32;
    let pitch = (-dy.atan2(horiz)).to_degrees() as f32;
    (yaw, pitch)
}

struct LookCandidate {
    npc_key: String,
    entity_id: i32,
    world: String,
    dimension: Option<String>,
    x: f64,
    y: f64,
    z: f64,
    eye_height: f64,
    cur_yaw: f32,
    cur_pitch: f32,
    look_distance: f64,
    is_mannequin: bool,
}

struct PushCandidate {
    world: String,
    dimension: Option<String>,
    pos: (f64, f64, f64),
    strength: f64,
}

struct GlowUpdate {
    npc_id: String,
    npc_key: String,
    world: String,
    dimension: Option<String>,
    color: NamedColor,
}

struct PendingMannequin {
    npc_key: String,
    entity_id: i32,
    metadata: Option<Vec<u8>>,
    seat: Option<VirtualSeat>,
    scale: Option<f64>,
    target_indices: Vec<usize>,
}

struct PlayerMetaSnapshot {
    uuid: String,
    world_id: String,
    dimension: String,
}

struct PlayerSnapshot {
    uuid: String,
    world_id: String,
    dimension: String,
    pos: (f64, f64, f64),
    eye_pos: (f64, f64, f64),
}

/// Periodic tick: flushes coalesced dirty saves, reconciles NPC entities against loaded chunks,
/// updates animated glow teams, sends pending mannequin metadata after spawn/join, and updates
/// `look_at_player` / `push_back` NPCs.
pub async fn tick_look_at(server: &Server) {
    let (should_reconcile, flush_npcs, flush_skins, tick_step) = with_state(|s| {
        let interval = s.config.look_interval_ticks.max(1);
        s.ticks_since_reconcile += interval;
        let should_reconcile = if s.ticks_since_reconcile >= 20 {
            s.ticks_since_reconcile = 0;
            true
        } else {
            false
        };
        let (flush_npcs, flush_skins) = s.should_flush_dirty(interval);
        (should_reconcile, flush_npcs, flush_skins, interval)
    });

    if flush_npcs {
        save_npcs_to_disk();
    }
    if flush_skins {
        save_skin_cache();
    }
    if should_reconcile {
        reconcile_npcs(server).await;
    }

    let (has_mannequins, has_glow_gradient, look_candidates, push_candidates) = with_state(|s| {
        let default_dist = s.config.look_distance;
        let mut has_mannequins = false;
        let mut has_glow_gradient = false;
        let mut look_candidates = Vec::new();
        let mut push_candidates = Vec::new();

        // Collect specs separately only when populating the glow gradient cache.
        let mut glow_specs_to_check: Vec<String> = Vec::new();

        for (k, npc) in &s.npcs {
            let Some(ent) = s.entities.get(k) else {
                continue;
            };
            if npc.is_mannequin() || npc.scale.is_some() {
                has_mannequins = true;
            }
            if npc.look_at_player {
                look_candidates.push(LookCandidate {
                    npc_key: k.clone(),
                    entity_id: ent.get_id() as i32,
                    world: npc.location.world.clone(),
                    dimension: npc.location.dimension.clone(),
                    x: npc.location.x,
                    y: npc.location.y,
                    z: npc.location.z,
                    eye_height: f64::from(ent.get_eye_height()) * npc.effective_scale(),
                    cur_yaw: ent.get_yaw(),
                    cur_pitch: ent.get_pitch(),
                    look_distance: npc.look_distance.unwrap_or(default_dist),
                    is_mannequin: npc.is_mannequin(),
                });
            }
            if npc.push_back {
                push_candidates.push(PushCandidate {
                    world: npc.location.world.clone(),
                    dimension: npc.location.dimension.clone(),
                    pos: npc.location.position(),
                    strength: npc.push_strength.unwrap_or(DEFAULT_PUSH_STRENGTH),
                });
            }
            if npc.glowing
                && !has_glow_gradient
                && let Some(ref spec) = npc.glow_color
            {
                if let Some(cached) = s.glow_gradient_cache.get(spec) {
                    if cached.is_some() {
                        has_glow_gradient = true;
                    }
                } else {
                    glow_specs_to_check.push(spec.clone());
                }
            }
        }

        if !has_glow_gradient {
            for spec in glow_specs_to_check {
                if s.cached_glow_gradient(&spec).is_some() {
                    has_glow_gradient = true;
                    break;
                }
            }
        }

        (
            has_mannequins,
            has_glow_gradient,
            look_candidates,
            push_candidates,
        )
    });

    if !has_mannequins
        && !has_glow_gradient
        && look_candidates.is_empty()
        && push_candidates.is_empty()
    {
        return;
    }

    let players = server.get_all_players();
    if players.is_empty() {
        return;
    }

    // Advance animated gradient/rainbow glow colors every 10 ticks (~0.5s).
    if has_glow_gradient {
        let glow_updates: Vec<GlowUpdate> = with_state(|s| {
            s.glow_tick_acc += tick_step;
            if s.glow_tick_acc < 10 {
                return Vec::new();
            }
            s.glow_tick_acc %= 10;
            s.glow_step = s.glow_step.wrapping_add(1);
            let step = s.glow_step;

            let specs: Vec<(String, String, String, Option<String>, String)> = s
                .npcs
                .iter()
                .filter_map(|(k, npc)| {
                    if !npc.glowing || !s.entities.contains_key(k) {
                        return None;
                    }
                    let spec = npc.glow_color.as_ref()?;
                    Some((
                        npc.id.clone(),
                        k.clone(),
                        npc.location.world.clone(),
                        npc.location.dimension.clone(),
                        spec.clone(),
                    ))
                })
                .collect();

            let mut updates = Vec::new();
            for (npc_id, npc_key, world, dimension, spec) in specs {
                if let Some(stops) = s.cached_glow_gradient(&spec) {
                    updates.push(GlowUpdate {
                        npc_id,
                        npc_key,
                        world,
                        dimension,
                        color: stops[step % stops.len()],
                    });
                }
            }
            updates
        });

        if !glow_updates.is_empty() {
            let worlds = server.get_all_worlds();
            for upd in glow_updates {
                if let Some(world) =
                    resolve_world_from_list(&worlds, &upd.world, upd.dimension.as_deref())
                {
                    let team_name = team_name_for(&upd.npc_key);
                    let scoreboard = world.get_scoreboard();
                    if scoreboard.get_team(&team_name).is_some() {
                        let settings = TeamSettingsBuilder::new()
                            .display_name(TextComponent::text(&upd.npc_id))
                            .color(upd.color)
                            .collision_rule(CollisionRule::Never)
                            .nametag_visibility(NametagVisibility::Always)
                            .build();
                        scoreboard.update_team(&team_name, settings);
                    }
                }
            }
        }
    }

    // Advance per-player join delays and pending mannequin metadata delays once per tick.
    let has_ready_mannequins = if has_mannequins {
        with_state(|s| {
            s.player_meta_delay.retain(|_, remaining| {
                if *remaining <= tick_step {
                    false
                } else {
                    *remaining -= tick_step;
                    true
                }
            });
            let mut ready = false;
            for (k, npc) in &s.npcs {
                if (!npc.is_mannequin() && npc.scale.is_none()) || !s.entities.contains_key(k) {
                    continue;
                }
                if let Some(remaining) = s.metadata_due_tick.get_mut(k) {
                    if *remaining <= tick_step {
                        s.metadata_due_tick.remove(k);
                        ready = true;
                    } else {
                        *remaining -= tick_step;
                    }
                } else {
                    ready = true;
                }
            }
            ready
        })
    } else {
        false
    };

    let need_spatial_snapshot = !look_candidates.is_empty() || !push_candidates.is_empty();
    if !has_ready_mannequins && !need_spatial_snapshot {
        return;
    }

    // Build full spatial PlayerSnapshot only when look/push NPCs need positions.
    // Otherwise collect just (uuid, world_id, dimension) for pending mannequin delivery.
    let player_info: Option<Vec<PlayerSnapshot>> = if need_spatial_snapshot {
        Some(
            players
                .iter()
                .map(|p| {
                    let pos = p.get_position();
                    let world = p.get_world();
                    let eye_h = f64::from(p.as_entity().get_eye_height());
                    PlayerSnapshot {
                        uuid: uuid_key(&p.get_id()),
                        world_id: world.get_id(),
                        dimension: world.get_dimension(),
                        pos,
                        eye_pos: (pos.0, pos.1 + eye_h, pos.2),
                    }
                })
                .collect(),
        )
    } else {
        None
    };

    if has_ready_mannequins {
        let meta_players: Vec<PlayerMetaSnapshot>;
        let pending_mannequins: Vec<PendingMannequin> = if let Some(ref info) = player_info {
            collect_pending_mannequins(
                info.iter()
                    .map(|p| (p.uuid.as_str(), p.world_id.as_str(), p.dimension.as_str())),
            )
        } else {
            meta_players = players
                .iter()
                .map(|p| {
                    let world = p.get_world();
                    PlayerMetaSnapshot {
                        uuid: uuid_key(&p.get_id()),
                        world_id: world.get_id(),
                        dimension: world.get_dimension(),
                    }
                })
                .collect();
            collect_pending_mannequins(
                meta_players
                    .iter()
                    .map(|p| (p.uuid.as_str(), p.world_id.as_str(), p.dimension.as_str())),
            )
        };

        if !pending_mannequins.is_empty() {
            let mut recorded: Vec<(usize, String, i32)> = Vec::new();
            for mut pending in pending_mannequins {
                if let Some(scale_val) = pending.scale {
                    with_state(|s| {
                        if let Some(living) =
                            s.entities.get(&pending.npc_key).and_then(|e| e.as_living())
                        {
                            living.set_attribute_base(Attribute::Scale, scale_val);
                        }
                    });
                }
                let last_idx = pending.target_indices.len() - 1;
                for (pos, &player_idx) in pending.target_indices.iter().enumerate() {
                    let meta = if pos == last_idx {
                        pending.metadata.take()
                    } else {
                        pending.metadata.clone()
                    };
                    send_encoded_npc_packets_to_player(
                        &players[player_idx],
                        pending.entity_id,
                        meta,
                        pending.seat,
                    )
                    .await;
                    recorded.push((player_idx, pending.npc_key.clone(), pending.entity_id));
                }
            }
            let uuids: Vec<String> = players.iter().map(|p| uuid_key(&p.get_id())).collect();
            with_state(|s| {
                for (player_idx, npc_key, entity_id) in recorded {
                    if s.entities
                        .get(&npc_key)
                        .is_some_and(|e| e.get_id() as i32 == entity_id)
                    {
                        s.sent_metadata
                            .entry(uuids[player_idx].clone())
                            .or_default()
                            .insert(npc_key, entity_id);
                    }
                }
            });
        }
    }

    let Some(ref player_info) = player_info else {
        return;
    };

    for cand in look_candidates {
        let max_dist_sq = cand.look_distance * cand.look_distance;
        let eye = (cand.x, cand.y + cand.eye_height, cand.z);
        let mut best: Option<(f64, (f64, f64, f64))> = None;

        for info in player_info {
            if info.world_id != cand.world
                || cand
                    .dimension
                    .as_deref()
                    .is_some_and(|d| d != info.dimension)
            {
                continue;
            }
            let dx = info.eye_pos.0 - eye.0;
            let dy = info.eye_pos.1 - eye.1;
            let dz = info.eye_pos.2 - eye.2;
            let d2 = dx * dx + dy * dy + dz * dz;
            if d2 <= max_dist_sq && best.is_none_or(|(b, _)| d2 < b) {
                best = Some((d2, info.eye_pos));
            }
        }

        let Some((_, target)) = best else {
            continue;
        };
        let (yaw, pitch) = look_angles(eye, target);
        let changed = packet::pack_angle(yaw) != packet::pack_angle(cand.cur_yaw)
            || packet::pack_angle(pitch) != packet::pack_angle(cand.cur_pitch);
        if !changed {
            continue;
        }
        with_state(|s| {
            if let Some(ent) = s.entities.get(&cand.npc_key) {
                ent.set_rotation(yaw, pitch);
            }
        });
        if cand.is_mannequin {
            let broadcast_dist = cand.look_distance.max(ROTATION_BROADCAST_MIN_DIST);
            let broadcast_dist_sq = broadcast_dist * broadcast_dist;
            for (p, info) in players.iter().zip(player_info) {
                if info.world_id != cand.world
                    || cand
                        .dimension
                        .as_deref()
                        .is_some_and(|d| d != info.dimension)
                {
                    continue;
                }
                let dx = info.pos.0 - cand.x;
                let dy = info.pos.1 - cand.y;
                let dz = info.pos.2 - cand.z;
                if dx * dx + dy * dy + dz * dz <= broadcast_dist_sq {
                    packet::send_entity_rotation(p, cand.entity_id, yaw, pitch).await;
                }
            }
        }
    }

    for cand in push_candidates {
        for (p, info) in players.iter().zip(player_info) {
            if info.world_id != cand.world
                || cand
                    .dimension
                    .as_deref()
                    .is_some_and(|d| d != info.dimension)
            {
                continue;
            }
            if let Some(vel) = push_back_velocity(cand.pos, info.pos, cand.strength) {
                p.set_velocity(vel);
            }
        }
    }
}

fn collect_pending_mannequins<'a>(
    players: impl Iterator<Item = (&'a str, &'a str, &'a str)> + Clone,
) -> Vec<PendingMannequin> {
    with_state(|s| {
        let mut pending = Vec::new();
        for (k, npc) in &s.npcs {
            if (!npc.is_mannequin() && npc.scale.is_none()) || s.metadata_due_tick.contains_key(k) {
                continue;
            }
            let Some(ent) = s.entities.get(k) else {
                continue;
            };
            let entity_id = ent.get_id() as i32;
            let mut target_indices = Vec::new();
            for (idx, (puuid, world_id, dim)) in players.clone().enumerate() {
                if s.player_meta_delay.contains_key(puuid) {
                    continue;
                }
                if world_id != npc.location.world
                    || npc.location.dimension.as_deref().is_some_and(|d| d != dim)
                {
                    continue;
                }
                let already_sent =
                    s.sent_metadata.get(puuid).and_then(|m| m.get(k.as_str())) == Some(&entity_id);
                if !already_sent {
                    target_indices.push(idx);
                }
            }
            if target_indices.is_empty() {
                continue;
            }
            let metadata = if npc.is_mannequin() {
                Some(packet::encode_mannequin_metadata(
                    &npc.skin,
                    npc.skin_layers,
                    npc.left_hand,
                    true,
                    true,
                ))
            } else {
                None
            };
            let scale = npc.scale.filter(|s| (*s - 1.0).abs() > 1e-6);
            pending.push(PendingMannequin {
                npc_key: k.clone(),
                entity_id,
                metadata,
                seat: virtual_seat_for(k, npc),
                scale,
                target_indices,
            });
        }
        pending
    })
}

/// Handles a player interacting with or attacking an NPC entity.
pub async fn handle_interaction(
    server: &Server,
    player: &Player,
    entity_id: i32,
    is_attack: bool,
) -> bool {
    let Some(npc) = with_state(|s| {
        let key = s.by_entity_id.get(&entity_id)?.clone();
        s.npcs.get(&key).cloned()
    }) else {
        return false;
    };

    // Permission gate per NPC
    if let Some(perm) = npc.permission.as_deref()
        && !player.has_permission(perm.to_string()).await
    {
        player.send_system_message(
            text::format("&cYou don't have permission to use this NPC."),
            false,
        );
        return true;
    }

    // Only consume cooldown when at least one action matches this click type.
    if !npc.actions.iter().any(|a| a.trigger.matches(is_attack)) {
        return true;
    }

    // Cooldown check
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let cooldown_ms = npc
        .click_cooldown_ms
        .unwrap_or_else(|| with_state(|s| s.config.click_cooldown_ms));
    let key = State::key(&npc.id);
    let player_uuid = uuid_key(&player.get_id());
    let on_cooldown = with_state(|s| {
        if let Some(&last) = s
            .cooldowns
            .get(player_uuid.as_str())
            .and_then(|m| m.get(key.as_str()))
            && now_ms.saturating_sub(last) < u128::from(cooldown_ms)
        {
            return true;
        }
        s.cooldowns
            .entry(player_uuid.clone())
            .or_default()
            .insert(key.clone(), now_ms);
        false
    });
    if on_cooldown {
        return true;
    }

    let player_name = player.get_name();
    for action in &npc.actions {
        if !action.trigger.matches(is_attack) {
            continue;
        }
        match &action.kind {
            ActionKind::ConsoleCommand(cmd) => {
                let resolved = cmd.replace("{player}", &player_name);
                server
                    .execute_command(resolved, pumpkin_plugin_api::server::CommandSender::Console)
                    .await;
            }
            ActionKind::PlayerCommand(cmd) => {
                let resolved = cmd.replace("{player}", &player_name);
                let _ = player.perform_command(resolved).await;
            }
            ActionKind::PlayerOpCommand(cmd) => {
                let resolved = cmd.replace("{player}", &player_name);
                let original_level = player.get_permission_level();
                if !matches!(original_level, PermissionLevel::Four) {
                    player.set_permission_level(PermissionLevel::Four).await;
                }
                let _ = player.perform_command(resolved).await;
                if !matches!(original_level, PermissionLevel::Four) {
                    player.set_permission_level(original_level).await;
                }
            }
            ActionKind::Message(msg) => {
                let resolved = msg.replace("{player}", &player_name);
                player.send_system_message(text::format(&resolved), false);
            }
            ActionKind::Transfer { host, port } => {
                let _ = player.transfer(host.clone(), *port).await;
            }
        }
    }

    true
}

/// Applies items from a player's closed equipment editor GUI back onto the NPC.
pub async fn save_equip_gui(server: &Server, player_uuid: &str) {
    let Some((npc_key, inv)) = with_state(|s| s.open_equip_guis.remove(player_uuid)) else {
        return;
    };
    let mut new_equipment = BTreeMap::new();
    for slot in EquipSlot::ALL {
        if let Some(stack) = inv.get_item(slot.gui_slot()) {
            let item_id = stack.get_registry_key().await;
            let count = stack.get_count().await;
            if !item_id.is_empty() && item_id != "minecraft:air" && count > 0 {
                new_equipment.insert(slot.as_str().to_string(), EquippedItem { item_id, count });
            }
        }
    }

    let updated = with_state(|s| {
        let npc = s.npcs.get_mut(&npc_key)?;
        npc.equipment = new_equipment;
        s.dirty = true;
        Some(npc.clone())
    });

    if let Some(npc) = updated
        && let Err(err) = sync_npc(server, &npc).await
    {
        tracing::warn!("Could not refresh NPC '{}' after equip GUI: {err}", npc.id);
    }
}

/// Reads the item currently held by the player in their main hand.
pub async fn held_item_data(player: &Player) -> Option<EquippedItem> {
    let stack = player.get_item_in_hand(Hand::Right)?;
    let item_id = stack.get_registry_key().await;
    let count = stack.get_count().await;
    if item_id.is_empty() || item_id == "minecraft:air" || count == 0 {
        None
    } else {
        Some(EquippedItem { item_id, count })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn look_angles_point_cardinal_directions() {
        let (yaw_south, pitch_flat) = look_angles((0.0, 0.0, 0.0), (0.0, 0.0, 5.0));
        assert!(yaw_south.abs() < 0.01);
        assert!(pitch_flat.abs() < 0.01);

        let (yaw_west, _) = look_angles((0.0, 0.0, 0.0), (-5.0, 0.0, 0.0));
        assert!((yaw_west - 90.0).abs() < 0.01);

        let (_, pitch_up) = look_angles((0.0, 0.0, 0.0), (0.0, 5.0, 5.0));
        assert!((pitch_up - (-45.0)).abs() < 0.01);
    }

    #[test]
    fn chunk_coords_handles_negative_positions() {
        assert_eq!(chunk_coords(0.0, 0.0), (0, 0));
        assert_eq!(chunk_coords(15.9, 16.0), (0, 1));
        assert_eq!(chunk_coords(-0.1, -16.0), (-1, -1));
        assert_eq!(chunk_coords(-16.1, 31.9), (-2, 1));
    }

    #[test]
    fn deterministic_uuid_is_stable_and_v4_shaped() {
        let a = deterministic_npc_uuid("guide");
        let b = deterministic_npc_uuid("guide");
        let c = deterministic_npc_uuid("pet");
        assert_eq!(a.high, b.high);
        assert_eq!(a.low, b.low);
        assert_ne!((a.high, a.low), (c.high, c.low));
        assert_eq!((a.high >> 12) & 0xF, 4);
        assert_eq!((a.low >> 62) & 0x3, 2);
    }

    #[test]
    fn reconcile_decision_covers_all_states() {
        assert_eq!(
            reconcile_decision(false, false, false),
            ReconcileAction::Keep
        );
        assert_eq!(
            reconcile_decision(false, true, true),
            ReconcileAction::DespawnUnloaded
        );
        assert_eq!(
            reconcile_decision(false, true, false),
            ReconcileAction::DespawnUnloaded
        );
        assert_eq!(
            reconcile_decision(true, false, false),
            ReconcileAction::Respawn
        );
        assert_eq!(
            reconcile_decision(true, true, false),
            ReconcileAction::Respawn
        );
        assert_eq!(reconcile_decision(true, true, true), ReconcileAction::Keep);
    }

    #[test]
    fn push_back_velocity_repels_nearby_players() {
        let npc = (10.0, 64.0, 20.0);
        // Inside radius on +X axis
        let (vx, vy, vz) = push_back_velocity(npc, (10.5, 64.0, 20.0), 0.45).expect("push");
        assert!((vx - 0.45).abs() < 1e-9);
        assert!((vy - 0.12).abs() < 1e-9);
        assert!(vz.abs() < 1e-9);

        // Diagonal normalization preserves magnitude
        let (vx, vy, vz) = push_back_velocity(npc, (10.3, 64.0, 20.4), 0.5).expect("push");
        assert!((vx - 0.3).abs() < 1e-9);
        assert!((vy - 0.12).abs() < 1e-9);
        assert!((vz - 0.4).abs() < 1e-9);

        // Exact center falls back to +X
        let (vx, vy, vz) = push_back_velocity(npc, npc, 0.45).expect("push");
        assert!((vx - 0.45).abs() < 1e-9);
        assert!((vy - 0.12).abs() < 1e-9);
        assert!(vz.abs() < 1e-9);

        // Outside horizontal radius or vertical tolerance
        assert!(push_back_velocity(npc, (10.86, 64.0, 20.0), 0.45).is_none());
        assert!(push_back_velocity(npc, (10.0, 66.2, 20.0), 0.45).is_none());
        assert!(push_back_velocity(npc, (10.0, 61.8, 20.0), 0.45).is_none());
    }

    #[test]
    fn has_drifted_checks_all_three_axes() {
        let anchor = (5.0, 64.0, -3.0);
        assert!(!has_drifted(anchor, anchor));
        assert!(!has_drifted(anchor, (5.05, 63.95, -3.04)));
        assert!(has_drifted(anchor, (5.051, 64.0, -3.0)));
        assert!(has_drifted(anchor, (5.0, 63.949, -3.0)));
        assert!(has_drifted(anchor, (5.0, 64.0, -3.051)));
    }

    #[test]
    fn dirty_save_coalesces_until_interval() {
        let mut state = State::new(Config::default(), PathBuf::from("."));
        assert_eq!(state.should_flush_dirty(2), (false, false));

        state.dirty = true;
        state.skin_cache_dirty = true;
        // Repeated edits inside the debounce window only flush once the interval elapses.
        let mut flushes = 0;
        for _ in 0..(SAVE_FLUSH_INTERVAL_TICKS / 2 - 1) {
            assert_eq!(state.should_flush_dirty(2), (false, false));
        }
        let result = state.should_flush_dirty(2);
        if result.0 && result.1 {
            flushes += 1;
        }
        assert_eq!(flushes, 1);
        assert_eq!(state.ticks_since_save, 0);

        // Clearing flags stops future flushes.
        state.dirty = false;
        state.skin_cache_dirty = false;
        assert_eq!(
            state.should_flush_dirty(SAVE_FLUSH_INTERVAL_TICKS),
            (false, false)
        );
    }

    #[test]
    fn prune_player_clears_all_player_maps() {
        let mut state = State::new(Config::default(), PathBuf::from("."));
        let p1 = "00000000000000010000000000000001";
        let p2 = "00000000000000020000000000000002";

        state
            .sent_metadata
            .entry(p1.to_string())
            .or_default()
            .insert("guide".to_string(), 42);
        state
            .sent_metadata
            .entry(p2.to_string())
            .or_default()
            .insert("guide".to_string(), 42);
        state
            .cooldowns
            .entry(p1.to_string())
            .or_default()
            .insert("guide".to_string(), 1000);
        state
            .cooldowns
            .entry(p2.to_string())
            .or_default()
            .insert("guide".to_string(), 1000);
        state
            .selected_npcs
            .insert(p1.to_string(), "guide".to_string());
        state
            .selected_npcs
            .insert(p2.to_string(), "guide".to_string());

        state.prune_player(p1);

        assert!(!state.sent_metadata.contains_key(p1));
        assert!(!state.cooldowns.contains_key(p1));
        assert!(!state.selected_npcs.contains_key(p1));
        assert!(!state.open_equip_guis.contains_key(p1));
        assert!(state.sent_metadata.contains_key(p2));
        assert!(state.cooldowns.contains_key(p2));
        assert!(state.selected_npcs.contains_key(p2));
    }

    #[test]
    fn glow_gradient_cache_reuses_parsed_entries() {
        let mut state = State::new(Config::default(), PathBuf::from("."));
        assert!(state.cached_glow_gradient("rainbow").is_some());
        assert!(state.cached_glow_gradient("aqua").is_none());
        assert!(state.glow_gradient_cache.contains_key("rainbow"));
        assert!(state.glow_gradient_cache.contains_key("aqua"));
        assert_eq!(
            state
                .cached_glow_gradient("gradient:red:gold")
                .map(<[_]>::len),
            Some(2)
        );
    }
}
