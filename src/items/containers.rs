use bevy::{
    ecs::{
        lifecycle::HookContext,
        system::{Command, SystemState},
        world::DeferredWorld,
    },
    platform::collections::{HashMap, HashSet},
    prelude::*,
    transform::helper::TransformHelper,
};
use networking::{
    identity::{NetworkIdentities, NetworkIdentity},
    is_server,
    spawning::ClientControls,
    visibility::{NetworkVisibilities, VisibilitySystem},
    ConnectionId, NetworkSet, Players,
};
use physics::SetPhysicsCommand;
use utils::task::{Task, Tasks};

use super::{Item, StoredItem};

mod ui;

use ui::ContainerUi;
pub(crate) use ui::{
    commit_item_move, item_drag_source, item_drop_zone, ContainerDropSet, DraggedItem,
};

pub struct ContainerPlugin;

impl Plugin for ContainerPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Container>()
            .register_type::<DisplayContainer>();
        if is_server(app) {
            app.init_resource::<Tasks<MoveItem>>()
                .add_systems(
                    PreUpdate,
                    item_in_container_visibility
                        .in_set(NetworkSet::ServerVisibility)
                        .after(VisibilitySystem::GridVisibility),
                )
                .add_systems(Update, do_item_move);
        }

        app.add_plugins(ui::ContainerUiPlugin);
    }
}

#[derive(Component, Reflect)]
#[reflect(Component, Default)]
#[component(on_remove = remove_container)]
pub struct Container {
    size: UVec2,
    // Occupancy index for StoredItem, maintained by the transfer system.
    items: HashMap<UVec2, Entity>,
    /// What entity any items should be nested under. Defaults to the container entity if `None`.
    pub attach_to: Option<Entity>,
    pub relative_position: Vec3,
    /// The items remain visible when stored
    pub items_visible: bool,
}

impl Default for Container {
    fn default() -> Self {
        Container {
            size: (1, 1).into(),
            items: Default::default(),
            attach_to: None,
            relative_position: Vec3::ZERO,
            items_visible: false,
        }
    }
}

impl Container {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn can_fit(&self, world: &World, item: Entity, size: UVec2, position: UVec2) -> bool {
        if size.x == 0
            || size.y == 0
            || size.x > self.size.x
            || size.y > self.size.y
            || position.x > self.size.x - size.x
            || position.y > self.size.y - size.y
        {
            return false;
        }

        for (&other_position, &entity) in &self.items {
            // Moving within the same container must not collide with the item's old slot.
            if entity == item {
                continue;
            }
            let Some(other) = world.get::<Item>(entity) else {
                return false;
            };
            let x_overlap = position.x < other_position.x.saturating_add(other.size.x)
                && other_position.x < position.x + size.x;
            let y_overlap = position.y < other_position.y.saturating_add(other.size.y)
                && other_position.y < position.y + size.y;
            if x_overlap && y_overlap {
                return false;
            }
        }
        true
    }

    fn find_space(&self, world: &World, item: Entity, size: UVec2) -> Option<UVec2> {
        if size.x == 0 || size.y == 0 || size.x > self.size.x || size.y > self.size.y {
            return None;
        }
        for y in 0..=self.size.y - size.y {
            for x in 0..=self.size.x - size.x {
                let position = UVec2::new(x, y);
                if self.can_fit(world, item, size, position) {
                    return Some(position);
                }
            }
        }
        None
    }

    pub fn iter(&self) -> impl Iterator<Item = (&UVec2, &Entity)> {
        self.items.iter()
    }
}

/// A component on containers which show their contents to everyone in the area.
#[derive(Component, Default, Reflect)]
#[reflect(Component, Default)]
pub struct DisplayContainer;

/// An event requesting to move an item from or into a container.
#[derive(Debug)]
pub struct MoveItem {
    pub item: Entity,
    pub container: Option<Entity>,
    pub position: Option<UVec2>,
}

impl Task for MoveItem {
    type Result = MoveItemResult;
}

pub struct MoveItemResult {
    success: bool,
}

