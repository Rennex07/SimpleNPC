//! NPC data model and enum helpers.

use std::collections::BTreeMap;

use pumpkin_plugin_api::EntityType;
use pumpkin_plugin_api::common::{EntityPose, NamedColor};
use pumpkin_plugin_api::world::EquipmentSlot;

/// Default skin layer mask: all 7 parts enabled (cape, jacket, sleeves, pants, hat).
pub const ALL_SKIN_LAYERS: u8 = 0x7F;

/// Default horizontal push strength when `push_back` is enabled without a custom value.
pub const DEFAULT_PUSH_STRENGTH: f64 = 0.45;

/// Vanilla `minecraft:scale` attribute bounds (`0.0625..=16.0`).
pub const MIN_ENTITY_SCALE: f64 = 0.0625;
pub const MAX_ENTITY_SCALE: f64 = 16.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Location {
    pub world: String,
    pub dimension: Option<String>,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
}

impl Location {
    pub fn new(world: impl Into<String>, x: f64, y: f64, z: f64, yaw: f32, pitch: f32) -> Self {
        Self {
            world: world.into(),
            dimension: None,
            x,
            y,
            z,
            yaw,
            pitch,
        }
    }

    pub fn in_dimension(mut self, dimension: String) -> Self {
        self.dimension = Some(dimension);
        self
    }

