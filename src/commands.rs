//! `/npc` (alias `/snpc`) command tree, tab completion, clickable list, interactive help,
//! and equipment GUI.

use pumpkin_plugin_api::command::{
    Arg, ArgumentType, Command, CommandError, CommandNode, CommandSender, CommandSuggestion,
    CommandSuggestions, ConsumedArgs, StringType, SuggestionRequest,
};
use pumpkin_plugin_api::commands::{CommandHandler, CommandSuggestionHandler};
use pumpkin_plugin_api::gui::Gui;
use pumpkin_plugin_api::text::TextComponent;
use pumpkin_plugin_api::{ItemStack, Player, Screen, Server};

use crate::data::{
    ACTION_KINDS, ACTION_TRIGGERS, ALL_SKIN_LAYERS, ActionKind, ActionTrigger, BILLBOARD_MODES,
    COMMON_ENTITY_TYPES, DEFAULT_PUSH_STRENGTH, EquipSlot, GLOW_COLORS, Location, MAX_ENTITY_SCALE,
    MIN_ENTITY_SCALE, NpcAction, NpcData, POSES, SKIN_LAYERS, SkinData, is_valid_glow_spec,
    normalize_entity_type_name, parse_entity_type, parse_host_port, parse_pose,
    parse_skin_layer_bit,
};
use crate::runtime::{self, State};
use crate::{PLUGIN_NAME, http, text, yaml};

fn send(sender: &CommandSender, message: &str) {
    sender.send_message(text::format(message));
}

fn send_component(sender: &CommandSender, comp: TextComponent) {
    sender.send_message(comp);
}

fn ok(sender: &CommandSender, message: &str) {
    send(sender, &format!("&a[SimpleNPC] &f{message}"));
}

fn err(sender: &CommandSender, message: &str) {
    send(sender, &format!("&c[SimpleNPC] {message}"));
}

async fn permitted(sender: &CommandSender, perm: &str) -> bool {
    sender.has_permission(format!("{PLUGIN_NAME}:{perm}")).await
        || sender
            .has_permission(format!("{PLUGIN_NAME}:npc.admin"))
            .await
}

fn arg_str(args: &ConsumedArgs, key: &str) -> Option<String> {
    match args.get_value(key) {
        Arg::Simple(s) | Arg::Msg(s) if !s.is_empty() => Some(s),
        _ => None,
    }
}

fn sender_key(sender: &CommandSender) -> String {
    if let Some(player) = sender.as_player() {
        let id = player.get_id();
        format!("{:016x}{:016x}", id.high, id.low)
    } else {
        "console".to_string()
    }
}

fn current_player_location(player: &Player) -> Location {
    let (x, y, z) = player.get_position();
    let world = player.get_world();
    Location::new(
        world.get_id(),
        x,
        y,
        z,
        player.get_yaw(),
        player.get_pitch(),
    )
    .in_dimension(world.get_dimension())
}

fn require_selected_npc(sender: &CommandSender) -> Option<NpcData> {
    let key = sender_key(sender);
    let selected = runtime::with_state(|s| s.selected_npc(&key).cloned());
    if selected.is_none() {
        err(
            sender,
            "No NPC selected. Use &e/npc select <id>&c or &e/npc select nearest&c first.",
        );
    }
    selected
}

fn resolve_target_npc(sender: &CommandSender, args: &ConsumedArgs) -> Option<NpcData> {
    if let Some(id) = arg_str(args, "id") {
        let npc = runtime::with_state(|s| s.find_npc(&id).cloned());
        if npc.is_none() {
            err(sender, &format!("NPC '{id}' not found."));
        }
        npc
    } else {
        require_selected_npc(sender)
    }
}

fn word_start(input: &str) -> usize {
    input
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8())
}

fn filter_candidates(candidates: Vec<String>, prefix: &str) -> Vec<String> {
    if prefix.is_empty() {
        return candidates;
    }
    let lower = prefix.to_ascii_lowercase();
    candidates
        .into_iter()
        .filter(|item| item.to_ascii_lowercase().starts_with(&lower))
        .collect()
}

#[derive(Clone, Copy)]
enum Suggest {
    NpcId,
    NpcIdOrNearest,
    ListPage,
    EntityType,
    Rename,
    SkinTarget,
    GlowColor,
    LookRange,
    PushStrength,
    LineNumber { include_next: bool },
    ActionNumber,
    EntityScale,
    Scale,
    Offset,
    Background,
    Permission,
    Cooldown,
}

fn plain_display_name(npc: &NpcData) -> Option<String> {
    npc.display_name.as_deref().and_then(|raw| {
        let plain: String = text::parse_spans(raw).into_iter().map(|s| s.text).collect();
        let trimmed = plain.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    })
}

fn npc_target_suggestions(include_nearest: bool) -> Vec<String> {
    let mut opts = Vec::new();
    if include_nearest {
        opts.push("nearest".to_string());
    }
    runtime::with_state(|s| {
        for npc in s.npcs.values() {
            opts.push(npc.id.clone());
            if let Some(name) = plain_display_name(npc)
                && !opts
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&name))
            {
                opts.push(name);
            }
        }
    });
    opts
}

impl CommandSuggestionHandler for Suggest {
    async fn suggest(
        &self,
        sender: CommandSender,
        server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        let input = &request.remaining;
        let is_greedy_target = matches!(self, Self::NpcId | Self::NpcIdOrNearest);
        let start = if is_greedy_target {
            0
        } else {
            word_start(input)
        };
        let prefix = &input[start..];

        let candidates: Vec<String> = match self {
            Self::NpcId => npc_target_suggestions(false),
            Self::NpcIdOrNearest => npc_target_suggestions(true),
            Self::ListPage => {
                let total = runtime::with_state(|s| s.npcs.len());
                let pages = total.div_ceil(8).max(1);
                (1..=pages).map(|p| p.to_string()).collect()
            }
            Self::EntityType => COMMON_ENTITY_TYPES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            Self::Rename => vec!["off".to_string(), "hide".to_string()],
            Self::SkinTarget => {
                let mut opts = vec!["random".to_string()];
                for player in server.get_all_players() {
                    let name = player.get_name();
                    if !opts
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(&name))
                    {
                        opts.push(name);
                    }
                }
                runtime::with_state(|s| {
                    for cached in s.skin_cache.values() {
                        if let Some(name) = &cached.name
                            && !opts
                                .iter()
                                .any(|existing| existing.eq_ignore_ascii_case(name))
                        {
                            opts.push(name.clone());
                        }
                    }
                });
                opts
            }
            Self::GlowColor => {
                let mut opts = vec![
                    "on".to_string(),
                    "off".to_string(),
                    "rainbow".to_string(),
                    "gradient:red:gold:yellow".to_string(),
                    "gradient:aqua:blue:dark_purple".to_string(),
                    "gradient:green:aqua:white".to_string(),
                ];
                opts.extend(GLOW_COLORS.iter().map(|s| (*s).to_string()));
                opts
            }
            Self::LookRange => ["default", "4", "8", "12", "16"]
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            Self::PushStrength => ["default", "0.3", "0.45", "0.7", "1.0"]
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            Self::LineNumber { include_next } => {
                let key = sender_key(&sender);
                let count =
                    runtime::with_state(|s| s.selected_npc(&key).map_or(0, |npc| npc.lines.len()));
                let max = if *include_next { count + 1 } else { count };
                (1..=max).map(|i| i.to_string()).collect()
            }
            Self::ActionNumber => {
                let key = sender_key(&sender);
                let count = runtime::with_state(|s| {
                    s.selected_npc(&key).map_or(0, |npc| npc.actions.len())
                });
                (1..=count).map(|i| i.to_string()).collect()
            }
            Self::EntityScale => ["default", "0.5", "0.75", "1.0", "1.5", "2.0", "3.0"]
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            Self::Scale => ["0.5", "0.75", "1.0", "1.25", "1.5", "2.0"]
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            Self::Offset => ["1.8", "2.0", "2.35", "2.5", "3.0"]
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            Self::Background => [
                "default",
                "transparent",
                "#40000000",
                "#80000000",
                "#00000000",
            ]
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
            Self::Permission => vec!["clear".to_string()],
            Self::Cooldown => ["default", "0", "250", "500", "1000", "3000", "5000"]
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        };

        let values = filter_candidates(candidates, prefix);
        CommandSuggestions {
            start: request.start + start as u32,
            length: (input.len() - start) as u32,
            values: values
                .into_iter()
                .map(|value| CommandSuggestion {
                    value,
                    tooltip: None,
                })
                .collect(),
        }
    }
}

#[derive(Clone, Copy)]
enum HelpPage {
    Main,
    Edit,
    Appearance,
    Lines,
    Behavior,
}

