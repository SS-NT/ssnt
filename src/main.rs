#![allow(clippy::type_complexity)]

mod admin;
mod body;
mod camera;
mod combat;
mod communication;
mod components;
mod config;
mod construction;
mod customization;
mod debug;
mod doors;
mod interaction;
mod items;
mod job;
#[cfg(feature = "client")]
mod lighting;
mod movement;
mod round;
mod scene;
mod ui;

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use admin::AdminPlugin;
use bevy::app::ScheduleRunnerPlugin;
use bevy::asset::AssetPlugin;
use bevy::log::LogPlugin;
use bevy::prelude::*;
use bevy::scene::ScenePlugin;
use bevy::tasks::{AsyncComputeTaskPool, Task};
use bevy_rapier3d::plugin::{NoUserData, RapierPhysicsPlugin};
use bevy_rapier3d::prelude::Collider;
use byond::tgm::TgmLoader;
use clap::{Parser, Subcommand};
use config::ServerConfig;
use futures_lite::future;
use maps::TileMapData;
use networking::identity::EntityCommandsExt as NetworkingEntityCommandsExt;
use networking::{NetworkRole, NetworkingPlugin, ServerAuthentication};

#[cfg(feature = "client")]
use {
    bevy_egui::EguiPlugin,
    camera::TopDownCamera,
    networking::spawning::ClientControlled,
    networking::{ClientEvent, ConnectToken, TargetServer, UserData},
};

/// How many ticks the server runs per second
pub const SERVER_TPS: u32 = 60;

#[derive(Parser, Resource)]
struct Args {
    #[clap(subcommand)]
    command: Option<ArgCommands>,
}

#[derive(Subcommand)]
enum ArgCommands {
    /// host a server
    Host {
        #[clap(default_value_t = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(0, 0, 0, 0), 33998u16)))]
        bind_address: SocketAddr,
        /// overrides the public address of the server.
        /// set this when hosting behind NAT (ex. a home router)
        #[clap(long)]
        public_address: Option<IpAddr>,
    },
    #[cfg(feature = "client")]
    /// join a game
    Join { address: SocketAddr, name: String },
    #[cfg(feature = "client")]
    /// join a game using a connection token
    JoinToken {
        /// base64 encoded connection token
        token: String,
    },
}

