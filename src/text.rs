//! Rich text formatting parser supporting legacy `&`/`§` codes, hex (`&#RRGGBB` / `<#RRGGBB>`),
//! MiniMessage-style `<gradient:#a:#b>...</gradient>`, and style tags (`<bold>`, `<italic>`, etc.).

use pumpkin_plugin_api::text::TextComponent;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Style {
    color: Option<(u8, u8, u8)>,
    bold: bool,
    italic: bool,
    underlined: bool,
    strikethrough: bool,
    obfuscated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub color: Option<(u8, u8, u8)>,
    pub bold: bool,
    pub italic: bool,
    pub underlined: bool,
    pub strikethrough: bool,
    pub obfuscated: bool,
}

fn legacy_color(ch: char) -> Option<(u8, u8, u8)> {
    match ch.to_ascii_lowercase() {
        '0' => Some((0x00, 0x00, 0x00)),
        '1' => Some((0x00, 0x00, 0xAA)),
        '2' => Some((0x00, 0xAA, 0x00)),
        '3' => Some((0x00, 0xAA, 0xAA)),
        '4' => Some((0xAA, 0x00, 0x00)),
        '5' => Some((0xAA, 0x00, 0xAA)),
        '6' => Some((0xFF, 0xAA, 0x00)),
        '7' => Some((0xAA, 0xAA, 0xAA)),
        '8' => Some((0x55, 0x55, 0x55)),
        '9' => Some((0x55, 0x55, 0xFF)),
        'a' => Some((0x55, 0xFF, 0x55)),
        'b' => Some((0x55, 0xFF, 0xFF)),
        'c' => Some((0xFF, 0x55, 0x55)),
        'd' => Some((0xFF, 0x55, 0xFF)),
        'e' => Some((0xFF, 0xFF, 0x55)),
        'f' => Some((0xFF, 0xFF, 0xFF)),
        _ => None,
    }
}

fn named_color(name: &str) -> Option<(u8, u8, u8)> {
    match name.to_ascii_lowercase().as_str() {
        "black" => Some((0x00, 0x00, 0x00)),
        "dark_blue" => Some((0x00, 0x00, 0xAA)),
        "dark_green" => Some((0x00, 0xAA, 0x00)),
        "dark_aqua" => Some((0x00, 0xAA, 0xAA)),
        "dark_red" => Some((0xAA, 0x00, 0x00)),
        "dark_purple" => Some((0xAA, 0x00, 0xAA)),
        "gold" => Some((0xFF, 0xAA, 0x00)),
        "gray" | "grey" => Some((0xAA, 0xAA, 0xAA)),
        "dark_gray" | "dark_grey" => Some((0x55, 0x55, 0x55)),
        "blue" => Some((0x55, 0x55, 0xFF)),
        "green" => Some((0x55, 0xFF, 0x55)),
        "aqua" => Some((0x55, 0xFF, 0xFF)),
        "red" => Some((0xFF, 0x55, 0x55)),
        "light_purple" | "pink" => Some((0xFF, 0x55, 0xFF)),
        "yellow" => Some((0xFF, 0xFF, 0x55)),
        "white" => Some((0xFF, 0xFF, 0xFF)),
        _ => None,
    }
}

fn parse_hex(raw: &str) -> Option<(u8, u8, u8)> {
    let hex = raw.strip_prefix('#').unwrap_or(raw);
    if hex.len() != 6 {
        return None;
    }
    let val = u32::from_str_radix(hex, 16).ok()?;
    Some(((val >> 16) as u8, (val >> 8) as u8, val as u8))
}

fn parse_tag_color(raw: &str) -> Option<(u8, u8, u8)> {
    parse_hex(raw).or_else(|| named_color(raw))
}