#[derive(Clone, Copy)]
enum Handler {
    Help(HelpPage),
    List,
    Info,
    Create,
    Delete,
    Select,
    SelectNearest,
    Tp,
    Reload,
    EditMoveHere,
    EditType,
    EditScale,
    EditScaleDefault,
    EditRename,
    EditRenameOff,
    EditSkinSet,
    EditSkinSetRandom,
    EditSkinClear,
    EditSkinRaw,
    EditSkinLayer {
        layer: &'static str,
        enabled: bool,
    },
    EditLookPlayer,
    EditLookStill,
    EditPose(&'static str),
    EditGlow,
    EditGlowToggle(bool),
    EditPushOn,
    EditPushOff,
    EditEquipGui,
    EditEquipClearAll,
    EditEquipSlot {
        slot: EquipSlot,
        clear: bool,
    },
    EditLineAdd,
    EditLineSet,
    EditLineRemove,
    EditLineClear,
    EditLineScale,
    EditLineOffset,
    EditLineBillboard(&'static str),
    EditLineBg,
    EditLineShadow(bool),
    EditLineSeeThrough(bool),
    EditActionList,
    EditActionClear,
    EditActionRemove,
    EditActionAdd {
        trigger: &'static str,
        kind: &'static str,
    },
    EditPermission,
    EditPermissionClear,
    EditCooldown,
    EditCooldownDefault,
}

impl CommandHandler for Handler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> pumpkin_plugin_api::Result<i32, CommandError> {
        let (sender, server, args) = (&sender, &server, &args);
        match *self {
            Self::Help(page) => {
                show_help(sender, page);
                Ok(0)
            }
            Self::List => cmd_list(sender, args).await,
            Self::Info => cmd_info(sender, args).await,
            Self::Create => cmd_create(sender, server, args).await,
            Self::Delete => cmd_delete(sender, server, args).await,
            Self::Select => cmd_select(sender, args).await,
            Self::SelectNearest => cmd_select_nearest(sender).await,
            Self::Tp => cmd_tp(sender, server, args).await,
            Self::Reload => cmd_reload(sender, server).await,
            Self::EditMoveHere => cmd_edit_move_here(sender, server).await,
            Self::EditType => cmd_edit_type(sender, server, args).await,
            Self::EditScale => cmd_edit_scale(sender, server, args).await,
            Self::EditScaleDefault => cmd_edit_scale_default(sender, server).await,
            Self::EditRename => cmd_edit_rename(sender, server, args).await,
            Self::EditRenameOff => cmd_edit_rename_off(sender, server).await,
            Self::EditSkinSet => cmd_edit_skin_set(sender, server, args).await,
            Self::EditSkinSetRandom => cmd_edit_skin_random(sender, server).await,
            Self::EditSkinClear => cmd_edit_skin_clear(sender, server).await,
            Self::EditSkinRaw => cmd_edit_skin_raw(sender, server, args).await,
            Self::EditSkinLayer { layer, enabled } => {
                cmd_edit_skin_layer(sender, server, layer, enabled).await
            }
            Self::EditLookPlayer => cmd_edit_look(sender, server, true, args).await,
            Self::EditLookStill => cmd_edit_look(sender, server, false, args).await,
            Self::EditPose(pose) => cmd_edit_pose(sender, server, pose).await,
            Self::EditGlow => cmd_edit_glow(sender, server, args).await,
            Self::EditGlowToggle(on) => cmd_edit_glow_toggle(sender, server, on).await,
            Self::EditPushOn => cmd_edit_push(sender, true, args).await,
            Self::EditPushOff => cmd_edit_push(sender, false, args).await,
            Self::EditEquipGui => cmd_edit_equip_gui(sender).await,
            Self::EditEquipClearAll => cmd_edit_equip_clear_all(sender, server).await,
            Self::EditEquipSlot { slot, clear } => {
                cmd_edit_equip_slot(sender, server, slot, clear).await
            }
            Self::EditLineAdd => cmd_edit_line_add(sender, server, args).await,
            Self::EditLineSet => cmd_edit_line_set(sender, server, args).await,
            Self::EditLineRemove => cmd_edit_line_remove(sender, server, args).await,
            Self::EditLineClear => cmd_edit_line_clear(sender, server).await,
            Self::EditLineScale => cmd_edit_line_scale(sender, server, args).await,
            Self::EditLineOffset => cmd_edit_line_offset(sender, server, args).await,
            Self::EditLineBillboard(mode) => cmd_edit_line_billboard(sender, server, mode).await,
            Self::EditLineBg => cmd_edit_line_bg(sender, server, args).await,
            Self::EditLineShadow(enabled) => cmd_edit_line_shadow(sender, server, enabled).await,
            Self::EditLineSeeThrough(enabled) => {
                cmd_edit_line_seethrough(sender, server, enabled).await
            }
            Self::EditActionList => cmd_edit_action_list(sender).await,
            Self::EditActionClear => cmd_edit_action_clear(sender).await,
            Self::EditActionRemove => cmd_edit_action_remove(sender, args).await,
            Self::EditActionAdd { trigger, kind } => {
                cmd_edit_action_add(sender, trigger, kind, args).await
            }
            Self::EditPermission => cmd_edit_permission(sender, args).await,
            Self::EditPermissionClear => cmd_edit_permission_clear(sender).await,
            Self::EditCooldown => cmd_edit_cooldown(sender, args).await,
            Self::EditCooldownDefault => cmd_edit_cooldown_default(sender).await,
        }
    }
}

fn word_arg(name: &str) -> CommandNode {
    CommandNode::argument(name, &ArgumentType::String(StringType::SingleWord))
}

fn greedy_arg(name: &str) -> CommandNode {
    CommandNode::argument(name, &ArgumentType::String(StringType::Greedy))
}

fn build_skin_node() -> CommandNode {
    let mut layer_node = CommandNode::literal("layer");
    for &layer in SKIN_LAYERS {
        layer_node = layer_node.then(
            CommandNode::literal(layer)
                .then(CommandNode::literal("on").execute(Handler::EditSkinLayer {
                    layer,
                    enabled: true,
                }))
                .then(CommandNode::literal("off").execute(Handler::EditSkinLayer {
                    layer,
                    enabled: false,
                })),
        );
    }

    CommandNode::literal("skin")
        .execute(Handler::Help(HelpPage::Appearance))
        .then(
            CommandNode::literal("set")
                .then(CommandNode::literal("random").execute(Handler::EditSkinSetRandom))
                .then(
                    word_arg("target")
                        .suggest(Suggest::SkinTarget)
                        .execute(Handler::EditSkinSet),
                ),
        )
        .then(CommandNode::literal("clear").execute(Handler::EditSkinClear))
        .then(
            CommandNode::literal("raw").then(
                word_arg("value")
                    .execute(Handler::EditSkinRaw)
                    .then(word_arg("signature").execute(Handler::EditSkinRaw)),
            ),
        )
        .then(layer_node)
}

fn build_pose_node() -> CommandNode {
    let mut node = CommandNode::literal("pose").execute(Handler::Help(HelpPage::Appearance));
    for &pose in POSES {
        node = node.then(CommandNode::literal(pose).execute(Handler::EditPose(pose)));
    }
    node
}

fn build_equip_node() -> CommandNode {
    let mut node = CommandNode::literal("equip")
        .execute(Handler::EditEquipGui)
        .then(CommandNode::literal("gui").execute(Handler::EditEquipGui))
        .then(CommandNode::literal("clear").execute(Handler::EditEquipClearAll));
    for slot in EquipSlot::ALL {
        node = node.then(
            CommandNode::literal(slot.as_str())
                .execute(Handler::EditEquipSlot { slot, clear: false })
                .then(
                    CommandNode::literal("clear")
                        .execute(Handler::EditEquipSlot { slot, clear: true }),
                ),
        );
    }
    node
}

fn build_line_node() -> CommandNode {
    let mut billboard_node = CommandNode::literal("billboard");
    for &mode in BILLBOARD_MODES {
        billboard_node = billboard_node
            .then(CommandNode::literal(mode).execute(Handler::EditLineBillboard(mode)));
    }

    CommandNode::literal("line")
        .execute(Handler::Help(HelpPage::Lines))
        .then(CommandNode::literal("add").then(greedy_arg("text").execute(Handler::EditLineAdd)))
        .then(
            CommandNode::literal("set").then(
                word_arg("line")
                    .suggest(Suggest::LineNumber { include_next: true })
                    .then(greedy_arg("text").execute(Handler::EditLineSet)),
            ),
        )
        .then(
            CommandNode::literal("remove").then(
                word_arg("line")
                    .suggest(Suggest::LineNumber {
                        include_next: false,
                    })
                    .execute(Handler::EditLineRemove),
            ),
        )
        .then(CommandNode::literal("clear").execute(Handler::EditLineClear))
        .then(
            CommandNode::literal("scale").then(
                word_arg("value")
                    .suggest(Suggest::Scale)
                    .execute(Handler::EditLineScale),
            ),
        )
        .then(
            CommandNode::literal("offset").then(
                word_arg("value")
                    .suggest(Suggest::Offset)
                    .execute(Handler::EditLineOffset),
            ),
        )
        .then(billboard_node)
        .then(
            CommandNode::literal("bg").then(
                word_arg("value")
                    .suggest(Suggest::Background)
                    .execute(Handler::EditLineBg),
            ),
        )
        .then(
            CommandNode::literal("shadow")
                .then(CommandNode::literal("on").execute(Handler::EditLineShadow(true)))
                .then(CommandNode::literal("off").execute(Handler::EditLineShadow(false))),
        )
        .then(
            CommandNode::literal("seethrough")
                .then(CommandNode::literal("on").execute(Handler::EditLineSeeThrough(true)))
                .then(CommandNode::literal("off").execute(Handler::EditLineSeeThrough(false))),
        )
}

fn build_action_node() -> CommandNode {
    let mut add_node = CommandNode::literal("add");
    for &trigger in ACTION_TRIGGERS {
        let mut trig_node = CommandNode::literal(trigger);
        for &kind in ACTION_KINDS {
            trig_node = trig_node.then(
                CommandNode::literal(kind)
                    .then(greedy_arg("value").execute(Handler::EditActionAdd { trigger, kind })),
            );
        }
        add_node = add_node.then(trig_node);
    }

    CommandNode::literal("action")
        .execute(Handler::Help(HelpPage::Behavior))
        .then(CommandNode::literal("list").execute(Handler::EditActionList))
        .then(CommandNode::literal("clear").execute(Handler::EditActionClear))
        .then(
            CommandNode::literal("remove").then(
                word_arg("index")
                    .suggest(Suggest::ActionNumber)
                    .execute(Handler::EditActionRemove),
            ),
        )
        .then(add_node)
}

fn build_edit_node() -> CommandNode {
    CommandNode::literal("edit")
        .execute(Handler::Help(HelpPage::Edit))
        .then(CommandNode::literal("movehere").execute(Handler::EditMoveHere))
        .then(
            CommandNode::literal("type").then(
                word_arg("entity")
                    .suggest(Suggest::EntityType)
                    .execute(Handler::EditType),
            ),
        )
        .then(
            CommandNode::literal("scale")
                .then(CommandNode::literal("default").execute(Handler::EditScaleDefault))
                .then(
                    word_arg("value")
                        .suggest(Suggest::EntityScale)
                        .execute(Handler::EditScale),
                ),
        )
        .then(
            CommandNode::literal("rename")
                .then(CommandNode::literal("off").execute(Handler::EditRenameOff))
                .then(CommandNode::literal("hide").execute(Handler::EditRenameOff))
                .then(
                    greedy_arg("name")
                        .suggest(Suggest::Rename)
                        .execute(Handler::EditRename),
                ),
        )
        .then(build_skin_node())
        .then(
            CommandNode::literal("look")
                .then(
                    CommandNode::literal("player")
                        .execute(Handler::EditLookPlayer)
                        .then(
                            word_arg("range")
                                .suggest(Suggest::LookRange)
                                .execute(Handler::EditLookPlayer),
                        ),
                )
                .then(CommandNode::literal("still").execute(Handler::EditLookStill)),
        )
        .then(build_pose_node())
        .then(
            CommandNode::literal("glow")
                .execute(Handler::EditGlowToggle(true))
                .then(CommandNode::literal("on").execute(Handler::EditGlowToggle(true)))
                .then(CommandNode::literal("off").execute(Handler::EditGlowToggle(false)))
                .then(
                    word_arg("color")
                        .suggest(Suggest::GlowColor)
                        .execute(Handler::EditGlow),
                ),
        )
        .then(
            CommandNode::literal("push")
                .then(
                    CommandNode::literal("on")
                        .execute(Handler::EditPushOn)
                        .then(
                            word_arg("strength")
                                .suggest(Suggest::PushStrength)
                                .execute(Handler::EditPushOn),
                        ),
                )
                .then(CommandNode::literal("off").execute(Handler::EditPushOff)),
        )
        .then(build_equip_node())
        .then(build_line_node())
        .then(build_action_node())
        .then(
            CommandNode::literal("permission")
                .then(CommandNode::literal("clear").execute(Handler::EditPermissionClear))
                .then(
                    word_arg("node")
                        .suggest(Suggest::Permission)
                        .execute(Handler::EditPermission),
                ),
        )
        .then(
            CommandNode::literal("cooldown")
                .then(CommandNode::literal("default").execute(Handler::EditCooldownDefault))
                .then(
                    word_arg("ms")
                        .suggest(Suggest::Cooldown)
                        .execute(Handler::EditCooldown),
                ),
        )
}

pub fn build_npc_command() -> Command {
    let target_existing = || greedy_arg("id").suggest(Suggest::NpcId);

    Command::new(
        &["npc".to_string(), "snpc".to_string()],
        "Manage SimpleNPC NPCs",
    )
    .execute(Handler::Help(HelpPage::Main))
    .then(
        CommandNode::literal("help")
            .execute(Handler::Help(HelpPage::Main))
            .then(CommandNode::literal("edit").execute(Handler::Help(HelpPage::Edit)))
            .then(CommandNode::literal("appearance").execute(Handler::Help(HelpPage::Appearance)))
            .then(CommandNode::literal("lines").execute(Handler::Help(HelpPage::Lines)))
            .then(CommandNode::literal("behavior").execute(Handler::Help(HelpPage::Behavior))),
    )
    .then(CommandNode::literal("create").then(greedy_arg("name").execute(Handler::Create)))
    .then(
        CommandNode::literal("list").execute(Handler::List).then(
            word_arg("page")
                .suggest(Suggest::ListPage)
                .execute(Handler::List),
        ),
    )
    .then(CommandNode::literal("del").then(target_existing().execute(Handler::Delete)))
    .then(CommandNode::literal("delete").then(target_existing().execute(Handler::Delete)))
    .then(
        CommandNode::literal("select")
            .execute(Handler::Select)
            .then(CommandNode::literal("nearest").execute(Handler::SelectNearest))
            .then(
                greedy_arg("id")
                    .suggest(Suggest::NpcIdOrNearest)
                    .execute(Handler::Select),
            ),
    )
    .then(
        CommandNode::literal("info")
            .execute(Handler::Info)
            .then(target_existing().execute(Handler::Info)),
    )
    .then(
        CommandNode::literal("tp")
            .execute(Handler::Tp)
            .then(target_existing().execute(Handler::Tp)),
    )
    .then(build_edit_node())
    .then(CommandNode::literal("reload").execute(Handler::Reload))
}

// Palette — Warm Slate & Soft Amber (use <#> tags; &# resets bold/italic in text.rs)
const C_BRAND_START: &str = "#f59e0b";
const C_BRAND_END: &str = "#fde68a";
const C_RAIL_ACCENT: &str = "#f59e0b";
const C_RAIL_MUTED: &str = "#64748b";
const C_CMD: &str = "#fcd34d";
const C_ARG: &str = "#94a3b8";
const C_DESC: &str = "#cbd5e1";
const C_DIM: &str = "#64748b";
const C_MINT: &str = "#6ee7b7";
const C_ACTIVE_TAB: &str = "#fbbf24";
const C_INACTIVE_TAB: &str = "#94a3b8";

struct HelpCmd<'a> {
    usage: &'a str,
    suggest: &'a str,
    example: &'a str,
    note: Option<&'a str>,
}