impl MoveItemResult {
    pub fn was_success(&self) -> bool {
        self.success
    }
}

// Each task commits before the next task reads the world. In particular, inserting or
// removing StoredItem and changing the parent cannot be deferred until the end of the batch.
fn do_item_move(world: &mut World, transforms: &mut SystemState<TransformHelper>) {
    world.resource_scope(|world, mut tasks: Mut<Tasks<MoveItem>>| {
        tasks.process(|data| {
            let success = move_item(world, transforms, &data);
            if !success {
                warn!(task = ?data, "Could not move item");
            }
            MoveItemResult { success }
        });
    });
}

fn move_item(
    world: &mut World,
    transforms: &mut SystemState<TransformHelper>,
    data: &MoveItem,
) -> bool {
    let Some(item) = world.get::<Item>(data.item) else {
        return false;
    };
    let size = item.size;
    let source = world
        .get::<StoredItem>(data.item)
        .map(|stored| (*stored.container, *stored.slot));
    if let Some((container, slot)) = source {
        if !world
            .get::<Container>(container)
            .is_some_and(|c| c.items.get(&slot) == Some(&data.item))
        {
            return false;
        }
    }

    let Some(destination) = data.container else {
        if source.is_some() {
            let transform = drop_transform(world, transforms, data.item);
            drop_item(world, data.item, transform);
        }
        return true;
    };

    // Resolve everything that can fail before removing the item from its old slot.
    let Some(container) = world.get::<Container>(destination) else {
        return false;
    };
    let parent = container.attach_to.unwrap_or(destination);
    let visible = container.items_visible;
    if world.get_entity(parent).is_err()
        || chain_contains_item(world, destination, data.item, |world, entity| {
            world.get::<StoredItem>(entity).map(StoredItem::container)
        })
        || chain_contains_item(world, destination, data.item, |world, entity| {
            world.get::<ChildOf>(entity).map(ChildOf::parent)
        })
        || (parent != destination
            && chain_contains_item(world, parent, data.item, |world, entity| {
                world.get::<ChildOf>(entity).map(ChildOf::parent)
            }))
    {
        return false;
    }
    if !source.is_some_and(|(old, _)| old == destination)
        && container.items.values().any(|&entity| entity == data.item)
    {
        return false;
    }
    let position = match data.position {
        Some(position) if container.can_fit(world, data.item, size, position) => position,
        Some(_) => return false,
        None => match container.find_space(world, data.item, size) {
            Some(position) => position,
            None => return false,
        },
    };

    if let Some((old, slot)) = source {
        world.get_mut::<Container>(old).unwrap().items.remove(&slot);
    }
    world
        .get_mut::<Container>(destination)
        .unwrap()
        .items
        .insert(position, data.item);
    if let Some(mut stored) = world.get_mut::<StoredItem>(data.item) {
        if *stored.container != destination {
            *stored.container = destination;
        }
        if *stored.slot != position {
            *stored.slot = position;
        }
        if *stored.visible != visible {
            *stored.visible = visible;
        }
    } else {
        world.entity_mut(data.item).insert(StoredItem {
            container: destination.into(),
            slot: position.into(),
            visible: visible.into(),
        });
    }
    world
        .entity_mut(data.item)
        .insert((ChildOf(parent), Transform::default()));
    set_item_physics(world, data.item, false);
    true
}

// Check both inventory ownership and attachment ancestry (attach_to can differ from the
// container). Also reject a malformed, already-cyclic chain instead of looping forever.
fn chain_contains_item(
    world: &World,
    mut entity: Entity,
    item: Entity,
    next: impl Fn(&World, Entity) -> Option<Entity>,
) -> bool {
    let mut seen = HashSet::new();
    loop {
        if entity == item {
            return true;
        }
        let Some(parent) = next(world, entity) else {
            return false;
        };
        if !seen.insert(entity) {
            return true;
        }
        entity = parent;
    }
}

fn set_item_physics(world: &mut World, entity: Entity, enabled: bool) {
    SetPhysicsCommand {
        entity,
        enabled,
        disable_colliders: true,
        new_group: None,
    }
    .apply(world);
}