fn lerp_stops(stops: &[(u8, u8, u8)], t: f32) -> (u8, u8, u8) {
    if stops.is_empty() {
        return (255, 255, 255);
    }
    if stops.len() == 1 {
        return stops[0];
    }
    let t = t.clamp(0.0, 1.0);
    let scaled = t * (stops.len() - 1) as f32;
    let idx = (scaled.floor() as usize).min(stops.len() - 2);
    let local = scaled - idx as f32;
    let (r1, g1, b1) = stops[idx];
    let (r2, g2, b2) = stops[idx + 1];
    let lerp = |a: u8, b: u8| -> u8 {
        (f32::from(a) + (f32::from(b) - f32::from(a)) * local)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (lerp(r1, r2), lerp(g1, g2), lerp(b1, b2))
}

fn flush_buf(
    out: &mut Vec<Span>,
    buf: &mut String,
    style: &Style,
    gradient: &Option<Vec<(u8, u8, u8)>>,
) {
    if buf.is_empty() {
        return;
    }
    let text = std::mem::take(buf);
    if let Some(stops) = gradient {
        let chars: Vec<char> = text.chars().collect();
        let denom = (chars.len().saturating_sub(1)).max(1) as f32;
        for (i, ch) in chars.into_iter().enumerate() {
            out.push(Span {
                text: ch.to_string(),
                color: Some(lerp_stops(stops, i as f32 / denom)),
                bold: style.bold,
                italic: style.italic,
                underlined: style.underlined,
                strikethrough: style.strikethrough,
                obfuscated: style.obfuscated,
            });
        }
    } else {
        out.push(Span {
            text,
            color: style.color,
            bold: style.bold,
            italic: style.italic,
            underlined: style.underlined,
            strikethrough: style.strikethrough,
            obfuscated: style.obfuscated,
        });
    }
}

/// Parses formatted text into styled spans.
pub fn parse_spans(input: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut style = Style::default();
    let mut gradient: Option<Vec<(u8, u8, u8)>> = None;
    let mut i = 0;

    while i < input.len() {
        let rest = &input[i..];

        // Legacy hex: &#RRGGBB or §#RRGGBB
        if (rest.starts_with("&#") || rest.starts_with("§#")) && rest.len() >= 8 {
            let prefix_len = if rest.starts_with("§") {
                '§'.len_utf8() + 1
            } else {
                2
            };
            if let Some(hex_slice) = input.get(i + prefix_len..i + prefix_len + 6)
                && let Some(rgb) = parse_hex(hex_slice)
            {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                gradient = None;
                style = Style {
                    color: Some(rgb),
                    ..Style::default()
                };
                i += prefix_len + 6;
                continue;
            }
        }

        // Legacy code: &X or §X
        if let Some(after) = rest.strip_prefix('&').or_else(|| rest.strip_prefix('§'))
            && let Some(ch) = after.chars().next()
        {
            let step = rest.len() - after.len() + ch.len_utf8();
            if let Some(rgb) = legacy_color(ch) {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                gradient = None;
                style = Style {
                    color: Some(rgb),
                    ..Style::default()
                };
                i += step;
                continue;
            }
            match ch.to_ascii_lowercase() {
                'l' => {
                    flush_buf(&mut out, &mut buf, &style, &gradient);
                    style.bold = true;
                    i += step;
                    continue;
                }
                'o' => {
                    flush_buf(&mut out, &mut buf, &style, &gradient);
                    style.italic = true;
                    i += step;
                    continue;
                }
                'n' => {
                    flush_buf(&mut out, &mut buf, &style, &gradient);
                    style.underlined = true;
                    i += step;
                    continue;
                }
                'm' => {
                    flush_buf(&mut out, &mut buf, &style, &gradient);
                    style.strikethrough = true;
                    i += step;
                    continue;
                }
                'k' => {
                    flush_buf(&mut out, &mut buf, &style, &gradient);
                    style.obfuscated = true;
                    i += step;
                    continue;
                }
                'r' => {
                    flush_buf(&mut out, &mut buf, &style, &gradient);
                    gradient = None;
                    style = Style::default();
                    i += step;
                    continue;
                }
                _ => {}
            }
        }

        // MiniMessage-style tag: <...>
        if rest.starts_with('<')
            && let Some(end) = rest.find('>')
        {
            let tag = &rest[1..end];
            let lower = tag.to_ascii_lowercase();
            let consumed = end + 1;

            if let Some(spec) = lower.strip_prefix("gradient:") {
                let stops: Vec<(u8, u8, u8)> =
                    spec.split(':').filter_map(parse_tag_color).collect();
                if stops.len() >= 2 {
                    flush_buf(&mut out, &mut buf, &style, &gradient);
                    // Handle explicit </gradient> slice together so color stops span the full text.
                    let after_tag = &input[i + consumed..];
                    if let Some(close_rel) = after_tag.to_ascii_lowercase().find("</gradient>") {
                        let inner = &after_tag[..close_rel];
                        let plain_chars: Vec<char> = inner.chars().collect();
                        let denom = plain_chars.len().saturating_sub(1).max(1) as f32;
                        for (idx, ch) in plain_chars.into_iter().enumerate() {
                            out.push(Span {
                                text: ch.to_string(),
                                color: Some(lerp_stops(&stops, idx as f32 / denom)),
                                bold: style.bold,
                                italic: style.italic,
                                underlined: style.underlined,
                                strikethrough: style.strikethrough,
                                obfuscated: style.obfuscated,
                            });
                        }
                        i += consumed + close_rel + "</gradient>".len();
                        continue;
                    }
                    gradient = Some(stops);
                    i += consumed;
                    continue;
                }
            } else if lower == "/gradient" {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                gradient = None;
                i += consumed;
                continue;
            } else if let Some(rgb) = parse_tag_color(tag) {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                gradient = None;
                style.color = Some(rgb);
                i += consumed;
                continue;
            } else if lower == "reset"
                || lower == "/color"
                || lower.strip_prefix('/').and_then(parse_tag_color).is_some()
            {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                gradient = None;
                if lower == "reset" {
                    style = Style::default();
                } else {
                    style.color = None;
                }
                i += consumed;
                continue;
            } else if lower == "bold" || lower == "b" {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                style.bold = true;
                i += consumed;
                continue;
            } else if lower == "/bold" || lower == "/b" {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                style.bold = false;
                i += consumed;
                continue;
            } else if lower == "italic" || lower == "i" {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                style.italic = true;
                i += consumed;
                continue;
            } else if lower == "/italic" || lower == "/i" {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                style.italic = false;
                i += consumed;
                continue;
            } else if lower == "underlined" || lower == "u" {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                style.underlined = true;
                i += consumed;
                continue;
            } else if lower == "/underlined" || lower == "/u" {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                style.underlined = false;
                i += consumed;
                continue;
            } else if lower == "strikethrough" || lower == "st" {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                style.strikethrough = true;
                i += consumed;
                continue;
            } else if lower == "/strikethrough" || lower == "/st" {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                style.strikethrough = false;
                i += consumed;
                continue;
            } else if lower == "obfuscated" || lower == "obf" {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                style.obfuscated = true;
                i += consumed;
                continue;
            } else if lower == "/obfuscated" || lower == "/obf" {
                flush_buf(&mut out, &mut buf, &style, &gradient);
                style.obfuscated = false;
                i += consumed;
                continue;
            }
        }

        let ch = rest.chars().next().expect("non-empty slice");
        buf.push(ch);
        i += ch.len_utf8();
    }

    flush_buf(&mut out, &mut buf, &style, &gradient);
    out
}

/// Converts styled spans to a standard Minecraft JSON text component.
pub fn to_json_value(input: &str) -> serde_json::Value {
    let spans = parse_spans(input);
    let extra: Vec<serde_json::Value> = spans
        .into_iter()
        .map(|span| {
            let mut obj = serde_json::Map::new();
            obj.insert("text".to_string(), serde_json::Value::String(span.text));
            if let Some((r, g, b)) = span.color {
                obj.insert(
                    "color".to_string(),
                    serde_json::Value::String(format!("#{r:02x}{g:02x}{b:02x}")),
                );
            }
            if span.bold {
                obj.insert("bold".to_string(), serde_json::Value::Bool(true));
            }
            if span.italic {
                obj.insert("italic".to_string(), serde_json::Value::Bool(true));
            }
            if span.underlined {
                obj.insert("underlined".to_string(), serde_json::Value::Bool(true));
            }
            if span.strikethrough {
                obj.insert("strikethrough".to_string(), serde_json::Value::Bool(true));
            }
            if span.obfuscated {
                obj.insert("obfuscated".to_string(), serde_json::Value::Bool(true));
            }
            serde_json::Value::Object(obj)
        })
        .collect();
    serde_json::json!({ "text": "", "extra": extra })
}

fn push_json_escaped(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Streams styled spans directly into a Minecraft JSON text component string.
pub fn to_json_string(input: &str) -> String {
    use std::fmt::Write as _;

    let spans = parse_spans(input);
    let mut out = String::with_capacity(input.len() + 32);
    out.push_str("{\"text\":\"\",\"extra\":[");
    for (idx, span) in spans.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"text\":");
        push_json_escaped(&mut out, &span.text);
        if let Some((r, g, b)) = span.color {
            let _ = write!(out, ",\"color\":\"#{r:02x}{g:02x}{b:02x}\"");
        }
        if span.bold {
            out.push_str(",\"bold\":true");
        }
        if span.italic {
            out.push_str(",\"italic\":true");
        }
        if span.underlined {
            out.push_str(",\"underlined\":true");
        }
        if span.strikethrough {
            out.push_str(",\"strikethrough\":true");
        }
        if span.obfuscated {
            out.push_str(",\"obfuscated\":true");
        }
        out.push('}');
    }
    out.push_str("]}");
    out
}