impl<'a> HelpCmd<'a> {
    const fn new(usage: &'a str, suggest: &'a str, example: &'a str) -> Self {
        Self {
            usage,
            suggest,
            example,
            note: None,
        }
    }

    const fn with_note(usage: &'a str, suggest: &'a str, example: &'a str, note: &'a str) -> Self {
        Self {
            usage,
            suggest,
            example,
            note: Some(note),
        }
    }
}

/// Approximate advance width (px) in Minecraft's default bitmap font.
fn mc_plain_width(s: &str) -> usize {
    s.chars()
        .map(|c| match c {
            'i' | '!' | '.' | ',' | ':' | ';' | '|' | '\'' | '·' => 2,
            'l' | '`' => 3,
            'I' | 't' | '[' | ']' | '"' | '*' | ' ' | '•' => 4,
            'f' | 'k' | '<' | '>' | '{' | '}' | '(' | ')' => 5,
            '@' | '~' => 7,
            _ => 6,
        })
        .sum()
}

/// Pixel width of formatted markup (ignores tags, counts plain glyphs).
fn mc_markup_width(markup: &str) -> usize {
    let plain: String = text::parse_spans(markup)
        .into_iter()
        .map(|s| s.text)
        .collect();
    mc_plain_width(&plain)
}

fn help_pad_spaces(left_px: usize, col_target: usize) -> String {
    let diff = col_target.saturating_sub(left_px);
    let count = ((diff + 2) / 4).max(2);
    " ".repeat(count)
}

/// Colors command literals soft amber-gold and `<...>`/`[...]` arguments cool slate.
fn style_usage(raw: &str) -> String {
    let mut out = String::new();
    let mut in_arg = false;
    let mut last_color = "";
    for ch in raw.chars() {
        let color = if matches!(ch, '<' | '[') {
            in_arg = true;
            C_ARG
        } else if in_arg {
            if matches!(ch, '>' | ']') {
                in_arg = false;
            }
            C_ARG
        } else if ch == '|' {
            C_DIM
        } else {
            C_CMD
        };
        if color != last_color {
            out.push('<');
            out.push_str(color);
            out.push('>');
            last_color = color;
        }
        out.push(ch);
    }
    out
}

fn cmd_hover_json(cmd: &HelpCmd<'_>) -> serde_json::Value {
    let mut body = format!(
        "<{C_BRAND_END}>Click to fill command\n<{C_ARG}>Example: <#f1f5f9>{}",
        cmd.example
    );
    if let Some(note) = cmd.note {
        body.push_str(&format!("\n<{C_ARG}>{note}"));
    }
    text::to_json_value(&body)
}

fn cmd_segment_json(cmd: &HelpCmd<'_>) -> serde_json::Value {
    let markup = style_usage(cmd.usage);
    serde_json::json!({
        "text": "",
        "extra": [text::to_json_value(&markup)],
        "click_event": {
            "action": "suggest_command",
            "command": cmd.suggest,
        },
        "hover_event": {
            "action": "show_text",
            "value": cmd_hover_json(cmd),
        }
    })
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars.saturating_sub(1)).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        s.to_string()
    }
}

fn help_header(sender: &CommandSender, subtitle: &str, scope: &str) {
    let key = sender_key(sender);
    let selected = runtime::with_state(|s| s.selected_npc(&key).map(|n| n.id.clone()));

    let badge = match selected {
        Some(id) => {
            let short = truncate_chars(&id, 13);
            serde_json::json!({
                "text": "",
                "extra": [text::to_json_value(&format!("<{C_MINT}>• {short}"))],
                "click_event": {
                    "action": "run_command",
                    "command": "/npc info",
                },
                "hover_event": {
                    "action": "show_text",
                    "value": text::to_json_value(&format!(
                        "<{C_MINT}>Selected: <#f1f5f9>{id}\n<{C_ARG}>Click to run <{C_CMD}>/npc info"
                    )),
                }
            })
        }
        None => serde_json::json!({
            "text": "",
            "extra": [text::to_json_value(&format!("<{C_DIM}>none"))],
            "click_event": {
                "action": "run_command",
                "command": "/npc list",
            },
            "hover_event": {
                "action": "show_text",
                "value": text::to_json_value(&format!(
                    "<{C_ARG}>No NPC selected\nClick to browse <{C_CMD}>/npc list"
                )),
            }
        }),
    };

    // Keep <bold> outside <gradient:...> so text.rs applies bold to every gradient character.
    let title = format!(
        "<{C_RAIL_ACCENT}>| <bold><gradient:{C_BRAND_START}:{C_BRAND_END}>SimpleNPC</gradient></bold> <{C_DIM}>· <{C_DESC}>{subtitle} <{C_ARG}>({scope})  "
    );
    let header_json = serde_json::json!({
        "text": "",
        "extra": [text::to_json_value(&title), badge],
    });
    let comp = TextComponent::from_json(&header_json.to_string()).unwrap_or_else(|_| {
        text::format(&format!(
            "<{C_RAIL_ACCENT}>| <bold><gradient:{C_BRAND_START}:{C_BRAND_END}>SimpleNPC</gradient></bold> <{C_DIM}>· <{C_DESC}>{subtitle}"
        ))
    });
    send_component(sender, comp);
}

fn help_tip(sender: &CommandSender, text_msg: &str) {
    send(sender, &format!("<{C_RAIL_MUTED}>| <{C_DIM}>{text_msg}"));
}

fn help_line(
    sender: &CommandSender,
    col_target: usize,
    usage: &str,
    description: &str,
    suggest: &str,
    example: &str,
) {
    help_line_note(
        sender,
        col_target,
        usage,
        description,
        suggest,
        example,
        None,
    );
}

fn help_line_note(
    sender: &CommandSender,
    col_target: usize,
    usage: &str,
    description: &str,
    suggest: &str,
    example: &str,
    note: Option<&str>,
) {
    let cmd = HelpCmd {
        usage,
        suggest,
        example,
        note,
    };
    let styled_cmd = style_usage(usage);
    let pad = help_pad_spaces(mc_markup_width(&styled_cmd), col_target);
    let row_json = serde_json::json!({
        "text": "",
        "extra": [
            text::to_json_value(&format!("<{C_RAIL_MUTED}>| ")),
            serde_json::json!({
                "text": "",
                "extra": [
                    text::to_json_value(&styled_cmd),
                    text::to_json_value(&format!("{pad}<{C_DESC}>{description}")),
                ],
                "click_event": {
                    "action": "suggest_command",
                    "command": suggest,
                },
                "hover_event": {
                    "action": "show_text",
                    "value": cmd_hover_json(&cmd),
                }
            }),
        ],
    });
    let comp = TextComponent::from_json(&row_json.to_string()).unwrap_or_else(|_| {
        text::format(&format!(
            "<{C_RAIL_MUTED}>| {styled_cmd}{pad}<{C_DESC}>{description}"
        ))
    });
    send_component(sender, comp);
}

