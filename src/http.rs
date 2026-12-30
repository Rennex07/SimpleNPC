//! Mojang skin lookup over `wasi:http/client@0.3.0` (gated by `http.outbound` permission).

use crate::data::SkinData;

#[cfg(target_arch = "wasm32")]
mod wasi_http {
    wit_bindgen::generate!({
        world: "http-client",
        path: "wit",
        generate_all,
    });

    pub async fn get_bytes(authority: &str, path: &str) -> Result<(u16, Vec<u8>), String> {
        use self::wasi::http::client;
        use self::wasi::http::types::{Headers, Method, Request, Scheme};

        let headers = Headers::new();
        let _ = headers.append("user-agent", b"SimpleNPC/2.0");
        let _ = headers.append("accept", b"application/json");
        let (_trailers_tx, trailers_rx) = self::wit_future::new(|| Ok(None));
        let (request, res_rx) = Request::new(headers, None, trailers_rx, None);
        request
            .set_method(&Method::Get)
            .map_err(|()| "invalid HTTP method".to_string())?;
        request
            .set_scheme(Some(&Scheme::Https))
            .map_err(|()| "invalid HTTP scheme".to_string())?;
        request
            .set_authority(Some(authority))
            .map_err(|()| format!("invalid authority '{authority}'"))?;
        request
            .set_path_with_query(Some(path))
            .map_err(|()| format!("invalid path '{path}'"))?;

        let response = client::send(request)
            .await
            .map_err(|err| format!("HTTP request failed: {err:?}"))?;
        let status = response.get_status_code();
        let (body, _trailers) = self::wasi::http::types::Response::consume_body(response, res_rx);
        let bytes = body.collect().await;
        Ok((status, bytes))
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod wasi_http {
    pub async fn get_bytes(_authority: &str, _path: &str) -> Result<(u16, Vec<u8>), String> {
        Err("HTTP skin lookup is only available inside the Pumpkin Wasm runtime".to_string())
    }
}

/// Validates a Minecraft username (`[A-Za-z0-9_]{1,16}`).
pub fn is_valid_username(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 16
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Parses the UUID (`id`) from `https://api.mojang.com/users/profiles/minecraft/<name>`.
pub fn parse_profile_uuid_response(body: &[u8]) -> Result<(String, String), String> {
    let json: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid Mojang profile JSON: {e}"))?;
    let id = json
        .get("id")
        .and_then(serde_json::Value::as_str)
        .filter(|s| s.len() == 32)
        .ok_or_else(|| "Mojang profile response missing UUID".to_string())?;
    let name = json
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    Ok((id.to_string(), name))
}

/// Parses signed `textures` property from
/// `https://sessionserver.mojang.com/session/minecraft/profile/<uuid>?unsigned=false`.
pub fn parse_session_profile_response(body: &[u8]) -> Result<SkinData, String> {
    let json: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid session profile JSON: {e}"))?;
    let uuid = json
        .get("id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let name = json
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let props = json
        .get("properties")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "session profile missing 'properties'".to_string())?;
    for prop in props {
        if prop.get("name").and_then(serde_json::Value::as_str) == Some("textures") {
            let value = prop
                .get("value")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "textures property missing value".to_string())?
                .to_string();
            let signature = prop
                .get("signature")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            return Ok(SkinData {
                name,
                uuid,
                value: Some(value),
                signature,
                texture: None,
                slim: None,
            });
        }
    }
    Err("session profile has no 'textures' property".to_string())
}

/// Fetches a signed player skin from Mojang by username.
pub async fn fetch_skin_by_username(username: &str) -> Result<SkinData, String> {
    if !is_valid_username(username) {
        return Err(format!("invalid Minecraft username '{username}'"));
    }
    let profile_path = format!("/users/profiles/minecraft/{username}");
    let (status, body) = wasi_http::get_bytes("api.mojang.com", &profile_path).await?;
    if status == 404 || status == 204 {
        return Err(format!("Mojang user '{username}' was not found"));
    }
    if status != 200 {
        return Err(format!("Mojang API returned HTTP {status}"));
    }
    let (uuid, canonical_name) = parse_profile_uuid_response(&body)?;

    let session_path = format!("/session/minecraft/profile/{uuid}?unsigned=false");
    let (status, body) = wasi_http::get_bytes("sessionserver.mojang.com", &session_path).await?;
    if status != 200 {
        return Err(format!("Mojang session server returned HTTP {status}"));
    }
    let mut skin = parse_session_profile_response(&body)?;
    if skin.name.is_none() && !canonical_name.is_empty() {
        skin.name = Some(canonical_name);
    }
    Ok(skin)
}

/// Parses skin UUIDs from `GET https://api.mineskin.org/v2/skins`.
pub fn parse_mineskin_list_response(body: &[u8]) -> Result<Vec<String>, String> {
    let json: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid MineSkin list JSON: {e}"))?;
    let skins = json
        .get("skins")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "MineSkin list response missing 'skins'".to_string())?;
    let uuids = skins
        .iter()
        .filter_map(|entry| entry.get("uuid").and_then(serde_json::Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    Ok(uuids)
}

/// Parses signed Mojang texture data from `GET https://api.mineskin.org/v2/skins/<uuid>`.
pub fn parse_mineskin_detail_response(body: &[u8]) -> Result<SkinData, String> {
    let json: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid MineSkin detail JSON: {e}"))?;
    let skin = json
        .get("skin")
        .ok_or_else(|| "MineSkin detail response missing 'skin'".to_string())?;
    let uuid = skin
        .get("uuid")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let name = skin
        .get("name")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let data = skin
        .get("texture")
        .and_then(|t| t.get("data"))
        .ok_or_else(|| "MineSkin detail response missing 'texture.data'".to_string())?;
    let value = data
        .get("value")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "MineSkin texture missing 'value'".to_string())?
        .to_string();
    let signature = data
        .get("signature")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(SkinData {
        name,
        uuid,
        value: Some(value),
        signature,
        texture: None,
        slim: None,
    })
}

/// Fetches a random real Minecraft player skin from MineSkin's public skin database.
pub async fn fetch_random_mineskin(seed_a: u64, seed_b: u64) -> Result<SkinData, String> {
    let cursor = format!("{seed_a:016x}{seed_b:016x}");
    let list_path = format!("/v2/skins?after={cursor}&size=32");
    let (status, body) = wasi_http::get_bytes("api.mineskin.org", &list_path).await?;
    if status != 200 {
        return Err(format!("MineSkin list returned HTTP {status}"));
    }
    let mut uuids = parse_mineskin_list_response(&body)?;
    if uuids.is_empty() {
        let (status, body) = wasi_http::get_bytes("api.mineskin.org", "/v2/skins?size=32").await?;
        if status != 200 {
            return Err(format!("MineSkin fallback list returned HTTP {status}"));
        }
        uuids = parse_mineskin_list_response(&body)?;
    }
    if uuids.is_empty() {
        return Err("MineSkin returned no public skins".to_string());
    }
    let chosen = &uuids[(seed_a as usize) % uuids.len()];
    let detail_path = format!("/v2/skins/{chosen}");
    let (status, body) = wasi_http::get_bytes("api.mineskin.org", &detail_path).await?;
    if status != 200 {
        return Err(format!("MineSkin detail returned HTTP {status}"));
    }
    parse_mineskin_detail_response(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_usernames() {
        assert!(is_valid_username("Notch"));
        assert!(is_valid_username("Alex_123"));
        assert!(!is_valid_username(""));
        assert!(!is_valid_username("bad name"));
        assert!(!is_valid_username("aaaaaaaaaaaaaaaaa"));
    }

    #[test]
    fn parses_mojang_responses() {
        let profile = br#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch"}"#;
        let (uuid, name) = parse_profile_uuid_response(profile).expect("profile");
        assert_eq!(uuid, "069a79f444e94726a5befca90e38aaf5");
        assert_eq!(name, "Notch");

        let session = br#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch","properties":[{"name":"textures","value":"BASE64VAL","signature":"SIG123"}]}"#;
        let skin = parse_session_profile_response(session).expect("session");
        assert_eq!(skin.name.as_deref(), Some("Notch"));
        assert_eq!(skin.value.as_deref(), Some("BASE64VAL"));
        assert_eq!(skin.signature.as_deref(), Some("SIG123"));
    }

    #[test]
    fn parses_mineskin_responses() {
        let list = br#"{"success":true,"skins":[{"uuid":"fa47969811e743929a7efc8f9a544039","name":"skin1"}]}"#;
        let uuids = parse_mineskin_list_response(list).expect("list");
        assert_eq!(uuids, vec!["fa47969811e743929a7efc8f9a544039"]);

        let detail = br#"{"success":true,"skin":{"uuid":"fa47969811e743929a7efc8f9a544039","name":"skin1","texture":{"data":{"value":"VAL123","signature":"SIG456"}}}}"#;
        let skin = parse_mineskin_detail_response(detail).expect("detail");
        assert_eq!(skin.name.as_deref(), Some("skin1"));
        assert_eq!(
            skin.uuid.as_deref(),
            Some("fa47969811e743929a7efc8f9a544039")
        );
        assert_eq!(skin.value.as_deref(), Some("VAL123"));
        assert_eq!(skin.signature.as_deref(), Some("SIG456"));
    }
}
