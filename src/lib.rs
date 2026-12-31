//! SimpleNPC — persistent NPC plugin for PumpkinMC.

pub mod commands;
pub mod config;
pub mod data;
pub mod hologram;
pub mod http;
pub mod packet;
pub mod runtime;
pub mod store;
pub mod text;
pub mod yaml;

use std::sync::Mutex;

use pumpkin_plugin_api::events::{
    EntityMountEvent, EventPriority, InventoryClickEvent, InventoryCloseEvent,
    PlayerInteractEntityEvent, PlayerJoinEvent, PlayerLeaveEvent, VehicleEnterEvent,
};
use pumpkin_plugin_api::events_wit::EntityInteractionAction;
use pumpkin_plugin_api::permission::{Permission, PermissionDefault, PermissionLevel};
use pumpkin_plugin_api::{
    Context, EventHandler, EventRef, Plugin, PluginMetadata, Server, register_plugin,
};

pub const PLUGIN_NAME: &str = "SimpleNPC";

static LOOK_TASK: Mutex<Option<u32>> = Mutex::new(None);

register_plugin!(SimpleNpcPlugin);

pub struct SimpleNpcPlugin;

impl Plugin for SimpleNpcPlugin {
    fn new() -> Self {
        Self
    }

    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: PLUGIN_NAME.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["Rennex07".to_string()],
            description: "Simple persistent NPCs with mannequin skins, glow colors, click actions, equipment GUI, and optional SimpleHolograms IPC".to_string(),
            dependencies: vec![],
            permissions: vec![
                pumpkin_plugin_api::permissions::FS_READ_DATA.to_string(),
                pumpkin_plugin_api::permissions::FS_WRITE_DATA.to_string(),
                pumpkin_plugin_api::permissions::HTTP_OUTBOUND.to_string(),
            ],
        }
    }

    async fn on_load(&self, context: Context) -> pumpkin_plugin_api::Result<()> {
        let data_folder = std::path::PathBuf::from(context.get_data_folder());
        let cfg = runtime::load_config(&data_folder);
        runtime::init(cfg, data_folder);

        register_permissions(&context);
        context
            .register_command(commands::build_npc_command(), "npc.command".to_owned())
            .await;

        context.register_event_handler::<PlayerInteractEntityEvent, _>(
            InteractHandler,
            EventPriority::Normal,
            true,
        );
        context.register_event_handler::<PlayerJoinEvent, _>(
            JoinHandler,
            EventPriority::Normal,
            false,
        );
        context.register_event_handler::<PlayerLeaveEvent, _>(
            LeaveHandler,
            EventPriority::Normal,
            false,
        );
        context.register_event_handler::<InventoryClickEvent, _>(
            EquipClickHandler,
            EventPriority::Normal,
            true,
        );
        context.register_event_handler::<InventoryCloseEvent, _>(
            EquipCloseHandler,
            EventPriority::Normal,
            false,
        );
        context.register_event_handler::<EntityMountEvent, _>(
            EntityMountHandler,
            EventPriority::Normal,
            true,
        );
        context.register_event_handler::<VehicleEnterEvent, _>(
            VehicleEnterHandler,
            EventPriority::Normal,
            true,
        );

        let server = context.get_server();
        let swept = runtime::sweep_tagged_entities(&server);
        if swept > 0 {
            tracing::info!("Removed {swept} stale SimpleNPC entities");
        }
        runtime::load_all(&server, true).await;

        let interval = runtime::with_state(|s| s.config.look_interval_ticks.max(1));
        let task = pumpkin_plugin_api::scheduler::schedule_repeating_task(
            20,
            interval,
            |server| async move {
                runtime::tick_look_at(&server).await;
            },
        );
        *LOOK_TASK.lock().unwrap_or_else(|e| e.into_inner()) = Some(task);

        tracing::info!("SimpleNPC v{} enabled", env!("CARGO_PKG_VERSION"));
        Ok(())
    }

    async fn on_unload(&self, context: Context) -> pumpkin_plugin_api::Result<()> {
        if let Some(task) = LOOK_TASK.lock().unwrap_or_else(|e| e.into_inner()).take() {
            pumpkin_plugin_api::scheduler::cancel_task(task);
        }
        runtime::flush_dirty_saves();
        runtime::despawn_all(&context.get_server());
        tracing::info!("SimpleNPC disabled");
        Ok(())
    }
}

struct InteractHandler;

