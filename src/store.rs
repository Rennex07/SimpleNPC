//! YAML persistence for `npcs.yml` and `skin_cache.yml`.

use std::collections::BTreeMap;
use std::path::Path;

use crate::data::{
    ALL_SKIN_LAYERS, EquippedItem, Location, MAX_ENTITY_SCALE, MIN_ENTITY_SCALE, NpcAction,
    NpcData, SkinData,
};
use crate::yaml::{self, Value};

pub const NPCS_FILE: &str = "npcs.yml";
pub const SKIN_CACHE_FILE: &str = "skin_cache.yml";

#[derive(Debug, Default)]
pub struct LoadReport {
    pub npcs: Vec<NpcData>,
    pub warnings: Vec<String>,
    pub save_blocked: bool,
}

fn s(v: &str) -> Value {
    Value::Scalar(v.to_string())
}

fn map_get<'a>(entries: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn opt_str(map: &[(String, Value)], key: &str) -> Option<String> {
    map_get(map, key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|v| !v.is_empty())
}

fn parse_bool(map: &[(String, Value)], key: &str, default: bool) -> bool {
    match map_get(map, key).and_then(Value::as_str) {
        Some(v) => matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1"),
        None => default,
    }
}

fn parse_f64(map: &[(String, Value)], key: &str) -> Option<f64> {
    map_get(map, key)
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite())
}

fn parse_f32(map: &[(String, Value)], key: &str) -> Option<f32> {
    parse_f64(map, key)
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
}

fn parse_u64(map: &[(String, Value)], key: &str) -> Option<u64> {
    map_get(map, key)
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<u64>().ok())
}

fn parse_u8(map: &[(String, Value)], key: &str) -> Option<u8> {
    map_get(map, key)
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<u8>().ok())
}

fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
    }
    let tmp = path.with_extension("yml.tmp");
    std::fs::write(&tmp, content).map_err(|e| format!("write temp failed: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("rename failed: {e}")
    })
}

