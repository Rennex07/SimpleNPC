# SimpleNPC

Persistent NPCs for Pumpkin with mannequin skins, 16-color glow outlines, click actions, an equipment chest GUI, and optional SimpleHolograms IPC integration.

## Installation

Built for Pumpkin **0.3.0** (plugin API v0.2, WASIp3). Put `simple_npc.wasm` in the server's `plugins` directory and restart.

The plugin requires `fs.read.data`, `fs.write.data`, and `http.outbound` (for Mojang and MineSkin skin lookups). On a headless server, approve them in `pumpkin.toml`:

```toml
[plugins.overrides.SimpleNPC]
allowed_permissions = ["fs.read.data", "fs.write.data", "http.outbound"]
```

SimpleHolograms is optional at runtime and enables multi-line resizable holograms over IPC when installed. Without it, NPCs fall back to single-line custom names.

## Commands

Root command: `/npc` (alias `/snpc`).

| Command | Description |
| --- | --- |
| `/npc create <name...>` | Create a mannequin NPC at your location (auto-generates a unique ID and selects it) |
| `/npc select [npc\|nearest]` | Select an NPC by ID, display name, or `nearest` |
| `/npc list [page]` | Paginated NPC list with clickable `[Select]` and `[TP]` buttons |
| `/npc del <npc>` | Delete an NPC by ID or display name |
| `/npc info [npc]` | Show details for an NPC (defaults to selected) |
| `/npc tp [npc]` | Teleport to an NPC (defaults to selected) |
| `/npc edit <option> ...` | Edit the currently selected NPC |
| `/npc help [appearance\|lines\|behavior]` | Show interactive categorized help |
| `/npc reload` | Reload `config.yml` and `npcs.yml` |

### Editing (`/npc edit`)

- **Appearance**: `type <entity>`, `rename <name...|off>`, `skin set <username|random>`, `skin clear`, `skin raw <value> [signature]`, `skin layer <part> <on|off>`, `pose <pose>`, `glow <on|off|color>`, `equip [gui|clear|<slot> [clear]]`, `movehere`
- **Lines**: `line add <text...>`, `line set <line#> <text...>`, `line remove <line#>`, `line clear`, `line scale <num>`, `line offset <num>`, `line billboard <mode>`, `line bg <color|transparent|default>`, `line shadow <on|off>`, `line seethrough <on|off>`
- **Behavior**: `look <player [range]|still>`, `push <on [strength]|off>`, `action add <right|left|both> <console|player|player_op|message|transfer> <value...>`, `action <list|remove <#>|clear>`, `permission <node|clear>`, `cooldown <ms|default>`

## Permissions

| Node | Default | Description |
| --- | --- | --- |
| `SimpleNPC:npc.command` | Allow | Access `/npc` |
| `SimpleNPC:npc.admin` | OP Level 3 | Full access to all SimpleNPC commands |
| `SimpleNPC:npc.create` | OP Level 3 | Create NPCs |
| `SimpleNPC:npc.edit` | OP Level 3 | Select and edit NPCs |
| `SimpleNPC:npc.delete` | OP Level 3 | Delete NPCs |
| `SimpleNPC:npc.list` | OP Level 3 | List, inspect, and select NPCs |
| `SimpleNPC:npc.tp` | OP Level 3 | Teleport to NPCs |
| `SimpleNPC:npc.equip` | OP Level 3 | Edit NPC equipment |
| `SimpleNPC:npc.reload` | OP Level 3 | Reload config and NPC data |

## Build

Requires Rust `1.100.0` with the `wasm32-wasip3` target (pinned in `rust-toolchain.toml`).

```sh
rustup target add wasm32-wasip3
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --locked --offline --release --target wasm32-wasip3
```

## License

MIT — see [LICENSE](LICENSE).