impl EventHandler<PlayerInteractEntityEvent> for InteractHandler {
    async fn handle(&self, server: Server, event: EventRef<'_, PlayerInteractEntityEvent>) {
        let Ok(mut ev) = event.get() else { return };
        let is_attack = matches!(ev.action, EntityInteractionAction::Attack);
        let handled =
            runtime::handle_interaction(&server, &ev.player, ev.entity_id, is_attack).await;
        if handled {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct JoinHandler;

impl EventHandler<PlayerJoinEvent> for JoinHandler {
    async fn handle(&self, server: Server, event: EventRef<'_, PlayerJoinEvent>) {
        let Ok(ev) = event.get() else { return };
        runtime::sync_all_to_player(&server, &ev.player).await;
    }
}

struct LeaveHandler;

impl EventHandler<PlayerLeaveEvent> for LeaveHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerLeaveEvent>) {
        let Ok(ev) = event.get() else { return };
        let uuid = runtime::uuid_key(&ev.player.get_id());
        runtime::prune_player(&uuid);
    }
}

struct EquipClickHandler;

impl EventHandler<InventoryClickEvent> for EquipClickHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, InventoryClickEvent>) {
        let Ok(mut ev) = event.get() else { return };
        let id = ev.player.get_id();
        let uuid_key = format!("{:016x}{:016x}", id.high, id.low);
        let in_equip_gui = runtime::with_state(|s| s.open_equip_guis.contains_key(&uuid_key));
        if !in_equip_gui {
            return;
        }
        // Cancel clicks on filler glass-pane slots inside the 27-slot chest GUI.
        if (0..27).contains(&ev.raw_slot)
            && crate::data::EquipSlot::from_gui_slot(ev.raw_slot as u32).is_none()
        {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct EquipCloseHandler;

impl EventHandler<InventoryCloseEvent> for EquipCloseHandler {
    async fn handle(&self, server: Server, event: EventRef<'_, InventoryCloseEvent>) {
        let Ok(ev) = event.get() else { return };
        let id = ev.player.get_id();
        let uuid_key = format!("{:016x}{:016x}", id.high, id.low);
        runtime::save_equip_gui(&server, &uuid_key).await;
    }
}

struct EntityMountHandler;

impl EventHandler<EntityMountEvent> for EntityMountHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, EntityMountEvent>) {
        let Ok(mut ev) = event.get() else { return };
        let is_npc = runtime::with_state(|s| {
            s.by_entity_id.contains_key(&ev.entity_id)
                || s.by_entity_id.contains_key(&ev.mounted_id)
        });
        if is_npc {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

struct VehicleEnterHandler;

impl EventHandler<VehicleEnterEvent> for VehicleEnterHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, VehicleEnterEvent>) {
        let Ok(mut ev) = event.get() else { return };
        let is_npc = runtime::with_state(|s| {
            s.by_entity_id.contains_key(&ev.entered_id)
                || s.by_entity_id.contains_key(&ev.vehicle_id)
        });
        if is_npc {
            ev.cancelled = true;
            let _ = event.set(ev);
        }
    }
}

fn register_permissions(context: &Context) {
    let nodes = [
        (
            "npc.command",
            "Access /npc root command",
            PermissionDefault::Allow,
        ),
        (
            "npc.admin",
            "Full access to SimpleNPC",
            PermissionDefault::Op(PermissionLevel::Three),
        ),
        (
            "npc.create",
            "Create NPCs",
            PermissionDefault::Op(PermissionLevel::Three),
        ),
        (
            "npc.edit",
            "Edit NPC settings, skins, lines, and actions",
            PermissionDefault::Op(PermissionLevel::Three),
        ),
        (
            "npc.delete",
            "Delete NPCs",
            PermissionDefault::Op(PermissionLevel::Three),
        ),
        (
            "npc.list",
            "List and inspect NPCs",
            PermissionDefault::Op(PermissionLevel::Three),
        ),
        (
            "npc.tp",
            "Teleport to NPCs",
            PermissionDefault::Op(PermissionLevel::Three),
        ),
        (
            "npc.equip",
            "Edit NPC equipment",
            PermissionDefault::Op(PermissionLevel::Three),
        ),
        (
            "npc.reload",
            "Reload SimpleNPC config and data",
            PermissionDefault::Op(PermissionLevel::Three),
        ),
    ];

    for (suffix, description, default) in nodes {
        let perm = Permission {
            node: format!("{PLUGIN_NAME}:{suffix}"),
            description: description.to_string(),
            default,
            children: vec![],
        };
        let node = perm.node.clone();
        if let Err(err) = context.register_permission(&perm) {
            tracing::warn!("Could not register permission {node}: {err}");
        }
    }
}
