//! Clientbound metadata packet helpers for `minecraft:mannequin` on Java 26.4.
//!
//! Tracked data indices and serializer IDs match Pumpkin `6f6321a`:
//! - `tracked_data::mannequin`:
//!   - 15: `DATA_PLAYER_MAIN_HAND` (`HUMANOID_ARM` = 42)
//!   - 16: `DATA_PLAYER_MODE_CUSTOMISATION` (`BYTE` = 0)
//!   - 17: `DATA_PROFILE` (`RESOLVABLE_PROFILE` = 41)
//!   - 18: `DATA_IMMOVABLE` (`BOOLEAN` = 8)
//!   - 19: `DATA_DESCRIPTION` (`OPTIONAL_COMPONENT` = 6)

use crate::data::{MAX_ENTITY_SCALE, MIN_ENTITY_SCALE, SkinData};
use pumpkin_plugin_api::{
    Player,
    java_packets::{
        CHeadRot, CSetEntityMetadata, CUpdateAttributes, CUpdateEntityRot, ClientboundPacket,
        Property,
    },
};

/// Registry ID for `minecraft:scale` in Pumpkin `6f6321a` (`pumpkin-data/src/generated/attributes.rs`).
const ATTR_SCALE_ID: i32 = 30;

const DATA_PLAYER_MAIN_HAND: u8 = 15;
const DATA_PLAYER_MODE_CUSTOMISATION: u8 = 16;
const DATA_PROFILE: u8 = 17;
const DATA_IMMOVABLE: u8 = 18;
const DATA_DESCRIPTION: u8 = 19;

const SER_BYTE: i32 = 0;
const SER_OPTIONAL_COMPONENT: i32 = 6;
const SER_BOOLEAN: i32 = 8;
const SER_RESOLVABLE_PROFILE: i32 = 41;
const SER_HUMANOID_ARM: i32 = 42;

fn write_var_int(out: &mut Vec<u8>, value: i32) {
    let mut v = value as u32;
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn write_string(out: &mut Vec<u8>, s: &str) {
    write_var_int(out, s.len() as i32);
    out.extend_from_slice(s.as_bytes());
}

fn write_uuid_hex(out: &mut Vec<u8>, uuid_hex: &str) -> bool {
    let clean: String = uuid_hex.chars().filter(|c| *c != '-').collect();
    if clean.len() != 32 {
        return false;
    }
    let mut bytes = [0u8; 16];
    for (i, slot) in bytes.iter_mut().enumerate() {
        let Ok(b) = u8::from_str_radix(&clean[i * 2..i * 2 + 2], 16) else {
            return false;
        };
        *slot = b;
    }
    out.extend_from_slice(&bytes);
    true
}

/// Encodes `ProfileImpl` matching `pumpkin-protocol/src/codec/data_component.rs`.
fn write_profile(out: &mut Vec<u8>, skin: &SkinData) {
    // full_profile = false (partial profile)
    out.push(0);

    // When a built-in Minecraft texture override is set, omit name/uuid/properties so the
    // client renders the local texture immediately without querying Mojang session servers.
    let use_texture_override = skin.texture.as_deref().is_some_and(|s| !s.is_empty());

    // optional name
    if !use_texture_override && let Some(name) = skin.name.as_deref().filter(|s| !s.is_empty()) {
        out.push(1);
        write_string(out, name);
    } else {
        out.push(0);
    }

    // optional uuid
    let mut uuid_buf = Vec::with_capacity(16);
    if !use_texture_override
        && let Some(uuid) = skin.uuid.as_deref()
        && write_uuid_hex(&mut uuid_buf, uuid)
    {
        out.push(1);
        out.extend_from_slice(&uuid_buf);
    } else {
        out.push(0);
    }

    // properties
    if !use_texture_override && let Some(value) = skin.value.as_deref().filter(|s| !s.is_empty()) {
        write_var_int(out, 1);
        write_string(out, "textures");
        write_string(out, value);
        if let Some(sig) = skin.signature.as_deref().filter(|s| !s.is_empty()) {
            out.push(1);
            write_string(out, sig);
        } else {
            out.push(0);
        }
    } else {
        write_var_int(out, 0);
    }

    // texture override
    if let Some(texture) = skin.texture.as_deref().filter(|s| !s.is_empty()) {
        out.push(1);
        write_string(out, texture);
    } else {
        out.push(0);
    }
    // cape, elytra overrides — None
    out.push(0);
    out.push(0);
    // model override (0 = wide, 1 = slim)
    if let Some(slim) = skin.slim {
        out.push(1);
        write_var_int(out, i32::from(slim));
    } else {
        out.push(0);
    }
}

/// Encodes mannequin metadata bytes for `CSetEntityMetadata`.
pub fn encode_mannequin_metadata(
    skin: &SkinData,
    skin_layers: u8,
    left_hand: bool,
    immovable: bool,
    hide_description: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);

    // Main hand: 0 = left, 1 = right
    out.push(DATA_PLAYER_MAIN_HAND);
    write_var_int(&mut out, SER_HUMANOID_ARM);
    write_var_int(&mut out, if left_hand { 0 } else { 1 });

    // Skin layer mask (cape, jacket, sleeves, pants, hat = 0x7F)
    out.push(DATA_PLAYER_MODE_CUSTOMISATION);
    write_var_int(&mut out, SER_BYTE);
    out.push(skin_layers & 0x7F);

    // Resolvable profile (skin textures)
    out.push(DATA_PROFILE);
    write_var_int(&mut out, SER_RESOLVABLE_PROFILE);
    write_profile(&mut out, skin);

    // Immovable flag
    out.push(DATA_IMMOVABLE);
    write_var_int(&mut out, SER_BOOLEAN);
    out.push(u8::from(immovable));

    // Hide the default "NPC" / "Mannequin" description line when requested
    if hide_description {
        out.push(DATA_DESCRIPTION);
        write_var_int(&mut out, SER_OPTIONAL_COMPONENT);
        out.push(0); // None
    }

    // Terminator byte
    out.push(0xFF);
    out
}