/// Converts a formatted string (legacy codes, hex, gradients, style tags) into a [`TextComponent`].
pub fn format(input: &str) -> TextComponent {
    let json = to_json_string(input);
    TextComponent::from_json(&json).unwrap_or_else(|_| TextComponent::text(input))
}

/// Converts our formatting into legacy `§` / JSON-friendly text for SimpleHolograms IPC.
/// SimpleHolograms uses `TextComponent::from_legacy_string`, so we rewrite `&` codes to `§`
/// and approximate hex/gradient tags cleanly while preserving legacy codes.
pub fn to_hologram_text(input: &str) -> String {
    let spans = parse_spans(input);
    let mut out = String::new();
    for span in spans {
        if let Some((r, g, b)) = span.color {
            // Minecraft legacy hex format supported by many parsers: §x§R§R§G§G§B§B,
            // or nearest standard code when pure named color matches.
            if let Some(code) = exact_legacy_code(r, g, b) {
                out.push('§');
                out.push(code);
            } else {
                out.push('§');
                out.push('x');
                for ch in format!("{r:02x}{g:02x}{b:02x}").chars() {
                    out.push('§');
                    out.push(ch);
                }
            }
        }
        if span.bold {
            out.push_str("§l");
        }
        if span.italic {
            out.push_str("§o");
        }
        if span.underlined {
            out.push_str("§n");
        }
        if span.strikethrough {
            out.push_str("§m");
        }
        if span.obfuscated {
            out.push_str("§k");
        }
        out.push_str(&span.text);
    }
    out
}