fn help_multi_line(
    sender: &CommandSender,
    col_target: usize,
    prefix: &str,
    cmds: &[HelpCmd<'_>],
    description: &str,
) {
    let sep = " · ";
    let mut left_px = mc_plain_width(prefix);
    let mut extra = vec![text::to_json_value(&format!("<{C_RAIL_MUTED}>| "))];
    if !prefix.is_empty() {
        extra.push(text::to_json_value(&format!("<{C_CMD}>{prefix}")));
    }
    for (idx, cmd) in cmds.iter().enumerate() {
        if idx > 0 {
            left_px += mc_plain_width(sep);
            extra.push(text::to_json_value(&format!("<{C_DIM}>{sep}")));
        }
        left_px += mc_plain_width(cmd.usage);
        extra.push(cmd_segment_json(cmd));
    }
    let pad = help_pad_spaces(left_px, col_target);
    extra.push(text::to_json_value(&format!(
        "{pad}<{C_DESC}>{description}"
    )));

    let row_json = serde_json::json!({
        "text": "",
        "extra": extra,
    });
    let fallback = format!(
        "<{C_RAIL_MUTED}>| <{C_CMD}>{prefix}{}<{C_DESC}>  {description}",
        cmds.iter().map(|c| c.usage).collect::<Vec<_>>().join(sep)
    );
    let comp =
        TextComponent::from_json(&row_json.to_string()).unwrap_or_else(|_| text::format(&fallback));
    send_component(sender, comp);
}

fn help_nav_bar(sender: &CommandSender, active: HelpPage) {
    let tabs = [
        ("Main", "/npc help", matches!(active, HelpPage::Main)),
        ("Edit", "/npc help edit", matches!(active, HelpPage::Edit)),
        (
            "Appearance",
            "/npc help appearance",
            matches!(active, HelpPage::Appearance),
        ),
        (
            "Lines",
            "/npc help lines",
            matches!(active, HelpPage::Lines),
        ),
        (
            "Behavior",
            "/npc help behavior",
            matches!(active, HelpPage::Behavior),
        ),
    ];

    let mut extra = vec![text::to_json_value(&format!("<{C_RAIL_ACCENT}>| "))];
    for (idx, (label, cmd, is_active)) in tabs.into_iter().enumerate() {
        if idx > 0 {
            extra.push(text::to_json_value(&format!("<{C_DIM}> · ")));
        }
        let styled = if is_active {
            format!("<{C_DIM}>[<bold><{C_ACTIVE_TAB}>{label}</bold><{C_DIM}>]")
        } else {
            format!("<{C_INACTIVE_TAB}>{label}")
        };
        let hover = if is_active {
            text::to_json_value(&format!("<{C_ARG}>Current page (<{C_CMD}>{cmd}<{C_ARG}>)"))
        } else {
            text::to_json_value(&format!("<{C_ARG}>Open <{C_CMD}>{cmd}"))
        };
        extra.push(serde_json::json!({
            "text": "",
            "extra": [text::to_json_value(&styled)],
            "click_event": {
                "action": "run_command",
                "command": cmd,
            },
            "hover_event": {
                "action": "show_text",
                "value": hover,
            }
        }));
    }

    let bar_json = serde_json::json!({
        "text": "",
        "extra": extra,
    });
    let comp = TextComponent::from_json(&bar_json.to_string()).unwrap_or_else(|_| {
        text::format(&format!(
            "<{C_RAIL_ACCENT}>| <{C_ARG}>/npc help [edit|appearance|lines|behavior]"
        ))
    });
    send_component(sender, comp);
}

fn show_help(sender: &CommandSender, page: HelpPage) {
    let (subtitle, scope) = match page {
        HelpPage::Main => ("Overview", "/npc"),
        HelpPage::Edit => ("Edit", "/npc edit"),
        HelpPage::Appearance => ("Appearance", "/npc edit"),
        HelpPage::Lines => ("Lines", "/npc edit"),
        HelpPage::Behavior => ("Behavior", "/npc edit"),
    };

    help_header(sender, subtitle, scope);

    match page {
        HelpPage::Main => {
            const COL: usize = 112;
            help_line(
                sender,
                COL,
                "create <name>",
                "Create & select NPC here",
                "/npc create ",
                "/npc create &6Shopkeeper",
            );
            help_line_note(
                sender,
                COL,
                "select <npc|nearest>",
                "Select by ID or name",
                "/npc select ",
                "/npc select nearest",
                Some("Run bare /npc select to see current"),
            );
            help_line(
                sender,
                COL,
                "list [page]",
                "Browse NPCs with buttons",
                "/npc list",
                "/npc list 1",
            );
            help_line_note(
                sender,
                COL,
                "del <npc>",
                "Delete an NPC",
                "/npc del ",
                "/npc del shopkeeper",
                Some("Alias: /npc delete <npc>"),
            );
            help_line(
                sender,
                COL,
                "info [npc]",
                "Inspect NPC details",
                "/npc info",
                "/npc info shopkeeper",
            );
            help_line(
                sender,
                COL,
                "tp [npc]",
                "Teleport to an NPC",
                "/npc tp ",
                "/npc tp shopkeeper",
            );
            help_line_note(
                sender,
                COL,
                "edit <opt>",
                "Edit the selected NPC",
                "/npc edit ",
                "/npc edit skin set random",
                Some("Run /npc help edit for all options"),
            );
            help_line(
                sender,
                COL,
                "reload",
                "Reload config & npcs.yml",
                "/npc reload",
                "/npc reload",
            );
        }
        HelpPage::Edit => {
            const COL: usize = 112;
            help_line_note(
                sender,
                COL,
                "skin <set|raw|layer>",
                "Skin & outer layers",
                "/npc edit skin ",
                "/npc edit skin set random",
                Some("See Appearance tab for details"),
            );
            help_multi_line(
                sender,
                COL,
                "",
                &[
                    HelpCmd::new("type", "/npc edit type ", "/npc edit type villager"),
                    HelpCmd::with_note(
                        "rename",
                        "/npc edit rename ",
                        "/npc edit rename off",
                        "Use 'off' or 'hide' to clear",
                    ),
                ],
                "Entity type or name",
            );
            help_multi_line(
                sender,
                COL,
                "",
                &[
                    HelpCmd::with_note(
                        "pose",
                        "/npc edit pose ",
                        "/npc edit pose sitting",
                        "standing, crouching, sleeping, swimming, fall_flying, sitting",
                    ),
                    HelpCmd::with_note(
                        "glow",
                        "/npc edit glow ",
                        "/npc edit glow rainbow",
                        "on | off | <color> | rainbow | gradient:<c1>:<c2>",
                    ),
                ],
                "Pose or glow outline",
            );
            help_line_note(
                sender,
                COL,
                "equip [gui|slot]",
                "Armor & held items",
                "/npc edit equip",
                "/npc edit equip main_hand",
                Some("Also: equip clear | <slot> clear"),
            );
            help_line_note(
                sender,
                COL,
                "line <add|set|...>",
                "Hologram/name lines",
                "/npc edit line ",
                "/npc edit line add &eClick me!",
                Some("See Lines tab for all subcommands"),
            );
            help_multi_line(
                sender,
                COL,
                "",
                &[
                    HelpCmd::new("look", "/npc edit look ", "/npc edit look player 10"),
                    HelpCmd::new("push", "/npc edit push ", "/npc edit push on 0.45"),
                ],
                "Tracking & push-back",
            );
            help_line_note(
                sender,
                COL,
                "action <add|list>",
                "Click actions",
                "/npc edit action ",
                "/npc edit action add right message &aHi!",
                Some("Also: remove <#> | clear (see Behavior)"),
            );
            help_multi_line(
                sender,
                COL,
                "",
                &[
                    HelpCmd::new("movehere", "/npc edit movehere", "/npc edit movehere"),
                    HelpCmd::with_note(
                        "perm",
                        "/npc edit permission ",
                        "/npc edit permission vip.shop",
                        "Full: /npc edit permission <node|clear>",
                    ),
                    HelpCmd::with_note(
                        "cd",
                        "/npc edit cooldown ",
                        "/npc edit cooldown 1000",
                        "Full: /npc edit cooldown <ms|default>",
                    ),
                ],
                "Move, perm, cooldown",
            );
        }
        HelpPage::Appearance => {
            const COL: usize = 126;
            help_line(
                sender,
                COL,
                "skin set <user|random>",
                "Mojang or random skin",
                "/npc edit skin set ",
                "/npc edit skin set random",
            );
            help_line_note(
                sender,
                COL,
                "skin layer <part> on|off",
                "Toggle outer layers",
                "/npc edit skin layer ",
                "/npc edit skin layer hat on",
                Some("cape, jacket, left_sleeve, right_sleeve, left_pants, right_pants, hat, all"),
            );
            help_multi_line(
                sender,
                COL,
                "skin ",
                &[
                    HelpCmd::new("clear", "/npc edit skin clear", "/npc edit skin clear"),
                    HelpCmd::with_note(
                        "raw",
                        "/npc edit skin raw ",
                        "/npc edit skin raw <value> [sig]",
                        "Apply base64 texture + optional signature",
                    ),
                ],
                "Reset or raw texture",
            );
            help_multi_line(
                sender,
                COL,
                "",
                &[
                    HelpCmd::new("type", "/npc edit type ", "/npc edit type villager"),
                    HelpCmd::with_note(
                        "scale",
                        "/npc edit scale ",
                        "/npc edit scale 1.5",
                        "Entity scale (0.0625–16, or default); hologram follows",
                    ),
                ],
                "Entity type or scale",
            );
            help_line_note(
                sender,
                COL,
                "pose <pose>",
                "Set entity pose",
                "/npc edit pose ",
                "/npc edit pose sitting",
                Some("standing, crouching, sleeping, swimming, fall_flying, sitting"),
            );
            help_line_note(
                sender,
                COL,
                "glow [on|off|color]",
                "Glow or gradient glow",
                "/npc edit glow ",
                "/npc edit glow gradient:red:gold",
                Some("16 colors, rainbow, or gradient:<c1>:<c2>[:...]"),
            );
            help_line_note(
                sender,
                COL,
                "equip [gui|clear|slot]",
                "Armor & held items",
                "/npc edit equip",
                "/npc edit equip helmet",
                Some("Slots: main_hand, off_hand, helmet, chestplate, leggings, boots"),
            );
            help_multi_line(
                sender,
                COL,
                "",
                &[
                    HelpCmd::with_note(
                        "rename",
                        "/npc edit rename ",
                        "/npc edit rename &6Guide",
                        "Use 'off' or 'hide' to hide nametag",
                    ),
                    HelpCmd::new("movehere", "/npc edit movehere", "/npc edit movehere"),
                ],
                "Name or move to you",
            );
        }
        HelpPage::Lines => {
            const COL: usize = 130;
            help_line(
                sender,
                COL,
                "line add <text>",
                "Append a text line",
                "/npc edit line add ",
                "/npc edit line add &eRight-click me!",
            );
            help_line(
                sender,
                COL,
                "line set <#> <text>",
                "Replace an existing line",
                "/npc edit line set ",
                "/npc edit line set 1 &6&lGuide",
            );
            help_multi_line(
                sender,
                COL,
                "line ",
                &[
                    HelpCmd::new(
                        "remove",
                        "/npc edit line remove ",
                        "/npc edit line remove 1",
                    ),
                    HelpCmd::new("clear", "/npc edit line clear", "/npc edit line clear"),
                ],
                "Delete one or all lines",
            );
            help_multi_line(
                sender,
                COL,
                "line ",
                &[
                    HelpCmd::new(
                        "scale",
                        "/npc edit line scale ",
                        "/npc edit line scale 1.25",
                    ),
                    HelpCmd::new(
                        "offset",
                        "/npc edit line offset ",
                        "/npc edit line offset 2.5",
                    ),
                ],
                "Adjust size & height",
            );
            help_line(
                sender,
                COL,
                "line billboard <mode>",
                "Set facing mode",
                "/npc edit line billboard ",
                "/npc edit line billboard center",
            );
            help_line_note(
                sender,
                COL,
                "line bg <argb|mode>",
                "Text background color",
                "/npc edit line bg ",
                "/npc edit line bg transparent",
                Some("#AARRGGBB | transparent | default"),
            );
            help_multi_line(
                sender,
                COL,
                "line ",
                &[
                    HelpCmd::with_note(
                        "shadow",
                        "/npc edit line shadow ",
                        "/npc edit line shadow on",
                        "Args: <on|off>",
                    ),
                    HelpCmd::with_note(
                        "seethrough",
                        "/npc edit line seethrough ",
                        "/npc edit line seethrough off",
                        "Args: <on|off>",
                    ),
                ],
                "Toggle text flags",
            );
            help_tip(sender, "Billboards: center · fixed · vertical · horizontal");
        }
        HelpPage::Behavior => {
            const COL: usize = 126;
            help_line(
                sender,
                COL,
                "look player [r]|still",
                "Follow players or still",
                "/npc edit look ",
                "/npc edit look player 10",
            );
            help_line(
                sender,
                COL,
                "push on [str]|off",
                "Contact push-back",
                "/npc edit push ",
                "/npc edit push on 0.45",
            );
            help_line(
                sender,
                COL,
                "action add <t> <k> <v>",
                "Add click action",
                "/npc edit action add ",
                "/npc edit action add right message &aWelcome!",
            );
            help_multi_line(
                sender,
                COL,
                "action ",
                &[
                    HelpCmd::new("list", "/npc edit action list", "/npc edit action list"),
                    HelpCmd::with_note(
                        "rm",
                        "/npc edit action remove ",
                        "/npc edit action remove 1",
                        "Full: /npc edit action remove <#>",
                    ),
                    HelpCmd::new("clear", "/npc edit action clear", "/npc edit action clear"),
                ],
                "Manage click actions",
            );
            help_line(
                sender,
                COL,
                "permission <node|clear>",
                "Access permission",
                "/npc edit permission ",
                "/npc edit permission vip.shop",
            );
            help_line(
                sender,
                COL,
                "cooldown <ms|default>",
                "Click cooldown (ms)",
                "/npc edit cooldown ",
                "/npc edit cooldown 1000",
            );
            help_tip(sender, "Triggers: right · left · both");
            help_tip(
                sender,
                "Kinds: console · player · player_op · message · transfer",
            );
        }
    }

    help_nav_bar(sender, page);
}

async fn cmd_list(
    sender: &CommandSender,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.list").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let npcs: Vec<NpcData> = runtime::with_state(|s| s.npcs.values().cloned().collect());
    if npcs.is_empty() {
        ok(sender, "No NPCs have been created yet.");
        return Ok(0);
    }
    let key = sender_key(sender);
    let selected_key = runtime::with_state(|s| s.selected_npcs.get(&key).cloned());
    const PER_PAGE: usize = 8;
    let total_pages = npcs.len().div_ceil(PER_PAGE);
    let page = arg_str(args, "page")
        .and_then(|p| p.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, total_pages);
    let start = (page - 1) * PER_PAGE;
    let slice = &npcs[start..(start + PER_PAGE).min(npcs.len())];

    send(
        sender,
        &format!(
            "&8&m      &r &6&lNPCs &7({} total, page {page}/{total_pages}) &8&m      ",
            npcs.len()
        ),
    );
    for npc in slice {
        let is_selected = selected_key.as_deref() == Some(State::key(&npc.id).as_str());
        let name_preview = npc.display_name.as_deref().unwrap_or(npc.id.as_str());
        let loc_str = format!(
            " &7({} | {}, {}, {}) ",
            npc.location.world,
            yaml::fmt_coord(npc.location.x),
            yaml::fmt_coord(npc.location.y),
            yaml::fmt_coord(npc.location.z),
        );
        let select_btn = serde_json::json!({
            "text": "",
            "extra": [text::to_json_value(if is_selected { "&a[Selected]" } else { "&b[Select]" })],
            "click_event": {
                "action": "run_command",
                "command": format!("/npc select {}", npc.id),
            },
            "hover_event": {
                "action": "show_text",
                "value": text::to_json_value(&format!("&bClick to select &e{}", npc.id)),
            }
        });
        let tp_btn = serde_json::json!({
            "text": "",
            "extra": [text::to_json_value("&a[TP]")],
            "click_event": {
                "action": "run_command",
                "command": format!("/npc tp {}", npc.id),
            },
            "hover_event": {
                "action": "show_text",
                "value": text::to_json_value(&format!(
                    "&aClick to teleport to &e{}\n&7Type: &f{}\n&7World: &f{}",
                    npc.id, npc.entity_type, npc.location.world
                )),
            }
        });
        let marker = if is_selected { "&a▸ " } else { "&8▸ " };
        let row_json = serde_json::json!({
            "text": "",
            "extra": [
                text::to_json_value(marker),
                text::to_json_value(&format!("&e{} ", npc.id)),
                text::to_json_value("&8- &f"),
                text::to_json_value(name_preview),
                text::to_json_value(&loc_str),
                select_btn,
                text::to_json_value(" "),
                tp_btn,
            ],
        });
        let row = TextComponent::from_json(&row_json.to_string())
            .unwrap_or_else(|_| text::format(&format!("&e{} &7({loc_str})", npc.id)));
        send_component(sender, row);
    }
    if page < total_pages {
        let next_json = serde_json::json!({
            "text": "",
            "extra": [text::to_json_value(&format!("&7Next page: &e/npc list {}", page + 1))],
            "click_event": {
                "action": "run_command",
                "command": format!("/npc list {}", page + 1),
            }
        });
        let next = TextComponent::from_json(&next_json.to_string())
            .unwrap_or_else(|_| text::format(&format!("&7Next page: &e/npc list {}", page + 1)));
        send_component(sender, next);
    }
    Ok(0)
}

async fn cmd_select(
    sender: &CommandSender,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await && !permitted(sender, "npc.list").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(id) = arg_str(args, "id") else {
        let key = sender_key(sender);
        match runtime::with_state(|s| s.selected_npc(&key).map(|n| n.id.clone())) {
            Some(sel) => ok(
                sender,
                &format!("Currently selected NPC: &e{sel}&f. Use &e/npc edit ...&f to modify it."),
            ),
            None => ok(
                sender,
                "No NPC selected. Use &e/npc select <id>&f or &e/npc select nearest&f.",
            ),
        }
        return Ok(0);
    };
    if id.eq_ignore_ascii_case("nearest") {
        return cmd_select_nearest(sender).await;
    }
    let Some(npc) = runtime::with_state(|s| s.find_npc(&id).cloned()) else {
        err(sender, &format!("NPC '{id}' not found."));
        return Ok(0);
    };
    let key = sender_key(sender);
    runtime::with_state(|s| s.select_npc(key, &npc.id));
    ok(
        sender,
        &format!("Selected NPC '&e{}&f' ({}).", npc.id, npc.entity_type),
    );
    Ok(0)
}

async fn cmd_select_nearest(
    sender: &CommandSender,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await && !permitted(sender, "npc.list").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(player) = sender.as_player() else {
        err(sender, "Only players can use /npc select nearest.");
        return Ok(0);
    };
    let (px, py, pz) = player.get_position();
    let world_id = player.get_world().get_id();
    let nearest = runtime::with_state(|s| {
        s.npcs
            .values()
            .filter(|n| n.location.world == world_id)
            .map(|n| {
                let dx = n.location.x - px;
                let dy = n.location.y - py;
                let dz = n.location.z - pz;
                (
                    dx * dx + dy * dy + dz * dz,
                    n.id.clone(),
                    n.entity_type.clone(),
                )
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
    });
    let Some((dist_sq, npc_id, entity_type)) = nearest else {
        err(sender, "No NPCs found in your current world.");
        return Ok(0);
    };
    let key = sender_key(sender);
    runtime::with_state(|s| s.select_npc(key, &npc_id));
    ok(
        sender,
        &format!(
            "Selected nearest NPC '&e{npc_id}&f' ({entity_type}, {:.1}m away).",
            dist_sq.sqrt()
        ),
    );
    Ok(0)
}

async fn cmd_info(
    sender: &CommandSender,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.list").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(npc) = resolve_target_npc(sender, args) else {
        return Ok(0);
    };
    let holo_active = runtime::with_state(|s| s.has_holograms && s.config.use_simple_holograms);
    let skin_label = if npc.skin.texture.is_some() {
        format!(
            "{} (MC preset)",
            npc.skin.name.as_deref().unwrap_or("default")
        )
    } else {
        npc.skin.name.as_deref().unwrap_or("default").to_string()
    };
    send(
        sender,
        &format!("&8&m      &r &6&lNPC: &e{} &8&m      ", npc.id),
    );
    send(
        sender,
        &format!(
            " &7Type: &f{} &8| &7Scale: &f{}x",
            npc.entity_type,
            yaml::fmt_f64(npc.effective_scale())
        ),
    );
    send(
        sender,
        &format!(
            " &7Location: &f{} ({}, {}, {}) yaw={} pitch={}",
            npc.location.world,
            yaml::fmt_coord(npc.location.x),
            yaml::fmt_coord(npc.location.y),
            yaml::fmt_coord(npc.location.z),
            yaml::fmt_coord(f64::from(npc.location.yaw)),
            yaml::fmt_coord(f64::from(npc.location.pitch))
        ),
    );
    send(
        sender,
        &format!(
            " &7Look: &f{} &8| &7Pose: &f{} &8| &7Glow: &f{}{}",
            if npc.look_at_player { "on" } else { "off" },
            npc.pose,
            if npc.glowing { "on" } else { "off" },
            npc.glow_color
                .as_deref()
                .map(|c| format!(" ({c})"))
                .unwrap_or_default()
        ),
    );
    send(
        sender,
        &format!(
            " &7Push-back: &f{}{}",
            if npc.push_back { "on" } else { "off" },
            if npc.push_back {
                format!(
                    " ({})",
                    yaml::fmt_f64(npc.push_strength.unwrap_or(DEFAULT_PUSH_STRENGTH))
                )
            } else {
                String::new()
            }
        ),
    );
    send(
        sender,
        &format!(
            " &7Skin: &f{skin_label} &8| &7Holograms: &f{} ({} line(s))",
            if holo_active {
                "SimpleHolograms IPC"
            } else {
                "1-line fallback"
            },
            npc.lines.len()
        ),
    );
    send(
        sender,
        &format!(
            " &7Actions: &f{} &8| &7Equipment slots: &f{}",
            npc.actions.len(),
            npc.equipment.len()
        ),
    );
    Ok(0)
}

async fn cmd_create(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.create").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(player) = sender.as_player() else {
        err(sender, "Only players can run /npc create.");
        return Ok(0);
    };
    let Some(name) = arg_str(args, "name") else {
        err(sender, "Usage: /npc create <name...>");
        return Ok(0);
    };
    let id = runtime::with_state(|s| s.generate_npc_id(&name));

    let mut npc = NpcData::new(id, "mannequin", current_player_location(&player));
    npc.display_name = Some(name);
    if let Err(error) = runtime::sync_npc(server, &npc).await {
        err(sender, &error);
        return Ok(0);
    }
    let key = sender_key(sender);
    runtime::with_state(|s| {
        s.npcs.insert(State::key(&npc.id), npc.clone());
        s.select_npc(key, &npc.id);
        s.dirty = true;
    });
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!(
            "Created and selected NPC '&f{}&f' (id: &e{}&f). Use &e/npc edit ...&f to customize it.",
            npc.display_name.as_deref().unwrap_or(&npc.id),
            npc.id
        ),
    );
    Ok(0)
}

