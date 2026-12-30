//! Optional IPC client for `SimpleHolograms`.
//!
//! When SimpleHolograms is installed on the server, NPCs can delegate multi-line
//! resizable display holograms to it over JSON IPC. When it is not installed,
//! SimpleNPC falls back cleanly to a single-line entity custom name.

use crate::data::NpcData;
use pumpkin_plugin_api::ipc::send_ipc_message;

const RECIPIENT: &str = "SimpleHolograms";

/// Returns the deterministic hologram name owned by `npc_id`.
pub fn hologram_name(npc_id: &str) -> String {
    format!("npc_{}", npc_id.to_ascii_lowercase())
}

/// Computes the vertical offset above the NPC's feet for its linked hologram.
/// An explicit `npc.hologram_offset` wins; otherwise the default offset adjusts for pose height
/// and scales proportionally with the NPC's entity scale.
pub fn effective_height_offset(npc: &NpcData, default_height_offset: f64) -> f64 {
    if let Some(override_offset) = npc.hologram_offset {
        return override_offset;
    }
    let pose_delta = match npc.pose.to_ascii_lowercase().replace('-', "_").as_str() {
        "crouching" | "crouch" | "sneaking" | "sneak" => -0.30,
        "sitting" | "sit" => -0.50,
        "swimming" | "swim" | "fall_flying" | "elytra" | "gliding" => -1.10,
        "sleeping" | "sleep" => -1.50,
        _ => 0.0,
    };
    (default_height_offset + pose_delta) * npc.effective_scale()
}

/// Checks whether SimpleHolograms is currently installed and answers IPC `ping`.
pub async fn is_available() -> bool {
    let payload = br#"{"op":"ping"}"#.to_vec();
    match send_ipc_message(RECIPIENT.to_string(), payload).await {
        Ok(Ok(reply)) => std::str::from_utf8(&reply)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            .and_then(|v| v.get("ok").and_then(serde_json::Value::as_bool))
            .unwrap_or(false),
        _ => false,
    }
}

/// Creates or updates the SimpleHolograms hologram linked to `npc`.
pub async fn upsert_for_npc(npc: &NpcData, default_height_offset: f64) -> Result<(), String> {
    if npc.lines.is_empty() {
        let _ = remove_for_npc(&npc.id).await;
        return Ok(());
    }
    let offset = effective_height_offset(npc, default_height_offset);
    let mut obj = serde_json::Map::new();
    obj.insert("op".to_string(), serde_json::json!("upsert"));
    obj.insert(
        "name".to_string(),
        serde_json::json!(hologram_name(&npc.id)),
    );
    obj.insert("linked_npc".to_string(), serde_json::json!(npc.id));
    obj.insert("world".to_string(), serde_json::json!(npc.location.world));
    if let Some(dim) = &npc.location.dimension {
        obj.insert("dimension".to_string(), serde_json::json!(dim));
    }
    obj.insert("x".to_string(), serde_json::json!(npc.location.x));
    obj.insert("y".to_string(), serde_json::json!(npc.location.y + offset));
    obj.insert("z".to_string(), serde_json::json!(npc.location.z));
    obj.insert("yaw".to_string(), serde_json::json!(npc.location.yaw));
    obj.insert("pitch".to_string(), serde_json::json!(npc.location.pitch));
    obj.insert("lines".to_string(), serde_json::json!(npc.lines));
    if let Some(scale) = npc.hologram_scale {
        obj.insert(
            "scale".to_string(),
            serde_json::json!([scale, scale, scale]),
        );
    }
    if let Some(bb) = &npc.hologram_billboard {
        obj.insert("billboard".to_string(), serde_json::json!(bb));
    }
    if let Some(bg) = &npc.hologram_background {
        obj.insert("background".to_string(), serde_json::json!(bg));
    }
    obj.insert("shadow".to_string(), serde_json::json!(npc.hologram_shadow));
    obj.insert(
        "see_through".to_string(),
        serde_json::json!(npc.hologram_see_through),
    );

    let payload = serde_json::to_vec(&serde_json::Value::Object(obj))
        .map_err(|e| format!("failed to encode hologram IPC request: {e}"))?;
    match send_ipc_message(RECIPIENT.to_string(), payload).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(err)) => Err(err),
        Err(()) => Err("SimpleHolograms is not available".to_string()),
    }
}

/// Removes all holograms linked to `npc_id`.
pub async fn remove_for_npc(npc_id: &str) -> Result<(), String> {
    let payload = serde_json::to_vec(&serde_json::json!({
        "op": "remove_by_npc",
        "npc": npc_id,
    }))
    .map_err(|e| format!("failed to encode hologram IPC request: {e}"))?;
    match send_ipc_message(RECIPIENT.to_string(), payload).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(err)) => Err(err),
        Err(()) => Err("SimpleHolograms is not available".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Location;

    #[test]
    fn height_offset_adjusts_for_pose_unless_overridden() {
        let mut npc = NpcData::new(
            "Guide",
            "mannequin",
            Location::new("world", 0.0, 64.0, 0.0, 0.0, 0.0),
        );
        assert!((effective_height_offset(&npc, 2.35) - 2.35).abs() < 1e-6);

        npc.pose = "crouching".to_string();
        assert!((effective_height_offset(&npc, 2.35) - 2.05).abs() < 1e-6);

        npc.pose = "sleeping".to_string();
        assert!((effective_height_offset(&npc, 2.35) - 0.85).abs() < 1e-6);

        npc.pose = "standing".to_string();
        npc.scale = Some(2.0);
        assert!((effective_height_offset(&npc, 2.35) - 4.70).abs() < 1e-6);

        npc.hologram_offset = Some(3.0);
        assert!((effective_height_offset(&npc, 2.35) - 3.0).abs() < 1e-6);
    }

    #[test]
    fn hologram_name_is_lowercased_and_prefixed() {
        assert_eq!(hologram_name("Guide"), "npc_guide");
        assert_eq!(hologram_name("SHOP_1"), "npc_shop_1");
    }
}