fn exact_legacy_code(r: u8, g: u8, b: u8) -> Option<char> {
    let code = match (r, g, b) {
        (0x00, 0x00, 0x00) => '0',
        (0x00, 0x00, 0xAA) => '1',
        (0x00, 0xAA, 0x00) => '2',
        (0x00, 0xAA, 0xAA) => '3',
        (0xAA, 0x00, 0x00) => '4',
        (0xAA, 0x00, 0xAA) => '5',
        (0xFF, 0xAA, 0x00) => '6',
        (0xAA, 0xAA, 0xAA) => '7',
        (0x55, 0x55, 0x55) => '8',
        (0x55, 0x55, 0xFF) => '9',
        (0x55, 0xFF, 0x55) => 'a',
        (0x55, 0xFF, 0xFF) => 'b',
        (0xFF, 0x55, 0x55) => 'c',
        (0xFF, 0x55, 0xFF) => 'd',
        (0xFF, 0xFF, 0x55) => 'e',
        (0xFF, 0xFF, 0xFF) => 'f',
        _ => return None,
    };
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_legacy_and_hex_codes() {
        let spans = parse_spans("&aHello &#ff0088&lWorld");
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].text, "Hello ");
        assert_eq!(spans[0].color, Some((0x55, 0xFF, 0x55)));
        assert_eq!(spans[1].text, "World");
        assert_eq!(spans[1].color, Some((0xFF, 0x00, 0x88)));
        assert!(spans[1].bold);
    }

    #[test]
    fn parses_gradient_tags() {
        let spans = parse_spans("<gradient:#000000:#ffffff>ABC</gradient>");
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].color, Some((0, 0, 0)));
        assert_eq!(spans[1].color, Some((128, 128, 128)));
        assert_eq!(spans[2].color, Some((255, 255, 255)));
    }

    #[test]
    fn parses_bold_reset_and_named_colors() {
        let spans = parse_spans("<gold><bold>Shop</bold></gold> Plain");
        assert_eq!(spans[0].text, "Shop");
        assert_eq!(spans[0].color, Some((0xFF, 0xAA, 0x00)));
        assert!(spans[0].bold);
        assert_eq!(spans[1].text, " Plain");
        assert!(!spans[1].bold);
    }

    #[test]
    fn streaming_json_matches_value_ast() {
        let samples = [
            "",
            "Plain text",
            "&aHello &#ff0088&lWorld",
            "<gradient:#000000:#ffffff>ABC</gradient>",
            "<gold><bold><italic><underlined><strikethrough><obfuscated>All</obfuscated></strikethrough></underlined></italic></bold></gold>",
            "Quotes \"here\" and \\backslash\\ and \n\r\t\u{08}\u{0c}\u{01} ctrl",
            "&cUnicode: café 🚀 ★",
        ];
        for sample in samples {
            let expected = to_json_value(sample);
            let streamed = to_json_string(sample);
            let parsed: serde_json::Value = serde_json::from_str(&streamed).unwrap_or_else(|e| {
                panic!("invalid JSON for {sample:?}: {e}\n{streamed}");
            });
            assert_eq!(parsed, expected, "mismatch for {sample:?}");
        }
    }
}