async fn cmd_delete(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.delete").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(id) = arg_str(args, "id") else {
        err(sender, "Usage: /npc del <id>");
        return Ok(0);
    };
    let removed = runtime::with_state(|s| {
        let key = s.find_npc(&id).map(|n| State::key(&n.id))?;
        let removed = s.npcs.remove(&key);
        if removed.is_some() {
            s.clear_selection_for_npc(&key);
            s.dirty = true;
        }
        removed
    });
    let Some(npc) = removed else {
        err(sender, &format!("NPC '{id}' not found."));
        return Ok(0);
    };
    runtime::despawn_npc(server, &npc.id).await;
    runtime::save_npcs_to_disk();
    ok(sender, &format!("Deleted NPC '&e{}&f'.", npc.id));
    Ok(0)
}

async fn cmd_tp(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.tp").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(player) = sender.as_player() else {
        err(sender, "Only players can run /npc tp.");
        return Ok(0);
    };
    let Some(npc) = resolve_target_npc(sender, args) else {
        return Ok(0);
    };
    let Some(world) = runtime::resolve_world(server, &npc.location) else {
        err(
            sender,
            &format!("World '{}' is not loaded.", npc.location.world),
        );
        return Ok(0);
    };
    player
        .teleport(
            npc.location.position(),
            Some(npc.location.yaw),
            Some(npc.location.pitch),
            world,
        )
        .await;
    ok(sender, &format!("Teleported to NPC '&e{}&f'.", npc.id));
    Ok(0)
}

