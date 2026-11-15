//! Flatland global illumination using 2D radiance cascades on the XZ plane.
//!
//! The result is written into an irradiance volume which follows the camera.

mod render;

use bevy::{
    asset::RenderAssetUsages,
    image::ImageSampler,
    light::{IrradianceVolume, LightProbe},
    prelude::*,
    render::{
        extract_resource::{ExtractResource, ExtractResourcePlugin},
        render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages},
    },
    transform::TransformSystems,
};

/// Probes along each side of the window
pub const RESOLUTION: u32 = 512;
pub const TEXELS_PER_METER: f32 = 8.0;
pub const TEXEL_SIZE: f32 = 1.0 / TEXELS_PER_METER;
pub const CASCADE_COUNT: u32 = 5;
/// Side length of the window in meters
pub const WINDOW_SIZE: f32 = RESOLUTION as f32 * TEXEL_SIZE;

/// Radiance is stored scaled down by this to fit half floats
const RADIANCE_SCALE: f32 = 1e-4;
const VOLUME_HEIGHT: f32 = 16.0;

/// Blocks light on the XZ plane as a box around the entity.
#[derive(Component, Reflect, Clone, Copy)]
#[reflect(Component, Default)]
pub struct LightOccluder2d {
    /// Half size along the local X and Z axes
    pub half_extents: Vec2,
    /// Fraction of light that passes through the thin side of the box
    pub transmittance: f32,
    /// Fraction of light that is bounced back
    pub albedo: LinearRgba,
}

impl Default for LightOccluder2d {
    fn default() -> Self {
        Self {
            half_extents: Vec2::splat(0.5),
            transmittance: 0.0,
            albedo: LinearRgba::rgb(0.4, 0.4, 0.4),
        }
    }
}

/// The window of the radiance cascades is centered on where this camera looks at the ground.
#[derive(Component, Default)]
pub struct FlatlandGiCamera;

#[derive(Component)]
struct FlatlandGiVolume;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum GiDebugMode {
    #[default]
    None,
    Scene,
    /// The light that is added to the shading
    Indirect,
    /// Includes the light of analytic lights
    Total,
}

#[derive(Resource, Clone, ExtractResource)]
pub struct FlatlandGiSettings {
    pub enabled: bool,
    pub intensity: f32,
    /// Also shades with the direct light of point lights, for when they are not rendered analytically
    pub include_lights: bool,
    /// Radius of the emitter discs created for point lights
    pub light_radius: f32,
    /// Distance at which a point light emitter is as bright as the point light itself
    pub light_reference_distance: f32,
    /// Light absorbed per meter everywhere, standing in for the floor and ceiling.
    /// Makes light fall off close to the inverse square law over a few meters.
    pub air_absorption: f32,
    /// How often the light is solved per second at most, zero solves it every frame.
    /// It is always solved when the window moves.
    pub max_update_rate: f32,
    pub debug: GiDebugMode,
}

impl Default for FlatlandGiSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            intensity: 1.0,
            include_lights: false,
            light_radius: 0.2,
            light_reference_distance: 2.0,
            air_absorption: 0.35,
            max_update_rate: 30.0,
            debug: GiDebugMode::None,
        }
    }
}

#[derive(Resource, Clone, ExtractResource)]
pub struct FlatlandGiImages {
    volume: Handle<Image>,
    /// Shows the view selected by [`FlatlandGiSettings::debug`]
    pub debug: Handle<Image>,
}

/// Position of the window in the world
#[derive(Resource, Clone, Copy, Default, ExtractResource)]
struct GiWindow {
    min: Vec2,
}

fn setup(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let mut volume = Image::new_uninit(
        Extent3d {
            width: RESOLUTION,
            height: 2,
            depth_or_array_layers: RESOLUTION * 3,
        },
        TextureDimension::D3,
        TextureFormat::Rgba16Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    volume.texture_descriptor.usage =
        TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING;
    volume.sampler = ImageSampler::linear();
    let volume = images.add(volume);

    let mut debug = Image::new_uninit(
        Extent3d {
            width: RESOLUTION,
            height: RESOLUTION,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    debug.texture_descriptor.usage =
        TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING;
    let debug = images.add(debug);

    commands.spawn((
        FlatlandGiVolume,
        LightProbe::default(),
        IrradianceVolume {
            voxels: volume.clone(),
            intensity: 0.0,
            ..default()
        },
        Transform::from_scale(Vec3::new(WINDOW_SIZE, VOLUME_HEIGHT, WINDOW_SIZE)),
    ));
    commands.insert_resource(FlatlandGiImages { volume, debug });
}

fn update_window(
    cameras: Query<&GlobalTransform, With<FlatlandGiCamera>>,
    mut volumes: Query<(&mut Transform, &mut IrradianceVolume), With<FlatlandGiVolume>>,
    mut window: ResMut<GiWindow>,
    settings: Res<FlatlandGiSettings>,
) {
    let Ok((mut transform, mut volume)) = volumes.single_mut() else {
        return;
    };
    volume.intensity = if settings.enabled {
        settings.intensity / RADIANCE_SCALE
    } else {
        0.0
    };

    let Some(camera) = cameras.iter().next() else {
        return;
    };
    let position = camera.translation();
    let forward = camera.forward();
    let distance = if forward.y < -0.01 {
        -position.y / forward.y
    } else {
        0.0
    };
    let focus = (position + forward * distance).xz();

    // Snapping to the probe spacing of the last cascade keeps all probes fixed in the world
    let snap = TEXEL_SIZE * (1 << (CASCADE_COUNT - 1)) as f32;
    // With tiles centered on whole meters, the half meter offset keeps the probes of all but
    // the last cascade off the faces of walls, where they would be half inside of them
    let center = (focus / snap).round() * snap + 0.5;
    window.min = center - WINDOW_SIZE / 2.0;
    transform.translation = Vec3::new(center.x, 0.0, center.y);
}

pub struct FlatlandGiPlugin;

impl Plugin for FlatlandGiPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<LightOccluder2d>()
            .init_resource::<FlatlandGiSettings>()
            .init_resource::<GiWindow>()
            .add_plugins((
                ExtractResourcePlugin::<FlatlandGiSettings>::default(),
                ExtractResourcePlugin::<FlatlandGiImages>::default(),
                ExtractResourcePlugin::<GiWindow>::default(),
            ))
            .add_systems(Startup, setup)
            .add_systems(
                PostUpdate,
                update_window.before(TransformSystems::Propagate),
            );
        render::build(app);
    }
}
