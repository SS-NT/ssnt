//! Test scene for the flatland GI. Saves frames to the directory in `GI_ROOM_OUT` and exits.
//!
//! Two rooms separated by a wall with a window, lit by a single light in the first room.

use std::collections::HashMap;

use bevy::{
    prelude::*,
    render::view::screenshot::{save_to_disk, Screenshot},
};
use gi::LightOccluder2d;
use gi::{FlatlandGiCamera, FlatlandGiImages, FlatlandGiPlugin, FlatlandGiSettings, GiDebugMode};

#[derive(Clone, Copy, PartialEq)]
enum Tile {
    Wall,
    Window,
}

/// Distance of the visible wall faces from the tile center, as in the wall models
const FACE: f32 = 0.375;

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, FlatlandGiPlugin))
        .insert_resource(GlobalAmbientLight {
            brightness: 0.0,
            ..default()
        })
        .add_systems(Startup, setup)
        .add_systems(Update, capture)
        .run();
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut tiles = HashMap::new();
    for x in -1..=6 {
        for z in [-1, 6, 12] {
            tiles.insert((x, z), Tile::Wall);
        }
    }
    for z in -1..=12 {
        for x in [-1, 6] {
            tiles.insert((x, z), Tile::Wall);
        }
    }
    tiles.insert((2, 6), Tile::Window);
    // Windows in line with walls on the lit side
    tiles.insert((1, -1), Tile::Window);
    tiles.insert((-1, 1), Tile::Window);
    // A wall sticking into the first room, for an inside corner away from the outer walls
    for z in 0..=2 {
        tiles.insert((3, z), Tile::Wall);
    }

    let material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.8, 0.8, 0.8),
        perceptual_roughness: 0.9,
        ..default()
    });
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(40.0, 40.0))),
        MeshMaterial3d(material.clone()),
        Transform::from_xyz(2.5, 0.0, 5.5),
    ));

    for (&(x, z), &tile) in &tiles {
        // Faces towards other tiles reach the tile border, the others are set back
        let side = |dx, dz| {
            if tiles.contains_key(&(x + dx, z + dz)) {
                0.5
            } else {
                FACE
            }
        };
        let min = Vec2::new(-side(-1, 0), -side(0, -1));
        let max = Vec2::new(side(1, 0), side(0, 1));
        let size = max - min;
        let center = (min + max) / 2.0;
        let height = if tile == Tile::Wall { 2.0 } else { 0.75 };

        commands.spawn((
            Mesh3d(meshes.add(Cuboid::new(size.x, height, size.y))),
            MeshMaterial3d(material.clone()),
            Transform::from_xyz(x as f32 + center.x, height / 2.0, z as f32 + center.y),
        ));
        commands.spawn((
            Transform::from_xyz(x as f32, 1.0, z as f32),
            LightOccluder2d {
                transmittance: if tile == Tile::Wall { 0.0 } else { 0.5 },
                ..default()
            },
        ));
    }

    commands.spawn((
        PointLight {
            range: 10.0,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(-0.5, 2.0, 3.5),
        Visibility::Hidden,
    ));

    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(2.5, 13.0, 12.0).looking_at(Vec3::new(2.5, 0.0, 4.5), Vec3::Y),
        FlatlandGiCamera,
    ));
}

const VIEWS: [(Vec3, Vec3); 6] = [
    // Overview
    (Vec3::new(2.5, 13.0, 12.0), Vec3::new(2.5, 0.0, 4.5)),
    // Inside corners of the first room, from above
    (Vec3::new(1.5, 7.0, 4.5), Vec3::new(1.5, 0.0, 1.5)),
    // End of the wall sticking into the room, from straight above
    (Vec3::new(2.6, 3.0, 2.8), Vec3::new(2.6, 0.0, 2.5)),
    // Window seen from the second room
    (Vec3::new(2.5, 5.0, 11.0), Vec3::new(2.5, 0.0, 6.5)),
    // Window between walls in the lit room, from inside and from above
    (Vec3::new(1.0, 2.5, 2.5), Vec3::new(1.0, 0.8, -1.0)),
    (Vec3::new(1.0, 4.0, 0.5), Vec3::new(1.0, 0.0, -1.0)),
];

fn capture(
    mut commands: Commands,
    time: Res<Time>,
    images: Res<FlatlandGiImages>,
    mut settings: ResMut<FlatlandGiSettings>,
    mut lights: Query<&mut Visibility, With<PointLight>>,
    mut camera: Single<&mut Transform, With<Camera3d>>,
    mut step: Local<usize>,
    mut next: Local<f32>,
    mut pending: Local<Option<String>>,
    mut exit: MessageWriter<AppExit>,
) {
    let directory = std::env::var("GI_ROOM_OUT").unwrap_or_else(|_| ".".to_owned());
    let mut shot = |name: String| {
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(format!("{directory}/{name}.png")));
    };
    if time.elapsed_secs() < *next {
        return;
    }
    // Shots are taken a frame before the state changes, they capture the frame they are requested in
    if let Some(name) = pending.take() {
        shot(name);
        return;
    }
    *next = time.elapsed_secs() + 1.0;
    // The first steps let the bounces settle
    let index = step.saturating_sub(3);
    *step += 1;
    if *step <= 3 {
        return;
    }
    let hybrid = index >= VIEWS.len();
    if index < VIEWS.len() * 2 {
        let mode = if hybrid { "hybrid" } else { "indirect" };
        *pending = Some(format!("{mode}{}", index % VIEWS.len()));
    }
    if index == VIEWS.len() * 2 {
        settings.debug = GiDebugMode::Indirect;
        *pending = Some("debug_indirect".to_owned());
        commands.spawn((
            ImageNode {
                image: images.debug.clone(),
                rect: Some(Rect::new(190.0, 190.0, 330.0, 330.0)),
                ..default()
            },
            Node {
                width: px(840),
                height: px(840),
                ..default()
            },
        ));
    } else if index == VIEWS.len() * 2 + 1 {
        settings.debug = GiDebugMode::Total;
        *pending = Some("debug_total".to_owned());
    } else if index == VIEWS.len() * 2 + 2 {
        settings.debug = GiDebugMode::Scene;
        *pending = Some("debug_scene".to_owned());
    } else if index > VIEWS.len() * 2 + 3 {
        exit.write(AppExit::Success);
    }
    if index < VIEWS.len() * 2 {
        let (position, target) = VIEWS[index % VIEWS.len()];
        **camera = Transform::from_translation(position).looking_at(target, Vec3::Y);
        let visibility = if hybrid {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        lights.iter_mut().for_each(|mut v| *v = visibility);
    }
}