async fn cmd_edit_move_here(
    sender: &CommandSender,
    server: &Server,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(player) = sender.as_player() else {
        err(sender, "Only players can run /npc edit movehere.");
        return Ok(0);
    };
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let loc = current_player_location(&player);
    let Some(npc) = update_npc(&selected.id, |npc| npc.location = loc) else {
        err(sender, &format!("NPC '{}' not found.", selected.id));
        return Ok(0);
    };
    if let Err(error) = runtime::sync_npc(server, &npc).await {
        err(sender, &error);
        return Ok(0);
    }
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!("Moved NPC '&e{}&f' to your location.", npc.id),
    );
    Ok(0)
}

async fn cmd_edit_type(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(raw_type) = arg_str(args, "entity") else {
        err(sender, "Usage: /npc edit type <entity_type>");
        return Ok(0);
    };
    if parse_entity_type(&raw_type).is_none() {
        err(sender, &format!("Unknown entity type '{raw_type}'."));
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let normalized = normalize_entity_type_name(&raw_type);
    let Some(npc) = update_npc(&selected.id, |npc| npc.entity_type = normalized.clone()) else {
        return Ok(0);
    };
    runtime::despawn_npc(server, &npc.id).await;
    if let Err(error) = runtime::sync_npc(server, &npc).await {
        err(sender, &error);
        return Ok(0);
    }
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!("Changed type of '&e{}&f' to &e{normalized}&f.", npc.id),
    );
    Ok(0)
}

async fn cmd_edit_scale_default(
    sender: &CommandSender,
    server: &Server,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let Some(npc) = update_npc(&selected.id, |npc| npc.scale = None) else {
        return Ok(0);
    };
    let _ = runtime::sync_npc(server, &npc).await;
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!("Reset entity scale of '&e{}&f' to default (1.0x).", npc.id),
    );
    Ok(0)
}

async fn cmd_edit_scale(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(raw) = arg_str(args, "value") else {
        err(sender, "Usage: /npc edit scale <0.0625..16|default>");
        return Ok(0);
    };
    if raw.eq_ignore_ascii_case("default") || raw.eq_ignore_ascii_case("reset") {
        return cmd_edit_scale_default(sender, server).await;
    }
    let Ok(scale) = raw.parse::<f64>() else {
        err(
            sender,
            "Scale must be a number between 0.0625 and 16, or 'default'.",
        );
        return Ok(0);
    };
    if !scale.is_finite() || !(MIN_ENTITY_SCALE..=MAX_ENTITY_SCALE).contains(&scale) {
        err(sender, "Scale must be between 0.0625 and 16.");
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let Some(npc) = update_npc(&selected.id, |npc| npc.scale = Some(scale)) else {
        return Ok(0);
    };
    let _ = runtime::sync_npc(server, &npc).await;
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!(
            "Set entity scale of '&e{}&f' to &e{}x&f.",
            npc.id,
            yaml::fmt_f64(scale)
        ),
    );
    Ok(0)
}

async fn cmd_edit_rename_off(
    sender: &CommandSender,
    server: &Server,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let Some(npc) = update_npc(&selected.id, |npc| {
        npc.show_name = false;
        npc.display_name = None;
    }) else {
        return Ok(0);
    };
    let _ = runtime::sync_npc(server, &npc).await;
    runtime::save_npcs_to_disk();
    ok(sender, &format!("Hid display name for '&e{}&f'.", npc.id));
    Ok(0)
}

async fn cmd_edit_rename(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(raw) = arg_str(args, "name") else {
        err(sender, "Usage: /npc edit rename <name|off>");
        return Ok(0);
    };
    if raw.eq_ignore_ascii_case("off") || raw.eq_ignore_ascii_case("hide") {
        return cmd_edit_rename_off(sender, server).await;
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let has_holo = runtime::with_state(|s| s.has_holograms && s.config.use_simple_holograms);
    let Some(npc) = update_npc(&selected.id, |npc| {
        npc.show_name = true;
        npc.display_name = Some(raw.clone());
        if !has_holo && npc.lines.len() == 1 {
            npc.lines[0] = raw.clone();
        }
    }) else {
        return Ok(0);
    };
    let _ = runtime::sync_npc(server, &npc).await;
    runtime::save_npcs_to_disk();
    ok(sender, &format!("Updated name for '&e{}&f'.", npc.id));
    Ok(0)
}

async fn cmd_edit_skin_set(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(target) = arg_str(args, "target") else {
        err(sender, "Usage: /npc edit skin set <username|random>");
        return Ok(0);
    };
    if target.eq_ignore_ascii_case("random") {
        return cmd_edit_skin_random(sender, server).await;
    }
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    if !npc.is_mannequin() {
        err(sender, "Only mannequin NPCs support player skins.");
        return Ok(0);
    }
    match lookup_skin_cached(&target).await {
        Ok(skin) => {
            npc.skin = skin;
        }
        Err(error) => {
            err(sender, &format!("Failed to fetch skin '{target}': {error}"));
            return Ok(0);
        }
    }
    save_and_sync_npc(server, &npc).await;
    ok(
        sender,
        &format!("Set skin of '&e{}&f' to '&e{target}&f'.", npc.id),
    );
    Ok(0)
}

async fn cmd_edit_skin_random(
    sender: &CommandSender,
    server: &Server,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    if !npc.is_mannequin() {
        err(sender, "Only mannequin NPCs support player skins.");
        return Ok(0);
    }
    let (seed_a, seed_b) = runtime::with_state(|s| (s.next_random_u64(), s.next_random_u64()));
    match http::fetch_random_mineskin(seed_a, seed_b).await {
        Ok(skin) => {
            let label = skin
                .name
                .clone()
                .or_else(|| skin.uuid.clone())
                .unwrap_or_else(|| "random".to_string());
            npc.skin = skin;
            save_and_sync_npc(server, &npc).await;
            ok(
                sender,
                &format!(
                    "Applied random player skin '&e{label}&f' to '&e{}&f'.",
                    npc.id
                ),
            );
        }
        Err(error) => {
            err(
                sender,
                &format!("Failed to fetch random player skin: {error}"),
            );
        }
    }
    Ok(0)
}

async fn cmd_edit_skin_clear(
    sender: &CommandSender,
    server: &Server,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    if !npc.is_mannequin() {
        err(sender, "Only mannequin NPCs support player skins.");
        return Ok(0);
    }
    npc.skin = SkinData::default();
    npc.skin_layers = ALL_SKIN_LAYERS;
    save_and_sync_npc(server, &npc).await;
    ok(sender, &format!("Cleared skin on '&e{}&f'.", npc.id));
    Ok(0)
}

async fn cmd_edit_skin_raw(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(value) = arg_str(args, "value") else {
        err(sender, "Usage: /npc edit skin raw <value> [signature]");
        return Ok(0);
    };
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    if !npc.is_mannequin() {
        err(sender, "Only mannequin NPCs support player skins.");
        return Ok(0);
    }
    let signature = arg_str(args, "signature");
    npc.skin = SkinData {
        name: Some(npc.id.clone()),
        uuid: None,
        value: Some(value),
        signature,
        texture: None,
        slim: None,
    };
    save_and_sync_npc(server, &npc).await;
    ok(sender, &format!("Applied raw skin on '&e{}&f'.", npc.id));
    Ok(0)
}

async fn cmd_edit_skin_layer(
    sender: &CommandSender,
    server: &Server,
    layer: &str,
    enabled: bool,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(bit) = parse_skin_layer_bit(layer) else {
        err(
            sender,
            "Layers: cape, jacket, left_sleeve, right_sleeve, left_pants, right_pants, hat, all.",
        );
        return Ok(0);
    };
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    if !npc.is_mannequin() {
        err(sender, "Only mannequin NPCs support player skins.");
        return Ok(0);
    }
    if enabled {
        npc.skin_layers |= bit;
    } else {
        npc.skin_layers &= !bit;
    }
    save_and_sync_npc(server, &npc).await;
    ok(
        sender,
        &format!(
            "Skin layer '&e{layer}&f' on '&e{}&f' is now {}.",
            npc.id,
            if enabled { "ON" } else { "OFF" }
        ),
    );
    Ok(0)
}

async fn lookup_skin_cached(username: &str) -> Result<SkinData, String> {
    let key = username.to_ascii_lowercase();
    if let Some(cached) = runtime::with_state(|s| s.skin_cache.get(&key).cloned()) {
        return Ok(cached);
    }
    let skin = http::fetch_skin_by_username(username).await?;
    runtime::with_state(|s| s.skin_cache.insert(key, skin.clone()));
    runtime::save_skin_cache();
    Ok(skin)
}

async fn cmd_edit_look(
    sender: &CommandSender,
    server: &Server,
    look_on: bool,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let range_update = if look_on {
        match arg_str(args, "range") {
            None => None,
            Some(r) if r.eq_ignore_ascii_case("default") => Some(None),
            Some(r) => match r.parse::<f64>() {
                Ok(range) if range.is_finite() && range > 0.0 => Some(Some(range)),
                _ => {
                    err(
                        sender,
                        "Usage: /npc edit look player [positive range|default]",
                    );
                    return Ok(0);
                }
            },
        }
    } else {
        None
    };

    let Some(npc) = update_npc(&selected.id, |npc| {
        npc.look_at_player = look_on;
        if let Some(dist) = range_update {
            npc.look_distance = dist;
        }
    }) else {
        return Ok(0);
    };
    let _ = runtime::sync_npc(server, &npc).await;
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!(
            "NPC '&e{}&f' look-at-player is now {}.",
            npc.id,
            if npc.look_at_player {
                "ON"
            } else {
                "OFF (still)"
            }
        ),
    );
    Ok(0)
}