fn main() {
    let args = Args::parse();
    let role = match args.command {
        Some(ArgCommands::Host { .. }) => NetworkRole::Server,
        _ => NetworkRole::Client,
    };
    let networking_plugin = NetworkingPlugin { role };

    let mut app = App::new();
    app.register_type::<Player>();

    match role {
        NetworkRole::Server => {
            match config::load_server_config() {
                Ok(config) => app.insert_resource(config),
                Err(err) => {
                    error!("Error loading server configuration: {}", err);
                    return;
                }
            };

            // The headless server has no glTF loader, so `.bsn` scenes referencing `.glb#…`
            // mesh/material handles would never reach `LoadedWithDependencies` due to load failures.
            // We ignore those components here.
            app.insert_resource(bevy::scene::BsnIgnoredComponents(
                [
                    "bevy_mesh::components::Mesh3d".to_owned(),
                    "bevy_pbr::mesh_material::MeshMaterial3d<bevy_pbr::pbr_material::StandardMaterial>".to_owned(),
                    "maps::adjacency::TilemapAdjacency".to_owned(),
                    "maps::adjacency::AdjacencyMesh".to_owned(),
                    "gi::LightOccluder2d".to_owned(),
                ]
                .into_iter()
                .collect(),
            ));

            let runner =
                ScheduleRunnerPlugin::run_loop(Duration::from_secs_f64(1f64 / SERVER_TPS as f64));
            app.add_plugins((
                MinimalPlugins.set(runner),
                TransformPlugin,
                AssetPlugin::default(),
                LogPlugin::default(),
                bevy::state::app::StatesPlugin,
                ScenePlugin,
                networking_plugin,
            ))
            .init_asset::<byond::tgm::TileMap>()
            .register_type::<Vec<Entity>>()
            .register_asset_loader(TgmLoader)
            .add_systems(Startup, (setup_server, config::server_startup))
            .add_systems(Update, (convert_tgm_map, create_tilemap_from_converted));
        }
        NetworkRole::Client => {
            #[cfg(feature = "client")]
            app.add_plugins((
                DefaultPlugins
                    .set(WindowPlugin {
                        primary_window: Some(Window {
                            title: "Space Station Nanotrasen".to_owned(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    })
                    .set(bevy::gltf::GltfPlugin {
                        label_mode: bevy::gltf::GltfLabelMode::Names,
                        ..default()
                    }),
                networking_plugin,
                camera::CameraPlugin,
                EguiPlugin::default(),
                debug::DebugPlugin,
                lighting::LightingPlugin,
            ))
            .insert_resource(ClearColor(Color::srgb(
                44.0 / 255.0,
                68.0 / 255.0,
                107.0 / 255.0,
            )))
            .add_systems(Startup, setup_client)
            .add_systems(Update, (set_camera_target, clean_entities_on_disconnect))
            .init_state::<GameState>();

            #[cfg(all(feature = "client", feature = "profile"))]
            app.add_plugins((
                bevy::diagnostic::FrameTimeDiagnosticsPlugin::default(),
                bevy::render::diagnostic::RenderDiagnosticsPlugin,
                bevy::diagnostic::LogDiagnosticsPlugin::default(),
            ));
            #[cfg(not(feature = "client"))]
            panic!("Compiled without client support");
        }
    };
    app.add_plugins((
        RapierPhysicsPlugin::<NoUserData>::default(),
        physics::PhysicsPlugin,
        scene::ScenePlugin,
        movement::MovementPlugin,
        maps::MapPlugin,
        AdminPlugin,
        items::ItemPlugin,
        body::BodyPlugin,
        round::RoundPlugin,
        job::JobPlugin,
        interaction::InteractionPlugin,
        construction::ConstructionPlugin,
        combat::CombatPlugin,
        communication::CommunicationPlugin,
        customization::CustomizationPlugin,
    ))
    .add_plugins((ui::UiPlugin, doors::DoorPlugin))
    .insert_resource(args)
    .add_systems(Startup, setup_shared)
    .run();
}

#[derive(Clone, Eq, PartialEq, Debug, Default, Hash, States)]
enum GameState {
    #[default]
    Splash,
    MainMenu,
    Joining,
    Game,
}

/// A component that prevents an entity from being deleted when joining or leaving a server.
#[derive(Component)]
#[component(storage = "SparseSet")]
struct KeepOnServerChange;

#[derive(Component, Reflect)]
#[reflect(Component, Default)]
pub struct Player {
    pub target_velocity: Vec2,
    pub acceleration: f32,
    pub max_acceleration_force: f32,
    pub max_velocity: f32,
    pub target_direction: Vec2,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            max_velocity: 5.0,
            acceleration: 20.0,
            max_acceleration_force: 1000.0,
            target_velocity: Vec2::ZERO,
            target_direction: Vec2::ZERO,
        }
    }
}

#[derive(Clone, Resource)]
pub struct Map {
    pub handle: Handle<byond::tgm::TileMap>,
    pub spawned: bool,
}

fn setup_shared(mut commands: Commands) {
    // Spawn ground plane
    commands.spawn((
        Transform::from_xyz(0.0, -0.5, 0.0),
        Collider::cuboid(1000.0, 0.5, 1000.0),
        KeepOnServerChange,
    ));
}

fn setup_server(args: Res<Args>, server_config: Res<ServerConfig>, mut commands: Commands) {
    match args.command.as_ref().unwrap() {
        &ArgCommands::Host {
            bind_address,
            public_address,
        } => {
            let authentication = match &server_config.registration {
                Some(registration) => {
                    info!("Running server in authenticated mode");
                    ServerAuthentication::Secure {
                        private_key: registration.private_key,
                    }
                }
                None => {
                    info!("No server registration configured, running in unauthenticated mode (users are not verified)");
                    ServerAuthentication::Unsecure
                }
            };
            let (server, transport) =
                networking::create_server(bind_address, public_address, authentication);
            commands.insert_resource(server);
            commands.insert_resource(transport);
        }
        #[cfg(feature = "client")]
        _ => panic!("Missing commandline argument"),
    };
}

#[cfg(feature = "client")]
fn setup_client(
    mut commands: Commands,
    args: Res<Args>,
    mut client_events: MessageWriter<ClientEvent>,
    mut state: ResMut<NextState<GameState>>,
) {
    // TODO: Replace with on-station lights
    commands.insert_resource(GlobalAmbientLight {
        brightness: 0.1,
        ..Default::default()
    });
    commands.insert_resource(bevy::light::PointLightShadowMap { size: 512 });

    let temporary_camera_target = commands.spawn(GlobalTransform::default()).id();

    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(-2.0, 2.5, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
        TopDownCamera::new(temporary_camera_target),
        camera::MainCamera,
        gi::FlatlandGiCamera,
        KeepOnServerChange,
    ));

    // Connect with IP
    if let Some(ArgCommands::Join { address, name }) = &args.command {
        state.set(GameState::MainMenu);
        client_events.write(ClientEvent::Join(TargetServer::Raw(*address)));
        commands.insert_resource(UserData {
            username: name.clone(),
        });
    }

    // Connect with a token from the central server
    if let Some(ArgCommands::JoinToken { token }) = &args.command {
        state.set(GameState::MainMenu);

        let token_data = base64::decode(token).expect("invalid token: not valid base64");
        let mut reader = std::io::Cursor::new(token_data);
        let token = ConnectToken::read(&mut reader).expect("invalid token: not a connection token");
        client_events.write(ClientEvent::Join(TargetServer::Token(Box::new(token))));

        commands.insert_resource(UserData {
            username: "Change me".to_owned(),
        });
    }
}