fn drop_transform(
    world: &World,
    transforms: &mut SystemState<TransformHelper>,
    item: Entity,
) -> Option<Transform> {
    // The last propagation may predate an earlier transfer in this batch.
    transforms
        .get(world)
        .ok()
        .and_then(|helper| helper.compute_global_transform(item).ok())
        .or_else(|| world.get::<GlobalTransform>(item).copied())
        .map(Transform::from)
}

fn drop_item(world: &mut World, item: Entity, transform: Option<Transform>) {
    // Removing StoredItem also removes the occupied slot via its removal hook.
    let mut entity = world.entity_mut(item);
    entity.remove::<(StoredItem, ChildOf)>();
    if let Some(transform) = transform {
        entity.insert(transform);
    }
    set_item_physics(world, item, true);
}

pub(super) fn remove_stored_item(mut world: DeferredWorld, context: HookContext) {
    let Some(stored) = world.get::<StoredItem>(context.entity) else {
        return;
    };
    let (container, slot) = (*stored.container, *stored.slot);
    if let Some(mut container) = world.get_mut::<Container>(container) {
        if container.items.get(&slot) == Some(&context.entity) {
            container.items.remove(&slot);
        }
    }
}

// A container can also be removed without despawning its contents, e.g. if its items
// are attached to another entity. Release any survivors through the usual drop path.
fn remove_container(mut world: DeferredWorld, context: HookContext) {
    let Some(container) = world.get::<Container>(context.entity) else {
        return;
    };
    if container.items.is_empty() {
        return;
    }
    let items: Vec<_> = container.items.values().copied().collect();
    let container = context.entity;
    world.commands().queue(move |world: &mut World| {
        if world.get::<Container>(container).is_some() {
            return;
        }
        let mut transforms = SystemState::<TransformHelper>::new(world);
        for item in items {
            if world
                .get::<StoredItem>(item)
                .is_some_and(|stored| stored.container() == container)
            {
                let transform = drop_transform(world, &mut transforms, item);
                drop_item(world, item, transform);
            }
        }
    });
}

/// Influences the network visibility of items that are stored in a container.
fn item_in_container_visibility(
    items: Query<(&StoredItem, &NetworkIdentity)>,
    containers: Query<(Entity, Option<&DisplayContainer>), With<Container>>,
    container_uis: Query<&ContainerUi>,
    identities: Res<NetworkIdentities>,
    mut visibilities: ResMut<NetworkVisibilities>,
    parents: Query<&ChildOf>,
    controls: Res<ClientControls>,
    players: Res<Players>,
    mut ui_viewers: Local<HashMap<Entity, Vec<ConnectionId>>>,
) {
    // Players with the container's UI open observe its items regardless of where the
    // container is (e.g. after it's dropped out of the player's hands).
    ui_viewers.clear();
    for ui in container_uis.iter() {
        let Some(container_entity) = identities.get_entity(*ui.container) else {
            continue;
        };
        let Some(connection) = controls
            .controlling_player(ui.viewer)
            .and_then(|player| players.get_connection(&player))
        else {
            continue;
        };
        ui_viewers
            .entry(container_entity)
            .or_default()
            .push(connection);
    }

    for (item, identity) in items.iter() {
        let Some(visibility) = visibilities.get_mut(*identity) else {
            continue;
        };

        let Ok((container_entity, display)) = containers.get(*item.container) else {
            visibility.remove_observers();
            continue;
        };

        if display.is_none() {
            // Remove all observers by default for non-displaying containers
            visibility.remove_observers();

            // Add any parent player as an observer (players should see all the containers on their character)
            // TODO: Is this actually the best idea?
            if let Some(connection) = parents
                .iter_ancestors(container_entity)
                .find_map(|root| controls.controlling_player(root))
                .and_then(|player| players.get_connection(&player))
            {
                visibility.add_observer(connection);
            }

            // Players viewing this container through an open UI
            if let Some(connections) = ui_viewers.get(&container_entity) {
                for &connection in connections {
                    visibility.add_observer(connection);
                }
            }
        }
    }
}
