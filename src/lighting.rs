use bevy::prelude::*;
use bevy_rapier3d::prelude::{Collider, CollisionGroups};
use gi::{FlatlandGiPlugin, LightOccluder2d};

fn add_structure_occluders(
    colliders: Query<
        (Entity, &Collider, &CollisionGroups),
        (Added<CollisionGroups>, Without<LightOccluder2d>),
    >,
    mut commands: Commands,
) {
    for (entity, collider, groups) in &colliders {
        if !groups
            .memberships
            .intersects(physics::STRUCTURE_GROUP | physics::DOOR_PANEL_GROUP)
        {
            continue;
        }
        let Some(cuboid) = collider.as_cuboid() else {
            continue;
        };
        let half_extents = cuboid.half_extents();
        commands.entity(entity).insert(LightOccluder2d {
            half_extents: Vec2::new(half_extents.x, half_extents.z),
            ..default()
        });
    }
}

pub struct LightingPlugin;

impl Plugin for LightingPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(FlatlandGiPlugin)
            .add_systems(Update, add_structure_occluders);
    }
}