#[cfg(feature = "client")]
/// Delete all entities when leaving a server, except entities with [`KeepOnServerChange`].
fn clean_entities_on_disconnect(
    mut events: MessageReader<ClientEvent>,
    to_delete: Query<
        Entity,
        (
            With<Transform>,
            Without<ChildOf>,
            Without<KeepOnServerChange>,
        ),
    >,
    mut commands: Commands,
) {
    let has_disconnected = events
        .read()
        .any(|e| matches!(e, ClientEvent::Disconnected(_)));
    if !has_disconnected {
        return;
    }

    // TODO: Optimize deletion?
    for entity in to_delete.iter() {
        commands.entity(entity).despawn();
    }
}

#[cfg(feature = "client")]
fn set_camera_target(
    query: Query<Entity, Added<ClientControlled>>,
    mut camera: Query<&mut TopDownCamera, Without<ClientControlled>>,
) {
    for entity in query.iter() {
        if let Ok(mut camera) = camera.single_mut() {
            camera.target = entity;
        }
    }
}

#[derive(Component)]
struct ConvertByondMap(Task<TileMapData>);

fn convert_tgm_map(
    mut commands: Commands,
    map_resource: Option<ResMut<Map>>,
    tilemaps: Res<Assets<byond::tgm::TileMap>>,
) {
    if let Some(res) = map_resource {
        if let Some(map) = tilemaps.get(&res.handle) {
            let map_copy = byond::tgm::TileMap::clone(map);
            let thread_pool = AsyncComputeTaskPool::get();
            let task =
                thread_pool.spawn(async move { byond::tgm::conversion::to_map_data(&map_copy) });
            let new_entity = commands.spawn(ConvertByondMap(task)).id();
            info!("Scheduled tgm map conversion (entity={:?})", new_entity);
            commands.remove_resource::<Map>();
        }
    }
}

fn create_tilemap_from_converted(
    mut commands: Commands,
    mut map_tasks: Query<(Entity, &mut ConvertByondMap)>,
) {
    for (entity, mut map_task) in map_tasks.iter_mut() {
        if let Some(map_data) = future::block_on(future::poll_once(&mut map_task.0)) {
            commands
                .entity(entity)
                .remove::<ConvertByondMap>()
                .insert((map_data, Transform::default(), Visibility::default()))
                .networked();
            info!("Map conversion finished and applied (entity={:?})", entity);
        }
    }
}