    pub fn position(&self) -> (f64, f64, f64) {
        (self.x, self.y, self.z)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkinData {
    pub name: Option<String>,
    pub uuid: Option<String>,
    pub value: Option<String>,
    pub signature: Option<String>,
    /// Built-in Minecraft texture override (e.g. `minecraft:entity/player/slim/alex`).
    pub texture: Option<String>,
    /// Optional player model override (`false` = wide, `true` = slim).
    pub slim: Option<bool>,
}

impl SkinData {
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.uuid.is_none()
            && self.value.is_none()
            && self.texture.is_none()
            && self.slim.is_none()
    }

    pub fn from_mc_preset(raw: &str) -> Option<Self> {
        let key = raw.trim().to_ascii_lowercase();
        MC_DEFAULT_SKINS
            .iter()
            .find(|(name, _, _)| *name == key)
            .map(|(name, texture, slim)| Self {
                name: Some((*name).to_string()),
                uuid: None,
                value: None,
                signature: None,
                texture: Some((*texture).to_string()),
                slim: Some(*slim),
            })
    }
}

/// Built-in Minecraft default skin set (`(name, texture_id, slim)`).
pub const MC_DEFAULT_SKINS: &[(&str, &str, bool)] = &[
    ("steve", "minecraft:entity/player/wide/steve", false),
    ("alex", "minecraft:entity/player/slim/alex", true),
    ("ari", "minecraft:entity/player/wide/ari", false),
    ("efe", "minecraft:entity/player/slim/efe", true),
    ("kai", "minecraft:entity/player/wide/kai", false),
    ("makena", "minecraft:entity/player/slim/makena", true),
    ("noor", "minecraft:entity/player/slim/noor", true),
    ("sunny", "minecraft:entity/player/wide/sunny", false),
    ("zuri", "minecraft:entity/player/wide/zuri", false),
];

pub const POSES: &[&str] = &[
    "standing",
    "crouching",
    "sleeping",
    "swimming",
    "fall_flying",
    "sitting",
];

pub const SKIN_LAYERS: &[&str] = &[
    "cape",
    "jacket",
    "left_sleeve",
    "right_sleeve",
    "left_pants",
    "right_pants",
    "hat",
    "all",
];

pub const BILLBOARD_MODES: &[&str] = &["center", "fixed", "vertical", "horizontal"];

pub const ACTION_TRIGGERS: &[&str] = &["right", "left", "both"];

pub const ACTION_KINDS: &[&str] = &["console", "player", "player_op", "message", "transfer"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionTrigger {
    RightClick,
    LeftClick,
    Both,
}

impl ActionTrigger {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.to_ascii_lowercase().as_str() {
            "right" | "right_click" | "right-click" => Some(Self::RightClick),
            "left" | "left_click" | "left-click" => Some(Self::LeftClick),
            "both" | "any" => Some(Self::Both),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RightClick => "right",
            Self::LeftClick => "left",
            Self::Both => "both",
        }
    }

    pub fn matches(self, is_attack: bool) -> bool {
        match self {
            Self::Both => true,
            Self::LeftClick => is_attack,
            Self::RightClick => !is_attack,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionKind {
    ConsoleCommand(String),
    PlayerCommand(String),
    PlayerOpCommand(String),
    Message(String),
    Transfer { host: String, port: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpcAction {
    pub trigger: ActionTrigger,
    pub kind: ActionKind,
}

impl NpcAction {
    pub fn format_summary(&self) -> String {
        let prefix = self.trigger.as_str();
        match &self.kind {
            ActionKind::ConsoleCommand(cmd) => format!("[{prefix}] console: /{cmd}"),
            ActionKind::PlayerCommand(cmd) => format!("[{prefix}] player: /{cmd}"),
            ActionKind::PlayerOpCommand(cmd) => format!("[{prefix}] player_op: /{cmd}"),
            ActionKind::Message(msg) => format!("[{prefix}] message: {msg}"),
            ActionKind::Transfer { host, port } => format!("[{prefix}] transfer: {host}:{port}"),
        }
    }

    pub fn encode(&self) -> String {
        let t = self.trigger.as_str();
        match &self.kind {
            ActionKind::ConsoleCommand(cmd) => format!("{t}|console|{cmd}"),
            ActionKind::PlayerCommand(cmd) => format!("{t}|player|{cmd}"),
            ActionKind::PlayerOpCommand(cmd) => format!("{t}|player_op|{cmd}"),
            ActionKind::Message(msg) => format!("{t}|message|{msg}"),
            ActionKind::Transfer { host, port } => format!("{t}|transfer|{host}:{port}"),
        }
    }

    pub fn decode(raw: &str) -> Option<Self> {
        let mut parts = raw.splitn(3, '|');
        let trig = ActionTrigger::parse(parts.next()?)?;
        let kind_str = parts.next()?.to_ascii_lowercase();
        let value = parts.next()?;
        let kind = match kind_str.as_str() {
            "console" => ActionKind::ConsoleCommand(value.trim_start_matches('/').to_string()),
            "player" => ActionKind::PlayerCommand(value.trim_start_matches('/').to_string()),
            "player_op" | "playerop" | "op" | "op_command" => {
                let cmd = value.trim_start_matches('/').to_string();
                if cmd.is_empty() {
                    return None;
                }
                ActionKind::PlayerOpCommand(cmd)
            }
            "message" | "msg" => ActionKind::Message(value.to_string()),
            "transfer" => {
                let (host, port) = parse_host_port(value)?;
                ActionKind::Transfer { host, port }
            }
            _ => return None,
        };
        Some(Self {
            trigger: trig,
            kind,
        })
    }
}

pub fn is_valid_npc_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

pub fn parse_host_port(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        let port = port_str.parse::<u16>().ok().filter(|p| *p > 0)?;
        let host = host.trim();
        if host.is_empty() {
            return None;
        }
        Some((host.to_string(), port))
    } else {
        Some((trimmed.to_string(), 25565))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EquipSlot {
    MainHand,
    OffHand,
    Helmet,
    Chestplate,
    Leggings,
    Boots,
}

impl EquipSlot {
    pub const ALL: [Self; 6] = [
        Self::MainHand,
        Self::OffHand,
        Self::Helmet,
        Self::Chestplate,
        Self::Leggings,
        Self::Boots,
    ];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.to_ascii_lowercase().as_str() {
            "hand" | "mainhand" | "main_hand" | "main-hand" => Some(Self::MainHand),
            "offhand" | "off_hand" | "off-hand" => Some(Self::OffHand),
            "head" | "helmet" | "hat" => Some(Self::Helmet),
            "chest" | "chestplate" => Some(Self::Chestplate),
            "legs" | "leggings" => Some(Self::Leggings),
            "feet" | "boots" => Some(Self::Boots),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MainHand => "main_hand",
            Self::OffHand => "off_hand",
            Self::Helmet => "helmet",
            Self::Chestplate => "chestplate",
            Self::Leggings => "leggings",
            Self::Boots => "boots",
        }
    }

    pub fn to_wit(self) -> EquipmentSlot {
        match self {
            Self::MainHand => EquipmentSlot::MainHand,
            Self::OffHand => EquipmentSlot::OffHand,
            Self::Helmet => EquipmentSlot::Head,
            Self::Chestplate => EquipmentSlot::Chest,
            Self::Leggings => EquipmentSlot::Legs,
            Self::Boots => EquipmentSlot::Feet,
        }
    }

    /// Slot index in the 27-slot (`Generic9x3`) chest equipment editor GUI.
    /// Row 2 holds 4 armor slots (`10..=13`), a glass divider (`14`), and 2 hand slots (`15..=16`).
    pub fn gui_slot(self) -> u32 {
        match self {
            Self::Helmet => 10,
            Self::Chestplate => 11,
            Self::Leggings => 12,
            Self::Boots => 13,
            Self::MainHand => 15,
            Self::OffHand => 16,
        }
    }

    pub fn from_gui_slot(slot: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.gui_slot() == slot)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EquippedItem {
    pub item_id: String,
    pub count: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NpcData {
    pub id: String,
    pub entity_type: String,
    pub display_name: Option<String>,
    pub show_name: bool,
    pub lines: Vec<String>,
    pub hologram_offset: Option<f64>,
    pub hologram_scale: Option<f32>,
    pub hologram_billboard: Option<String>,
    pub hologram_background: Option<String>,
    pub hologram_shadow: bool,
    pub hologram_see_through: bool,
    pub location: Location,
    pub look_at_player: bool,
    pub look_distance: Option<f64>,
    pub pose: String,
    pub scale: Option<f64>,
    pub skin: SkinData,
    pub skin_layers: u8,
    pub left_hand: bool,
    pub glowing: bool,
    pub glow_color: Option<String>,
    pub silent: bool,
    pub push_back: bool,
    pub push_strength: Option<f64>,
    pub click_cooldown_ms: Option<u64>,
    pub permission: Option<String>,
    pub equipment: BTreeMap<String, EquippedItem>,
    pub actions: Vec<NpcAction>,
}

impl NpcData {
    pub fn new(id: impl Into<String>, entity_type: impl Into<String>, location: Location) -> Self {
        let id = id.into();
        let display_name = Some(id.clone());
        Self {
            id,
            entity_type: normalize_entity_type_name(&entity_type.into()),
            display_name,
            show_name: true,
            lines: Vec::new(),
            hologram_offset: None,
            hologram_scale: None,
            hologram_billboard: None,
            hologram_background: None,
            hologram_shadow: false,
            hologram_see_through: false,
            location,
            look_at_player: false,
            look_distance: None,
            pose: "standing".to_string(),
            scale: None,
            skin: SkinData::default(),
            skin_layers: ALL_SKIN_LAYERS,
            left_hand: false,
            glowing: false,
            glow_color: None,
            silent: true,
            push_back: false,
            push_strength: None,
            click_cooldown_ms: None,
            permission: None,
            equipment: BTreeMap::new(),
            actions: Vec::new(),
        }
    }

    pub fn is_mannequin(&self) -> bool {
        self.entity_type == "mannequin"
    }

    pub fn effective_scale(&self) -> f64 {
        self.scale
            .unwrap_or(1.0)
            .clamp(MIN_ENTITY_SCALE, MAX_ENTITY_SCALE)
    }

    pub fn parsed_entity_type(&self) -> Option<EntityType> {
        parse_entity_type(&self.entity_type)
    }

    pub fn parsed_pose(&self) -> EntityPose {
        parse_pose(&self.pose).unwrap_or(EntityPose::Standing)
    }

    pub fn parsed_glow_color(&self) -> NamedColor {
        self.glow_color
            .as_deref()
            .and_then(parse_glow_color)
            .unwrap_or(NamedColor::White)
    }

    pub fn parsed_glow_color_at(&self, step: usize) -> NamedColor {
        if let Some(stops) = self.glow_color.as_deref().and_then(parse_glow_gradient) {
            return stops[step % stops.len()];
        }
        self.parsed_glow_color()
    }
}

pub fn normalize_entity_type_name(raw: &str) -> String {
    raw.trim()
        .strip_prefix("minecraft:")
        .unwrap_or(raw.trim())
        .to_ascii_lowercase()
        .replace('-', "_")
}

pub fn parse_pose(raw: &str) -> Option<EntityPose> {
    match raw.to_ascii_lowercase().replace('-', "_").as_str() {
        "standing" | "stand" => Some(EntityPose::Standing),
        "crouching" | "crouch" | "sneaking" | "sneak" => Some(EntityPose::Crouching),
        "sleeping" | "sleep" => Some(EntityPose::Sleeping),
        "swimming" | "swim" => Some(EntityPose::Swimming),
        "fall_flying" | "elytra" | "gliding" => Some(EntityPose::FallFlying),
        "sitting" | "sit" => Some(EntityPose::Sitting),
        _ => None,
    }
}

pub fn parse_glow_color(raw: &str) -> Option<NamedColor> {
    match raw.to_ascii_lowercase().replace('-', "_").as_str() {
        "black" => Some(NamedColor::Black),
        "dark_blue" => Some(NamedColor::DarkBlue),
        "dark_green" => Some(NamedColor::DarkGreen),
        "dark_aqua" => Some(NamedColor::DarkAqua),
        "dark_red" => Some(NamedColor::DarkRed),
        "dark_purple" => Some(NamedColor::DarkPurple),
        "gold" | "orange" => Some(NamedColor::Gold),
        "gray" | "grey" => Some(NamedColor::Gray),
        "dark_gray" | "dark_grey" => Some(NamedColor::DarkGray),
        "blue" => Some(NamedColor::Blue),
        "green" => Some(NamedColor::Green),
        "aqua" | "cyan" => Some(NamedColor::Aqua),
        "red" => Some(NamedColor::Red),
        "light_purple" | "pink" | "magenta" => Some(NamedColor::LightPurple),
        "yellow" => Some(NamedColor::Yellow),
        "white" => Some(NamedColor::White),
        _ => None,
    }
}

pub const RAINBOW_GLOW_COLORS: &[NamedColor] = &[
    NamedColor::Red,
    NamedColor::Gold,
    NamedColor::Yellow,
    NamedColor::Green,
    NamedColor::Aqua,
    NamedColor::Blue,
    NamedColor::LightPurple,
];

/// Parses an animated glow sequence (`"rainbow"` or `"gradient:<c1>:<c2>[:...]"`).
pub fn parse_glow_gradient(raw: &str) -> Option<Vec<NamedColor>> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower == "rainbow" {
        return Some(RAINBOW_GLOW_COLORS.to_vec());
    }
    let rest = lower.strip_prefix("gradient:")?;
    let mut stops = Vec::new();
    for part in rest.split(':') {
        let color = parse_glow_color(part)?;
        stops.push(color);
    }
    if stops.len() >= 2 { Some(stops) } else { None }
}

pub fn is_valid_glow_spec(raw: &str) -> bool {
    parse_glow_color(raw).is_some() || parse_glow_gradient(raw).is_some()
}

pub const GLOW_COLORS: &[&str] = &[
    "white",
    "black",
    "dark_blue",
    "dark_green",
    "dark_aqua",
    "dark_red",
    "dark_purple",
    "gold",
    "gray",
    "dark_gray",
    "blue",
    "green",
    "aqua",
    "red",
    "light_purple",
    "yellow",
];

pub const COMMON_ENTITY_TYPES: &[&str] = &[
    "mannequin",
    "villager",
    "wandering_trader",
    "fox",
    "pig",
    "cow",
    "sheep",
    "chicken",
    "wolf",
    "cat",
    "horse",
    "rabbit",
    "panda",
    "bee",
    "axolotl",
    "iron_golem",
    "snow_golem",
    "copper_golem",
    "allay",
    "zombie",
    "skeleton",
    "creeper",
    "enderman",
    "witch",
    "pillager",
    "vindicator",
    "evoker",
    "piglin",
    "armor_stand",
];

pub fn parse_skin_layer_bit(name: &str) -> Option<u8> {
    match name.to_ascii_lowercase().replace('-', "_").as_str() {
        "cape" => Some(1 << 0),
        "jacket" => Some(1 << 1),
        "left_sleeve" => Some(1 << 2),
        "right_sleeve" => Some(1 << 3),
        "left_pants" | "left_pants_leg" => Some(1 << 4),
        "right_pants" | "right_pants_leg" => Some(1 << 5),
        "hat" | "head" => Some(1 << 6),
        "all" => Some(ALL_SKIN_LAYERS),
        _ => None,
    }
}

pub fn parse_entity_type(raw: &str) -> Option<EntityType> {
    let key = normalize_entity_type_name(raw);
    let ty = match key.as_str() {
        "allay" => EntityType::Allay,
        "armadillo" => EntityType::Armadillo,
        "armor_stand" => EntityType::ArmorStand,
        "axolotl" => EntityType::Axolotl,
        "bat" => EntityType::Bat,
        "bee" => EntityType::Bee,
        "blaze" => EntityType::Blaze,
        "bogged" => EntityType::Bogged,
        "breeze" => EntityType::Breeze,
        "camel" => EntityType::Camel,
        "cat" => EntityType::Cat,
        "cave_spider" => EntityType::CaveSpider,
        "chicken" => EntityType::Chicken,
        "cod" => EntityType::Cod,
        "copper_golem" => EntityType::CopperGolem,
        "cow" => EntityType::Cow,
        "creaking" => EntityType::Creaking,
        "creeper" => EntityType::Creeper,
        "dolphin" => EntityType::Dolphin,
        "donkey" => EntityType::Donkey,
        "drowned" => EntityType::Drowned,
        "elder_guardian" => EntityType::ElderGuardian,
        "ender_dragon" => EntityType::EnderDragon,
        "enderman" => EntityType::Enderman,
        "endermite" => EntityType::Endermite,
        "evoker" => EntityType::Evoker,
        "fox" => EntityType::Fox,
        "frog" => EntityType::Frog,
        "ghast" => EntityType::Ghast,
        "giant" => EntityType::Giant,
        "glow_squid" => EntityType::GlowSquid,
        "goat" => EntityType::Goat,
        "guardian" => EntityType::Guardian,
        "happy_ghast" => EntityType::HappyGhast,
        "hoglin" => EntityType::Hoglin,
        "horse" => EntityType::Horse,
        "husk" => EntityType::Husk,
        "illusioner" => EntityType::Illusioner,
        "iron_golem" => EntityType::IronGolem,
        "llama" => EntityType::Llama,
        "magma_cube" => EntityType::MagmaCube,
        "mannequin" | "npc" | "human" => EntityType::Mannequin,
        "mooshroom" => EntityType::Mooshroom,
        "mule" => EntityType::Mule,
        "nautilus" => EntityType::Nautilus,
        "ocelot" => EntityType::Ocelot,
        "panda" => EntityType::Panda,
        "parched" => EntityType::Parched,
        "parrot" => EntityType::Parrot,
        "phantom" => EntityType::Phantom,
        "pig" => EntityType::Pig,
        "piglin" => EntityType::Piglin,
        "piglin_brute" => EntityType::PiglinBrute,
        "pillager" => EntityType::Pillager,
        "polar_bear" => EntityType::PolarBear,
        "pufferfish" => EntityType::Pufferfish,
        "rabbit" => EntityType::Rabbit,
        "ravager" => EntityType::Ravager,
        "salmon" => EntityType::Salmon,
        "sheep" => EntityType::Sheep,
        "shulker" => EntityType::Shulker,
        "silverfish" => EntityType::Silverfish,
        "skeleton" => EntityType::Skeleton,
        "skeleton_horse" => EntityType::SkeletonHorse,
        "slime" => EntityType::Slime,
        "sniffer" => EntityType::Sniffer,
        "snow_golem" => EntityType::SnowGolem,
        "spider" => EntityType::Spider,
        "squid" => EntityType::Squid,
        "stray" => EntityType::Stray,
        "strider" => EntityType::Strider,
        "tadpole" => EntityType::Tadpole,
        "trader_llama" => EntityType::TraderLlama,
        "tropical_fish" => EntityType::TropicalFish,
        "turtle" => EntityType::Turtle,
        "vex" => EntityType::Vex,
        "villager" => EntityType::Villager,
        "vindicator" => EntityType::Vindicator,
        "wandering_trader" => EntityType::WanderingTrader,
        "warden" => EntityType::Warden,
        "witch" => EntityType::Witch,
        "wither" => EntityType::Wither,
        "wither_skeleton" => EntityType::WitherSkeleton,
        "wolf" => EntityType::Wolf,
        "zoglin" => EntityType::Zoglin,
        "zombie" => EntityType::Zombie,
        "zombie_horse" => EntityType::ZombieHorse,
        "zombie_villager" => EntityType::ZombieVillager,
        "zombified_piglin" => EntityType::ZombifiedPiglin,
        _ => return None,
    };
    Some(ty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_encode_decode_roundtrip() {
        let samples = [
            NpcAction {
                trigger: ActionTrigger::RightClick,
                kind: ActionKind::ConsoleCommand("give {player} diamond 1".to_string()),
            },
            NpcAction {
                trigger: ActionTrigger::LeftClick,
                kind: ActionKind::PlayerCommand("spawn".to_string()),
            },
            NpcAction {
                trigger: ActionTrigger::RightClick,
                kind: ActionKind::PlayerOpCommand("tp {player} 0 64 0".to_string()),
            },
            NpcAction {
                trigger: ActionTrigger::Both,
                kind: ActionKind::Message("&aHi | there!".to_string()),
            },
            NpcAction {
                trigger: ActionTrigger::RightClick,
                kind: ActionKind::Transfer {
                    host: "lobby.example.com".to_string(),
                    port: 25565,
                },
            },
        ];
        for action in samples {
            let decoded = NpcAction::decode(&action.encode()).expect("decode");
            assert_eq!(decoded, action);
        }

        // Verify player_op aliases, leading slash stripping, empty rejection, and summary format.
        for alias in ["player_op", "playerop", "op", "op_command"] {
            let decoded = NpcAction::decode(&format!("right|{alias}|/say hi {{player}}"))
                .expect("decode player_op alias");
            assert_eq!(
                decoded,
                NpcAction {
                    trigger: ActionTrigger::RightClick,
                    kind: ActionKind::PlayerOpCommand("say hi {player}".to_string()),
                }
            );
            assert_eq!(
                decoded.format_summary(),
                "[right] player_op: /say hi {player}"
            );
            assert!(NpcAction::decode(&format!("right|{alias}|")).is_none());
            assert!(NpcAction::decode(&format!("right|{alias}|///")).is_none());
        }
    }

    #[test]
    fn parses_entity_types_and_glow_colors() {
        assert!(matches!(
            parse_entity_type("minecraft:villager"),
            Some(EntityType::Villager)
        ));
        assert!(matches!(
            parse_entity_type("mannequin"),
            Some(EntityType::Mannequin)
        ));
        assert!(matches!(parse_entity_type("fox"), Some(EntityType::Fox)));
        assert!(matches!(parse_entity_type("pig"), Some(EntityType::Pig)));
        assert!(parse_entity_type("not_a_mob").is_none());
        assert!(matches!(parse_glow_color("aqua"), Some(NamedColor::Aqua)));
        assert!(matches!(
            parse_glow_color("dark-purple"),
            Some(NamedColor::DarkPurple)
        ));
        assert_eq!(
            parse_glow_gradient("rainbow").map(|v| v.len()),
            Some(RAINBOW_GLOW_COLORS.len())
        );
        assert!(matches!(
            parse_glow_gradient("gradient:red:aqua:gold").as_deref(),
            Some(&[NamedColor::Red, NamedColor::Aqua, NamedColor::Gold])
        ));
        assert!(parse_glow_gradient("gradient:red").is_none());
        assert!(parse_glow_gradient("gradient:red:invalid").is_none());
        assert!(is_valid_glow_spec("rainbow"));
        assert!(is_valid_glow_spec("gradient:red:gold"));
        assert!(is_valid_glow_spec("aqua"));
        assert!(!is_valid_glow_spec("not_a_color"));
    }

    #[test]
    fn validates_npc_ids_and_ports() {
        assert!(is_valid_npc_id("guide"));
        assert!(is_valid_npc_id("Shop_Keeper-1.0"));
        assert!(!is_valid_npc_id(""));
        assert!(!is_valid_npc_id("bad id"));
        assert!(!is_valid_npc_id("bad:id"));
        assert!(!is_valid_npc_id("bad|id"));
        assert!(!is_valid_npc_id(&"a".repeat(33)));

        assert_eq!(
            parse_host_port("play.example.com"),
            Some(("play.example.com".to_string(), 25565))
        );
        assert_eq!(
            parse_host_port("play.example.com:25577"),
            Some(("play.example.com".to_string(), 25577))
        );
        assert_eq!(parse_host_port("play.example.com:0"), None);
        assert_eq!(parse_host_port(":25565"), None);
    }

    #[test]
    fn equip_slots_and_triggers_match_expected_indices() {
        assert_eq!(EquipSlot::Helmet.gui_slot(), 10);
        assert_eq!(EquipSlot::Chestplate.gui_slot(), 11);
        assert_eq!(EquipSlot::Leggings.gui_slot(), 12);
        assert_eq!(EquipSlot::Boots.gui_slot(), 13);
        assert_eq!(EquipSlot::MainHand.gui_slot(), 15);
        assert_eq!(EquipSlot::OffHand.gui_slot(), 16);
        for slot in EquipSlot::ALL {
            assert_eq!(EquipSlot::from_gui_slot(slot.gui_slot()), Some(slot));
        }
        assert_eq!(EquipSlot::from_gui_slot(0), None);
        assert_eq!(EquipSlot::from_gui_slot(14), None);
        assert_eq!(EquipSlot::from_gui_slot(26), None);
        assert!(ActionTrigger::LeftClick.matches(true));
        assert!(!ActionTrigger::LeftClick.matches(false));
        assert!(ActionTrigger::RightClick.matches(false));
        assert!(!ActionTrigger::RightClick.matches(true));
        assert!(ActionTrigger::Both.matches(true));
        assert!(ActionTrigger::Both.matches(false));
    }
}
