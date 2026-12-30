# SimpleNPC

Add customizable NPCs to your Pumpkin server.

### Features
- **Players or Mobs:** Spawn player NPCs or switch to any supported mob/entity.
- **Skins & Layers:** Use any player's skin, toggle outer skin layers, or randomize a real player skin when you don't want to pick one.
- **Equipment GUI:** Equip armor, main-hand, and off-hand items using a chest GUI or simple commands.
- **Poses, Scale & Glow:** Change poses (`standing`, `crouching`, `sitting`, `sleeping`, `swimming`, `fall_flying`), resize any NPC (`0.0625x`-`16x`), and add 16-color, rainbow, or gradient glow outlines.
- **Player Tracking & Entity Pushback:** Make NPCs look at nearby players or apply entity pushback on contact.
- **Click Actions:** Run actions on left-click, right-click, or both: console commands, player commands, OP commands, chat messages, or server transfers.
- **Access Control:** Set a required permission node and click cooldown per NPC.

### With [SimpleHolograms](https://market.pumpkinmc.org/plugin/cRxBp6gF-simpleholograms)
- **Multi-Line Nametags:** Stack unlimited titles and subtitles with legacy, hex, gradient, and style formatting.
- **Full Styling:** Customize hologram scale, height offset, billboard mode (`center`, `fixed`, `vertical`, `horizontal`), background color (ARGB hex or `transparent`), shadow, and see-through mode per NPC.
- **Pose & Scale Aware:** Nametags automatically adjust height to match the NPC's pose and entity scale.
- **Rich Lines:** Use floating items, blocks, placeholders, and animations right above your NPCs.
- **Auto Sync:** Moving, editing, reloading, or deleting an NPC updates or removes its hologram automatically.

## Commands

Root command: `/npc` (alias `/snpc`).

| Command | Description |
| --- | --- |
| `/npc create <name...>` | Create a player NPC at your location (auto-generates a unique ID and selects it) |
| `/npc select [npc\|nearest]` | Select an NPC by ID, display name, or `nearest` |
| `/npc list [page]` | Paginated NPC list with clickable `[Select]` and `[TP]` buttons |
| `/npc del <npc>` | Delete an NPC by ID or display name |
| `/npc info [npc]` | Show details for an NPC (defaults to selected) |
| `/npc tp [npc]` | Teleport to an NPC (defaults to selected) |
| `/npc edit <option> ...` | Edit the currently selected NPC |
| `/npc help [edit\|appearance\|lines\|behavior]` | Show interactive categorized help |
| `/npc reload` | Reload `config.yml` and `npcs.yml` |

### Editing (`/npc edit`)

- **Appearance**: `type <entity>`, `scale <0.0625..16|default>`, `rename <name...|off>`, `skin set <username|random>`, `skin clear`, `skin raw <value> [signature]`, `skin layer <part> <on|off>`, `pose <pose>`, `glow <on|off|color|rainbow|gradient:<c1>:<c2>>`, `equip [gui|clear|<slot> [clear]]`, `movehere`
- **Lines**: `line add <text...>`, `line set <line#> <text...>`, `line remove <line#>`, `line clear`, `line scale <num>`, `line offset <num>`, `line billboard <mode>`, `line bg <color|transparent|default>`, `line shadow <on|off>`, `line seethrough <on|off>`
- **Behavior**: `look <player [range]|still>`, `push <on [strength]|off>`, `action add <right|left|both> <console|player|player_op|message|transfer> <value...>`, `action <list|remove <#>|clear>`, `permission <node|clear>`, `cooldown <ms|default>`
