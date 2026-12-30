# SimpleNPC

It's an NPC plugin.

It adds customizable NPC to your server:
- choose player NPC or any mob you can think of
- tired of choosing a skin? randomize it (for player npc)
- change NPC's armor, main-hand, off-hand, with GUI or commands.
- change it's poses (standing, sitting, laying...)
- player tracking
- click actions: left click, right click
- trigger: console commands, player commands, player as OP commands, chat messages, server transfer
- scale-able entity
- per-npc permission and cooldown

With [SimpleHolograms](https://market.pumpkinmc.org/plugin/cRxBp6gF-simpleholograms) it allows you to:
- Unlimited Multi-line nametag: stack titles & subtitles with full color-code support (hex, gradient, legacy) and style formatting.
- Display Entity Scaling: Scale the hologram height offset, billboard (center, fixed, vertical, horizontal), background color (ARGB hex or transparent), text-shadow, and see-through mode per NPC, automatically.
- Pose aware: auto-height name depending on NPC pose.
- Floating items, blocks, placeholders & animations.
- Automatic lifecycle sync: everything related to the NPC follows it cleanly, delete or move...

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
| `/npc help [edit\|appearance\|lines\|behavior]` | Show interactive categorized help |
| `/npc reload` | Reload `config.yml` and `npcs.yml` |

### Editing (`/npc edit`)

- **Appearance**: `type <entity>`, `scale <0.0625..16|default>`, `rename <name...|off>`, `skin set <username|random>`, `skin clear`, `skin raw <value> [signature]`, `skin layer <part> <on|off>`, `pose <pose>`, `glow <on|off|color>`, `equip [gui|clear|<slot> [clear]]`, `movehere`
- **Lines**: `line add <text...>`, `line set <line#> <text...>`, `line remove <line#>`, `line clear`, `line scale <num>`, `line offset <num>`, `line billboard <mode>`, `line bg <color|transparent|default>`, `line shadow <on|off>`, `line seethrough <on|off>`
- **Behavior**: `look <player [range]|still>`, `push <on [strength]|off>`, `action add <right|left|both> <console|player|player_op|message|transfer> <value...>`, `action <list|remove <#>|clear>`, `permission <node|clear>`, `cooldown <ms|default>`