pub fn load_npcs(path: &Path) -> LoadReport {
    let mut report = LoadReport::default();
    let source = match std::fs::read_to_string(path) {
        Ok(src) => src,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return report,
        Err(e) => {
            report
                .warnings
                .push(format!("Could not read {}: {e}", path.display()));
            report.save_blocked = true;
            return report;
        }
    };
    let Ok(doc) = yaml::parse(&source) else {
        report
            .warnings
            .push(format!("Could not parse {}", path.display()));
        report.save_blocked = true;
        return report;
    };
    let Some(Value::Map(entries)) = doc.get("npcs") else {
        if source.trim().is_empty() {
            return report;
        }
        report
            .warnings
            .push("npcs.yml is missing the top-level 'npcs' map".to_string());
        report.save_blocked = true;
        return report;
    };

    let mut seen_keys = std::collections::BTreeSet::new();
    for (id, value) in entries {
        let key = id.to_ascii_lowercase();
        if !seen_keys.insert(key) {
            report.warnings.push(format!(
                "Duplicate NPC ID '{id}' (case-insensitive collision)"
            ));
            report.save_blocked = true;
            continue;
        }
        let Some(map) = value.as_map() else {
            report
                .warnings
                .push(format!("NPC '{id}' entry is not a mapping"));
            report.save_blocked = true;
            continue;
        };
        let Some(loc_map) = map_get(map, "location").and_then(Value::as_map) else {
            report
                .warnings
                .push(format!("NPC '{id}' is missing 'location'"));
            report.save_blocked = true;
            continue;
        };
        let (Some(world), Some(x), Some(y), Some(z)) = (
            opt_str(loc_map, "world"),
            parse_f64(loc_map, "x"),
            parse_f64(loc_map, "y"),
            parse_f64(loc_map, "z"),
        ) else {
            report
                .warnings
                .push(format!("NPC '{id}' has incomplete location coordinates"));
            report.save_blocked = true;
            continue;
        };
        let yaw = parse_f32(loc_map, "yaw").unwrap_or(0.0);
        let pitch = parse_f32(loc_map, "pitch").unwrap_or(0.0);
        let mut location = Location::new(world, x, y, z, yaw, pitch);
        location.dimension = opt_str(loc_map, "dimension");

        let entity_type = opt_str(map, "type").unwrap_or_else(|| "mannequin".to_string());
        let mut npc = NpcData::new(id.clone(), entity_type, location);
        npc.display_name = opt_str(map, "name");
        npc.show_name = parse_bool(map, "show_name", true);
        if let Some(Value::List(list)) = map_get(map, "lines") {
            npc.lines = list
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
        }
        if let Some(holo) = map_get(map, "hologram").and_then(Value::as_map) {
            npc.hologram_offset = parse_f64(holo, "offset");
            npc.hologram_scale = parse_f32(holo, "scale");
            npc.hologram_billboard = opt_str(holo, "billboard");
            npc.hologram_background = opt_str(holo, "background");
            npc.hologram_shadow = parse_bool(holo, "shadow", false);
            npc.hologram_see_through = parse_bool(holo, "see_through", false);
        }
        npc.look_at_player = parse_bool(map, "look_at_player", false);
        npc.look_distance = parse_f64(map, "look_distance");
        if let Some(pose) = opt_str(map, "pose") {
            npc.pose = pose;
        }
        npc.scale = parse_f64(map, "scale").map(|v| v.clamp(MIN_ENTITY_SCALE, MAX_ENTITY_SCALE));
        if let Some(skin_map) = map_get(map, "skin").and_then(Value::as_map) {
            npc.skin = SkinData {
                name: opt_str(skin_map, "name"),
                uuid: opt_str(skin_map, "uuid"),
                value: opt_str(skin_map, "value"),
                signature: opt_str(skin_map, "signature"),
                texture: opt_str(skin_map, "texture"),
                slim: map_get(skin_map, "slim")
                    .and_then(Value::as_str)
                    .map(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1")),
            };
        }
        npc.skin_layers = parse_u8(map, "skin_layers").unwrap_or(ALL_SKIN_LAYERS);
        npc.left_hand = parse_bool(map, "left_hand", false);
        npc.glowing = parse_bool(map, "glowing", false);
        npc.glow_color = opt_str(map, "glow_color");
        npc.silent = parse_bool(map, "silent", true);
        npc.push_back = parse_bool(map, "push_back", false);
        npc.push_strength = parse_f64(map, "push_strength").filter(|v| *v > 0.0);
        npc.click_cooldown_ms = parse_u64(map, "click_cooldown_ms");
        npc.permission = opt_str(map, "permission");
        if let Some(eq_map) = map_get(map, "equipment").and_then(Value::as_map) {
            for (slot, val) in eq_map {
                if let Some(item_map) = val.as_map()
                    && let Some(item_id) = opt_str(item_map, "item")
                {
                    let count = parse_u8(item_map, "count").unwrap_or(1).max(1);
                    npc.equipment
                        .insert(slot.clone(), EquippedItem { item_id, count });
                } else if let Some(item_id) = val.as_str()
                    && !item_id.is_empty()
                {
                    npc.equipment.insert(
                        slot.clone(),
                        EquippedItem {
                            item_id: item_id.to_string(),
                            count: 1,
                        },
                    );
                }
            }
        }
        if let Some(Value::List(list)) = map_get(map, "actions") {
            for item in list {
                if let Some(raw) = item.as_str() {
                    if let Some(action) = NpcAction::decode(raw) {
                        npc.actions.push(action);
                    } else {
                        report
                            .warnings
                            .push(format!("NPC '{id}' has unrecognized action '{raw}'"));
                    }
                }
            }
        }
        report.npcs.push(npc);
    }
    report
}

pub fn save_npcs(path: &Path, npcs: &[NpcData]) -> Result<(), String> {
    let mut entries = Vec::with_capacity(npcs.len());
    for npc in npcs {
        let mut loc = vec![
            ("world".to_string(), s(&npc.location.world)),
            ("x".to_string(), s(&yaml::fmt_coord(npc.location.x))),
            ("y".to_string(), s(&yaml::fmt_coord(npc.location.y))),
            ("z".to_string(), s(&yaml::fmt_coord(npc.location.z))),
            (
                "yaw".to_string(),
                s(&yaml::fmt_coord(f64::from(npc.location.yaw))),
            ),
            (
                "pitch".to_string(),
                s(&yaml::fmt_coord(f64::from(npc.location.pitch))),
            ),
        ];
        if let Some(dim) = &npc.location.dimension {
            loc.push(("dimension".to_string(), s(dim)));
        }

        let mut fields = vec![
            ("type".to_string(), s(&npc.entity_type)),
            ("show_name".to_string(), s(&npc.show_name.to_string())),
            ("location".to_string(), Value::Map(loc)),
        ];
        if let Some(name) = &npc.display_name {
            fields.push(("name".to_string(), s(name)));
        }
        if !npc.lines.is_empty() {
            fields.push((
                "lines".to_string(),
                Value::List(npc.lines.iter().map(|l| s(l)).collect()),
            ));
        }
        if npc.hologram_offset.is_some()
            || npc.hologram_scale.is_some()
            || npc.hologram_billboard.is_some()
            || npc.hologram_background.is_some()
            || npc.hologram_shadow
            || npc.hologram_see_through
        {
            let mut holo = Vec::new();
            if let Some(offset) = npc.hologram_offset {
                holo.push(("offset".to_string(), s(&yaml::fmt_f64(offset))));
            }
            if let Some(scale) = npc.hologram_scale {
                holo.push(("scale".to_string(), s(&yaml::fmt_f64(f64::from(scale)))));
            }
            if let Some(bb) = &npc.hologram_billboard {
                holo.push(("billboard".to_string(), s(bb)));
            }
            if let Some(bg) = &npc.hologram_background {
                holo.push(("background".to_string(), s(bg)));
            }
            if npc.hologram_shadow {
                holo.push(("shadow".to_string(), s("true")));
            }
            if npc.hologram_see_through {
                holo.push(("see_through".to_string(), s("true")));
            }
            fields.push(("hologram".to_string(), Value::Map(holo)));
        }
        fields.push((
            "look_at_player".to_string(),
            s(&npc.look_at_player.to_string()),
        ));
        if let Some(dist) = npc.look_distance {
            fields.push(("look_distance".to_string(), s(&yaml::fmt_f64(dist))));
        }
        if npc.pose != "standing" {
            fields.push(("pose".to_string(), s(&npc.pose)));
        }
        if let Some(scale) = npc.scale {
            fields.push(("scale".to_string(), s(&yaml::fmt_f64(scale))));
        }
        if !npc.skin.is_empty() {
            let mut skin = Vec::new();
            if let Some(name) = &npc.skin.name {
                skin.push(("name".to_string(), s(name)));
            }
            if let Some(uuid) = &npc.skin.uuid {
                skin.push(("uuid".to_string(), s(uuid)));
            }
            if let Some(val) = &npc.skin.value {
                skin.push(("value".to_string(), s(val)));
            }
            if let Some(sig) = &npc.skin.signature {
                skin.push(("signature".to_string(), s(sig)));
            }
            if let Some(texture) = &npc.skin.texture {
                skin.push(("texture".to_string(), s(texture)));
            }
            if let Some(slim) = npc.skin.slim {
                skin.push(("slim".to_string(), s(&slim.to_string())));
            }
            fields.push(("skin".to_string(), Value::Map(skin)));
        }
        if npc.skin_layers != ALL_SKIN_LAYERS {
            fields.push(("skin_layers".to_string(), s(&npc.skin_layers.to_string())));
        }
        if npc.left_hand {
            fields.push(("left_hand".to_string(), s("true")));
        }
        if npc.glowing {
            fields.push(("glowing".to_string(), s("true")));
        }
        if let Some(color) = &npc.glow_color {
            fields.push(("glow_color".to_string(), s(color)));
        }
        if !npc.silent {
            fields.push(("silent".to_string(), s("false")));
        }
        if npc.push_back {
            fields.push(("push_back".to_string(), s("true")));
        }
        if let Some(strength) = npc.push_strength {
            fields.push(("push_strength".to_string(), s(&yaml::fmt_f64(strength))));
        }
        if let Some(cd) = npc.click_cooldown_ms {
            fields.push(("click_cooldown_ms".to_string(), s(&cd.to_string())));
        }
        if let Some(perm) = &npc.permission {
            fields.push(("permission".to_string(), s(perm)));
        }
        if !npc.equipment.is_empty() {
            let eq = npc
                .equipment
                .iter()
                .map(|(slot, item)| {
                    (
                        slot.clone(),
                        Value::Map(vec![
                            ("item".to_string(), s(&item.item_id)),
                            ("count".to_string(), s(&item.count.to_string())),
                        ]),
                    )
                })
                .collect();
            fields.push(("equipment".to_string(), Value::Map(eq)));
        }
        if !npc.actions.is_empty() {
            fields.push((
                "actions".to_string(),
                Value::List(npc.actions.iter().map(|a| s(&a.encode())).collect()),
            ));
        }

        entries.push((npc.id.clone(), Value::Map(fields)));
    }
    let root = Value::Map(vec![
        ("version".to_string(), s("2")),
        ("npcs".to_string(), Value::Map(entries)),
    ]);
    write_atomic(path, &yaml::emit(&root))
}

pub fn load_skin_cache(path: &Path) -> BTreeMap<String, SkinData> {
    let mut cache = BTreeMap::new();
    let Ok(src) = std::fs::read_to_string(path) else {
        return cache;
    };
    let Ok(doc) = yaml::parse(&src) else {
        return cache;
    };
    let Some(Value::Map(entries)) = doc.get("skins") else {
        return cache;
    };
    for (key, value) in entries {
        if let Some(map) = value.as_map() {
            let data = SkinData {
                name: opt_str(map, "name"),
                uuid: opt_str(map, "uuid"),
                value: opt_str(map, "value"),
                signature: opt_str(map, "signature"),
                texture: opt_str(map, "texture"),
                slim: map_get(map, "slim")
                    .and_then(Value::as_str)
                    .map(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1")),
            };
            if !data.is_empty() {
                cache.insert(key.to_ascii_lowercase(), data);
            }
        }
    }
    cache
}

pub fn save_skin_cache(path: &Path, cache: &BTreeMap<String, SkinData>) -> Result<(), String> {
    let entries = cache
        .iter()
        .map(|(key, data)| {
            let mut m = Vec::new();
            if let Some(name) = &data.name {
                m.push(("name".to_string(), s(name)));
            }
            if let Some(uuid) = &data.uuid {
                m.push(("uuid".to_string(), s(uuid)));
            }
            if let Some(val) = &data.value {
                m.push(("value".to_string(), s(val)));
            }
            if let Some(sig) = &data.signature {
                m.push(("signature".to_string(), s(sig)));
            }
            (key.clone(), Value::Map(m))
        })
        .collect();
    let root = Value::Map(vec![("skins".to_string(), Value::Map(entries))]);
    write_atomic(path, &yaml::emit(&root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{ActionKind, ActionTrigger, EquipSlot};

    fn temp_path(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("simplenpc_test_{name}_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir.join("npcs.yml")
    }

    #[test]
    fn refuses_malformed_or_duplicate_npcs_yaml() {
        let malformed = temp_path("malformed");
        std::fs::write(&malformed, "npcs:\n\tbad: true\n").expect("write");
        let report = load_npcs(&malformed);
        assert!(report.save_blocked);
        assert!(!report.warnings.is_empty());
        let _ = std::fs::remove_dir_all(malformed.parent().unwrap());

        let dup = temp_path("dup");
        std::fs::write(
            &dup,
            "version: 2\nnpcs:\n  Guide:\n    type: mannequin\n    location:\n      world: world\n      x: 1.0\n      y: 64.0\n      z: 2.0\n  guide:\n    type: fox\n    location:\n      world: world\n      x: 3.0\n      y: 64.0\n      z: 4.0\n",
        )
        .expect("write");
        let report = load_npcs(&dup);
        assert!(report.save_blocked);
        assert_eq!(report.npcs.len(), 1);
        let _ = std::fs::remove_dir_all(dup.parent().unwrap());
    }

    #[test]
    fn roundtrips_npc_data() {
        let path = temp_path("roundtrip");
        let mut npc = NpcData::new(
            "Guide",
            "mannequin",
            Location::new("world", 10.5, 64.0, -5.25, 45.0, -10.0)
                .in_dimension("minecraft:overworld".to_string()),
        );
        npc.display_name = Some("&aGuide".to_string());
        npc.lines = vec!["&6Line 1".to_string(), "&7Line 2".to_string()];
        npc.pose = "crouching".to_string();
        npc.scale = Some(1.5);
        npc.skin = SkinData::from_mc_preset("alex").expect("alex preset");
        npc.glowing = true;
        npc.glow_color = Some("aqua".to_string());
        npc.push_back = true;
        npc.push_strength = Some(0.65);
        npc.equipment.insert(
            EquipSlot::MainHand.as_str().to_string(),
            EquippedItem {
                item_id: "minecraft:diamond_sword".to_string(),
                count: 1,
            },
        );
        npc.actions.push(NpcAction {
            trigger: ActionTrigger::RightClick,
            kind: ActionKind::Message("Hi {player}".to_string()),
        });

        save_npcs(&path, &[npc.clone()]).expect("save");
        let loaded = load_npcs(&path);
        assert!(!loaded.save_blocked);
        assert!(loaded.warnings.is_empty());
        assert_eq!(loaded.npcs.len(), 1);
        assert_eq!(loaded.npcs[0], npc);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