/// Sends pre-encoded mannequin metadata to a single Java player.
pub async fn send_encoded_mannequin_metadata(player: &Player, entity_id: i32, metadata: Vec<u8>) {
    let Some(java) = player.as_java() else {
        return;
    };
    let packet = ClientboundPacket::CSetEntityMetadata(CSetEntityMetadata {
        entity_id,
        metadata,
    });
    java.send_packet(packet).await;
}

/// Sends mannequin metadata to a single Java player.
pub async fn send_mannequin_metadata(
    player: &Player,
    entity_id: i32,
    skin: &SkinData,
    skin_layers: u8,
    left_hand: bool,
    immovable: bool,
    hide_description: bool,
) {
    if player.as_java().is_none() {
        return;
    }
    let metadata =
        encode_mannequin_metadata(skin, skin_layers, left_hand, immovable, hide_description);
    send_encoded_mannequin_metadata(player, entity_id, metadata).await;
}

/// Sends a `minecraft:scale` entity attribute update (`CUpdateAttributes`) to a Java player.
pub async fn send_entity_scale(player: &Player, entity_id: i32, scale: f64) {
    let Some(java) = player.as_java() else {
        return;
    };
    let clamped = scale.clamp(MIN_ENTITY_SCALE, MAX_ENTITY_SCALE);
    let packet = ClientboundPacket::CUpdateAttributes(CUpdateAttributes {
        entity_id,
        properties: vec![Property {
            id: ATTR_SCALE_ID,
            value: clamped,
            modifiers: Vec::new(),
        }],
    });
    java.send_packet(packet).await;
}

/// Packs a yaw or pitch angle in degrees into Minecraft's 1/256-turn byte representation.
pub fn pack_angle(degrees: f32) -> u8 {
    if !degrees.is_finite() {
        return 0;
    }
    ((degrees.rem_euclid(360.0)) / 360.0 * 256.0) as u8
}

/// Sends a head yaw update packet to a single Java player.
pub async fn send_head_rotation(player: &Player, entity_id: i32, yaw_degrees: f32) {
    let Some(java) = player.as_java() else {
        return;
    };
    let head_yaw = pack_angle(yaw_degrees);
    java.send_packet(ClientboundPacket::CHeadRot(CHeadRot {
        entity_id,
        head_yaw,
    }))
    .await;
}

/// Sends both body/pitch rotation (`CUpdateEntityRot`) and head yaw (`CHeadRot`) to a Java player.
pub async fn send_entity_rotation(
    player: &Player,
    entity_id: i32,
    yaw_degrees: f32,
    pitch_degrees: f32,
) {
    let Some(java) = player.as_java() else {
        return;
    };
    let yaw = pack_angle(yaw_degrees);
    let pitch = pack_angle(pitch_degrees);
    java.send_packet(ClientboundPacket::CUpdateEntityRot(CUpdateEntityRot {
        entity_id,
        yaw,
        pitch,
        on_ground: true,
    }))
    .await;
    java.send_packet(ClientboundPacket::CHeadRot(CHeadRot {
        entity_id,
        head_yaw: yaw,
    }))
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_mannequin_metadata_with_terminator() {
        let skin = SkinData {
            name: Some("Notch".to_string()),
            uuid: Some("069a79f444e94726a5befca90e38aaf5".to_string()),
            value: Some("abc".to_string()),
            signature: Some("sig".to_string()),
            texture: None,
            slim: None,
        };
        let bytes = encode_mannequin_metadata(&skin, 0x7F, false, true, true);
        assert_eq!(bytes[0], DATA_PLAYER_MAIN_HAND);
        assert_eq!(bytes.last(), Some(&0xFF));
        assert!(bytes.len() > 20);

        let preset = SkinData::from_mc_preset("alex").expect("alex preset");
        let preset_bytes = encode_mannequin_metadata(&preset, 0x7F, false, true, true);
        assert_eq!(preset_bytes.last(), Some(&0xFF));
        assert!(
            preset_bytes
                .windows("minecraft:entity/player/slim/alex".len())
                .any(|w| w == b"minecraft:entity/player/slim/alex")
        );
    }

    #[test]
    fn packs_angles_into_256_steps() {
        assert_eq!(pack_angle(0.0), 0);
        assert_eq!(pack_angle(90.0), 64);
        assert_eq!(pack_angle(180.0), 128);
        assert_eq!(pack_angle(-90.0), 192);
        assert_eq!(pack_angle(360.0), 0);
        assert_eq!(pack_angle(f32::NAN), 0);
    }
}