async fn cmd_edit_pose(
    sender: &CommandSender,
    server: &Server,
    pose_raw: &str,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    if parse_pose(pose_raw).is_none() {
        err(
            sender,
            "Valid poses: standing, crouching, sleeping, swimming, fall_flying, sitting.",
        );
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let Some(npc) = update_npc(&selected.id, |npc| npc.pose = pose_raw.to_ascii_lowercase()) else {
        return Ok(0);
    };
    let _ = runtime::sync_npc(server, &npc).await;
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!("Set pose of '&e{}&f' to {}.", npc.id, npc.pose),
    );
    Ok(0)
}

async fn cmd_edit_glow_toggle(
    sender: &CommandSender,
    server: &Server,
    on: bool,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let Some(npc) = update_npc(&selected.id, |npc| {
        if on {
            npc.glowing = true;
            if npc.glow_color.is_none() {
                npc.glow_color = Some("white".to_string());
            }
        } else {
            npc.glowing = false;
            npc.glow_color = None;
        }
    }) else {
        return Ok(0);
    };
    let _ = runtime::sync_npc(server, &npc).await;
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!(
            "NPC '&e{}&f' glow: {}{}.",
            npc.id,
            if npc.glowing { "ON" } else { "OFF" },
            npc.glow_color
                .as_deref()
                .map(|c| format!(" ({c})"))
                .unwrap_or_default()
        ),
    );
    Ok(0)
}

async fn cmd_edit_glow(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let arg = arg_str(args, "color")
        .unwrap_or_else(|| "on".to_string())
        .trim()
        .to_ascii_lowercase();
    if arg == "off" || arg == "false" || arg == "none" {
        return cmd_edit_glow_toggle(sender, server, false).await;
    }
    if arg == "on" || arg == "true" {
        return cmd_edit_glow_toggle(sender, server, true).await;
    }
    if !is_valid_glow_spec(&arg) {
        err(
            sender,
            &format!(
                "Unknown glow spec '{arg}'. Valid: {}, rainbow, gradient:<c1>:<c2>[:...]",
                GLOW_COLORS.join(", ")
            ),
        );
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let Some(npc) = update_npc(&selected.id, |npc| {
        npc.glowing = true;
        npc.glow_color = Some(arg.clone());
    }) else {
        return Ok(0);
    };
    let _ = runtime::sync_npc(server, &npc).await;
    runtime::save_npcs_to_disk();
    ok(sender, &format!("NPC '&e{}&f' glow: ON ({arg}).", npc.id));
    Ok(0)
}

async fn cmd_edit_push(
    sender: &CommandSender,
    enabled: bool,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let strength_update = if enabled {
        match arg_str(args, "strength") {
            None => None,
            Some(s) if s.eq_ignore_ascii_case("default") => Some(None),
            Some(s) => match s.parse::<f64>() {
                Ok(strength) if strength.is_finite() && strength > 0.0 => Some(Some(strength)),
                _ => {
                    err(
                        sender,
                        "Usage: /npc edit push on [positive strength|default]",
                    );
                    return Ok(0);
                }
            },
        }
    } else {
        None
    };

    let Some(npc) = update_npc(&selected.id, |npc| {
        npc.push_back = enabled;
        if let Some(strength) = strength_update {
            npc.push_strength = strength;
        }
    }) else {
        return Ok(0);
    };
    runtime::save_npcs_to_disk();
    if npc.push_back {
        let strength = npc.push_strength.unwrap_or(DEFAULT_PUSH_STRENGTH);
        ok(
            sender,
            &format!(
                "NPC '&e{}&f' push-back is now ON (strength {}).",
                npc.id,
                yaml::fmt_f64(strength)
            ),
        );
    } else {
        ok(
            sender,
            &format!("NPC '&e{}&f' push-back is now OFF.", npc.id),
        );
    }
    Ok(0)
}

async fn cmd_edit_equip_gui(
    sender: &CommandSender,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.equip").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(player) = sender.as_player() else {
        err(sender, "Only players can open the equipment GUI.");
        return Ok(0);
    };
    let Some(npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let gui = Gui::new(
        Screen::Generic9x3,
        text::format(&format!("&8Equip: &e{}", npc.id)),
    );
    gui.set_allow_grab_items(true).await;
    gui.set_allow_put_items(true).await;
    for slot_idx in 0..27u32 {
        if EquipSlot::from_gui_slot(slot_idx).is_none() {
            let filler = ItemStack::new("minecraft:black_stained_glass_pane", 1);
            filler.set_custom_name(Some(TextComponent::text(" "))).await;
            gui.set_item(slot_idx, filler).await;
        }
    }
    for slot in EquipSlot::ALL {
        if let Some(eq) = npc.equipment.get(slot.as_str()) {
            let stack = ItemStack::new(&eq.item_id, eq.count.max(1));
            gui.set_item(slot.gui_slot(), stack).await;
        }
    }
    let player_uuid = player.get_id();
    let key = State::key(&npc.id);
    let backing_inv = gui.get_inventory().await;
    player.open_gui(gui).await;
    runtime::with_state(|s| {
        s.open_equip_guis.insert(
            format!("{:016x}{:016x}", player_uuid.high, player_uuid.low),
            (key, backing_inv),
        );
    });
    ok(
        sender,
        "Opened equipment chest GUI: &e4 armor slots (Helmet, Chest, Legs, Boots) &7| &eMain Hand & Off Hand&f. Close to save.",
    );
    Ok(0)
}

async fn cmd_edit_equip_clear_all(
    sender: &CommandSender,
    server: &Server,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.equip").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let Some(npc) = update_npc(&selected.id, |n| n.equipment.clear()) else {
        return Ok(0);
    };
    let _ = runtime::sync_npc(server, &npc).await;
    runtime::save_npcs_to_disk();
    ok(sender, &format!("Cleared equipment on '&e{}&f'.", npc.id));
    Ok(0)
}

async fn cmd_edit_equip_slot(
    sender: &CommandSender,
    server: &Server,
    slot: EquipSlot,
    clear: bool,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.equip").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let item = if clear {
        None
    } else {
        let Some(player) = sender.as_player() else {
            err(sender, "Only players can equip their held item.");
            return Ok(0);
        };
        runtime::held_item_data(&player).await
    };
    let cleared = item.is_none();
    let Some(npc) = update_npc(&selected.id, |n| {
        if let Some(eq) = item.clone() {
            n.equipment.insert(slot.as_str().to_string(), eq);
        } else {
            n.equipment.remove(slot.as_str());
        }
    }) else {
        return Ok(0);
    };
    let _ = runtime::sync_npc(server, &npc).await;
    runtime::save_npcs_to_disk();
    if cleared {
        ok(
            sender,
            &format!("Cleared {} on '&e{}&f'.", slot.as_str(), npc.id),
        );
    } else {
        ok(
            sender,
            &format!("Updated {} on '&e{}&f'.", slot.as_str(), npc.id),
        );
    }
    Ok(0)
}

async fn cmd_edit_line_add(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(text_line) = arg_str(args, "text") else {
        err(sender, "Usage: /npc edit line add <text...>");
        return Ok(0);
    };
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let has_holo = runtime::with_state(|s| s.has_holograms && s.config.use_simple_holograms);
    if !has_holo && !npc.lines.is_empty() {
        err(
            sender,
            "SimpleHolograms is not installed: only 1 name line is supported. Use 'set 1 <text>' or install SimpleHolograms.",
        );
        return Ok(0);
    }
    npc.lines.push(text_line);
    save_and_sync_npc(server, &npc).await;
    ok(
        sender,
        &format!(
            "Updated lines for '&e{}&f' ({} line(s)).",
            npc.id,
            npc.lines.len()
        ),
    );
    Ok(0)
}

async fn cmd_edit_line_set(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let (Some(idx), Some(line_text)) = (
        arg_str(args, "line")
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|i| *i >= 1),
        arg_str(args, "text"),
    ) else {
        err(sender, "Usage: /npc edit line set <line#> <text...>");
        return Ok(0);
    };
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let has_holo = runtime::with_state(|s| s.has_holograms && s.config.use_simple_holograms);
    if !has_holo && idx > 1 {
        err(
            sender,
            "SimpleHolograms is not installed: only line 1 is supported.",
        );
        return Ok(0);
    }
    if idx - 1 < npc.lines.len() {
        npc.lines[idx - 1] = line_text;
    } else if idx - 1 == npc.lines.len() {
        npc.lines.push(line_text);
    } else {
        err(
            sender,
            &format!(
                "Line {idx} is out of range (have {} line(s)).",
                npc.lines.len()
            ),
        );
        return Ok(0);
    }
    save_and_sync_npc(server, &npc).await;
    ok(
        sender,
        &format!(
            "Updated lines for '&e{}&f' ({} line(s)).",
            npc.id,
            npc.lines.len()
        ),
    );
    Ok(0)
}

async fn cmd_edit_line_remove(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let Some(idx) = arg_str(args, "line")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|i| *i >= 1 && *i <= npc.lines.len())
    else {
        err(sender, "Usage: /npc edit line remove <line#>");
        return Ok(0);
    };
    npc.lines.remove(idx - 1);
    save_and_sync_npc(server, &npc).await;
    ok(
        sender,
        &format!(
            "Removed line {idx} from '&e{}&f' ({} line(s) left).",
            npc.id,
            npc.lines.len()
        ),
    );
    Ok(0)
}

async fn cmd_edit_line_clear(
    sender: &CommandSender,
    server: &Server,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    npc.lines.clear();
    save_and_sync_npc(server, &npc).await;
    ok(sender, &format!("Cleared all lines on '&e{}&f'.", npc.id));
    Ok(0)
}

async fn cmd_edit_line_scale(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(scale) = arg_str(args, "value")
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
    else {
        err(sender, "Usage: /npc edit line scale <positive number>");
        return Ok(0);
    };
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    npc.hologram_scale = Some(scale);
    save_and_sync_npc(server, &npc).await;
    ok(
        sender,
        &format!("Set hologram scale on '&e{}&f' to {scale}.", npc.id),
    );
    Ok(0)
}

async fn cmd_edit_line_offset(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(offset) = arg_str(args, "value")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
    else {
        err(sender, "Usage: /npc edit line offset <number>");
        return Ok(0);
    };
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    npc.hologram_offset = Some(offset);
    save_and_sync_npc(server, &npc).await;
    ok(
        sender,
        &format!(
            "Set hologram offset on '&e{}&f' to {}.",
            npc.id,
            yaml::fmt_f64(offset)
        ),
    );
    Ok(0)
}

async fn cmd_edit_line_billboard(
    sender: &CommandSender,
    server: &Server,
    mode: &str,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    npc.hologram_billboard = Some(mode.to_string());
    save_and_sync_npc(server, &npc).await;
    ok(
        sender,
        &format!("Set hologram billboard on '&e{}&f' to {mode}.", npc.id),
    );
    Ok(0)
}

async fn cmd_edit_line_bg(
    sender: &CommandSender,
    server: &Server,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(val) = arg_str(args, "value") else {
        err(
            sender,
            "Usage: /npc edit line bg <#AARRGGBB|transparent|default>",
        );
        return Ok(0);
    };
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    if val.eq_ignore_ascii_case("default") || val.eq_ignore_ascii_case("reset") {
        npc.hologram_background = None;
    } else {
        npc.hologram_background = Some(val.clone());
    }
    save_and_sync_npc(server, &npc).await;
    ok(
        sender,
        &format!("Updated hologram background on '&e{}&f'.", npc.id),
    );
    Ok(0)
}

async fn cmd_edit_line_shadow(
    sender: &CommandSender,
    server: &Server,
    enabled: bool,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    npc.hologram_shadow = enabled;
    save_and_sync_npc(server, &npc).await;
    ok(
        sender,
        &format!(
            "Hologram shadow on '&e{}&f' is now {}.",
            npc.id,
            if enabled { "ON" } else { "OFF" }
        ),
    );
    Ok(0)
}

async fn cmd_edit_line_seethrough(
    sender: &CommandSender,
    server: &Server,
    enabled: bool,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    npc.hologram_see_through = enabled;
    save_and_sync_npc(server, &npc).await;
    ok(
        sender,
        &format!(
            "Hologram see-through on '&e{}&f' is now {}.",
            npc.id,
            if enabled { "ON" } else { "OFF" }
        ),
    );
    Ok(0)
}

async fn cmd_edit_action_list(
    sender: &CommandSender,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    if npc.actions.is_empty() {
        ok(sender, &format!("NPC '&e{}&f' has no actions.", npc.id));
    } else {
        send(sender, &format!("&6Actions for &e{}&6:", npc.id));
        for (i, action) in npc.actions.iter().enumerate() {
            send(
                sender,
                &format!(" &e{}. &f{}", i + 1, action.format_summary()),
            );
        }
    }
    Ok(0)
}

async fn cmd_edit_action_clear(
    sender: &CommandSender,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let Some(npc) = update_npc(&selected.id, |npc| npc.actions.clear()) else {
        return Ok(0);
    };
    runtime::save_npcs_to_disk();
    ok(sender, &format!("Cleared actions on '&e{}&f'.", npc.id));
    Ok(0)
}

async fn cmd_edit_action_remove(
    sender: &CommandSender,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(mut npc) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let Some(idx) = arg_str(args, "index")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|i| *i >= 1 && *i <= npc.actions.len())
    else {
        err(sender, "Usage: /npc edit action remove <#>");
        return Ok(0);
    };
    npc.actions.remove(idx - 1);
    runtime::with_state(|s| {
        s.npcs.insert(State::key(&npc.id), npc.clone());
        s.dirty = true;
    });
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!(
            "Removed action #{idx} from '&e{}&f' ({} action(s) left).",
            npc.id,
            npc.actions.len()
        ),
    );
    Ok(0)
}

async fn cmd_edit_action_add(
    sender: &CommandSender,
    trigger_raw: &str,
    kind_raw: &str,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(value) = arg_str(args, "value") else {
        err(
            sender,
            "Usage: /npc edit action add <right|left|both> <console|player|player_op|message|transfer> <value>",
        );
        return Ok(0);
    };
    let Some(trigger) = ActionTrigger::parse(trigger_raw) else {
        err(sender, "Trigger must be: right, left, or both.");
        return Ok(0);
    };
    let kind = match kind_raw {
        "console" => {
            let cmd = value.trim_start_matches('/').to_string();
            if cmd.is_empty() {
                err(
                    sender,
                    "Usage: /npc edit action add <trigger> console <command>",
                );
                return Ok(0);
            }
            ActionKind::ConsoleCommand(cmd)
        }
        "player" => {
            let cmd = value.trim_start_matches('/').to_string();
            if cmd.is_empty() {
                err(
                    sender,
                    "Usage: /npc edit action add <trigger> player <command>",
                );
                return Ok(0);
            }
            ActionKind::PlayerCommand(cmd)
        }
        "player_op" => {
            let cmd = value.trim_start_matches('/').to_string();
            if cmd.is_empty() {
                err(
                    sender,
                    "Usage: /npc edit action add <trigger> player_op <command>",
                );
                return Ok(0);
            }
            ActionKind::PlayerOpCommand(cmd)
        }
        "message" => ActionKind::Message(value),
        "transfer" => {
            let Some((host, port)) = parse_host_port(&value) else {
                err(
                    sender,
                    "Usage: /npc edit action add <trigger> transfer <host[:port]>",
                );
                return Ok(0);
            };
            ActionKind::Transfer { host, port }
        }
        _ => {
            err(
                sender,
                "Action kind must be: console, player, player_op, message, or transfer.",
            );
            return Ok(0);
        }
    };
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    let Some(npc) = update_npc(&selected.id, |npc| {
        npc.actions.push(NpcAction { trigger, kind });
    }) else {
        return Ok(0);
    };
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!(
            "Added action to '&e{}&f' ({} action(s) total).",
            npc.id,
            npc.actions.len()
        ),
    );
    Ok(0)
}

async fn cmd_edit_permission_clear(
    sender: &CommandSender,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    if update_npc(&selected.id, |npc| npc.permission = None).is_none() {
        return Ok(0);
    }
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!("Cleared permission gate for '&e{}&f'.", selected.id),
    );
    Ok(0)
}

async fn cmd_edit_permission(
    sender: &CommandSender,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(node) = arg_str(args, "node") else {
        err(sender, "Usage: /npc edit permission <node|clear>");
        return Ok(0);
    };
    if node.eq_ignore_ascii_case("clear") || node.eq_ignore_ascii_case("none") {
        return cmd_edit_permission_clear(sender).await;
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    if update_npc(&selected.id, |npc| npc.permission = Some(node.clone())).is_none() {
        return Ok(0);
    }
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!(
            "Set permission gate for '&e{}&f' to '&e{node}&f'.",
            selected.id
        ),
    );
    Ok(0)
}

async fn cmd_edit_cooldown_default(
    sender: &CommandSender,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    if update_npc(&selected.id, |npc| npc.click_cooldown_ms = None).is_none() {
        return Ok(0);
    }
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!("Reset click cooldown for '&e{}&f' to default.", selected.id),
    );
    Ok(0)
}

async fn cmd_edit_cooldown(
    sender: &CommandSender,
    args: &ConsumedArgs,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.edit").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let Some(raw) = arg_str(args, "ms") else {
        err(sender, "Usage: /npc edit cooldown <ms|default>");
        return Ok(0);
    };
    if raw.eq_ignore_ascii_case("default") {
        return cmd_edit_cooldown_default(sender).await;
    }
    let Ok(ms) = raw.parse::<u64>() else {
        err(
            sender,
            "Cooldown must be milliseconds (integer) or 'default'.",
        );
        return Ok(0);
    };
    let Some(selected) = require_selected_npc(sender) else {
        return Ok(0);
    };
    if update_npc(&selected.id, |npc| npc.click_cooldown_ms = Some(ms)).is_none() {
        return Ok(0);
    }
    runtime::save_npcs_to_disk();
    ok(
        sender,
        &format!("Set click cooldown for '&e{}&f' to {ms}ms.", selected.id),
    );
    Ok(0)
}

async fn cmd_reload(
    sender: &CommandSender,
    server: &Server,
) -> pumpkin_plugin_api::Result<i32, CommandError> {
    if !permitted(sender, "npc.reload").await {
        err(sender, "You don't have permission.");
        return Ok(0);
    }
    let cfg_result = runtime::with_state(|s| runtime::try_reload_config(&s.data_folder));
    match cfg_result {
        Ok(cfg) => runtime::with_state(|s| s.config = cfg),
        Err(msg) => {
            err(
                sender,
                &format!("Config reload warning: {msg} (keeping previous config)."),
            );
        }
    }
    if !runtime::load_all(server, false).await {
        err(
            sender,
            "Reload refused: npcs.yml could not be parsed cleanly.",
        );
        return Ok(0);
    }
    let holo_note = if runtime::with_state(|s| s.has_holograms) {
        "SimpleHolograms IPC active"
    } else {
        "SimpleHolograms not detected (1-line fallback)"
    };
    let count = runtime::with_state(|s| s.npcs.len());
    ok(sender, &format!("Reloaded {count} NPC(s) ({holo_note})."));
    Ok(0)
}

async fn save_and_sync_npc(server: &Server, npc: &NpcData) {
    runtime::with_state(|s| {
        s.npcs.insert(State::key(&npc.id), npc.clone());
        s.dirty = true;
    });
    let _ = runtime::sync_npc(server, npc).await;
    runtime::save_npcs_to_disk();
}

fn update_npc(id: &str, f: impl FnOnce(&mut NpcData)) -> Option<NpcData> {
    runtime::with_state(|s| {
        let key = State::key(id);
        let npc = s.npcs.get_mut(&key)?;
        f(npc);
        s.dirty = true;
        Some(npc.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_start_handles_spaces_and_unicode() {
        assert_eq!(word_start(""), 0);
        assert_eq!(word_start("hello"), 0);
        assert_eq!(word_start("hello "), 6);
        assert_eq!(word_start("hello world"), 6);
        assert_eq!(word_start("npc 欢迎"), 4);
    }

    #[test]
    fn filters_candidates_case_insensitively() {
        let items = vec!["Steve".to_string(), "Alex".to_string(), "Ari".to_string()];
        assert_eq!(filter_candidates(items.clone(), ""), items);
        assert_eq!(filter_candidates(items.clone(), "a"), vec!["Alex", "Ari"]);
        assert_eq!(filter_candidates(items, "AL"), vec!["Alex"]);
    }

    #[test]
    fn generates_unique_ids_from_display_names() {
        let mut state = State::new(
            crate::config::Config::default(),
            std::path::PathBuf::from("."),
        );
        let first = state.generate_npc_id("&6&lShop Keeper!");
        assert_eq!(first, "shop_keeper");
        let loc = Location::new("world", 0.0, 64.0, 0.0, 0.0, 0.0);
        state
            .npcs
            .insert(first.clone(), NpcData::new(first, "mannequin", loc));
        assert_eq!(state.generate_npc_id("&6Shop Keeper"), "shop_keeper_2");
        assert_eq!(state.generate_npc_id("!!!"), "npc");
    }
}
