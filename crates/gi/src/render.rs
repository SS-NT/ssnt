use std::{f32::consts::PI, time::Instant};

use bevy::{
    core_pipeline::schedule::camera_driver,
    prelude::*,
    render::{
        render_asset::RenderAssets,
        render_resource::{
            binding_types::{
                sampler, storage_buffer_read_only, texture_2d, texture_2d_array,
                texture_storage_2d, texture_storage_2d_array, texture_storage_3d, uniform_buffer,
            },
            *,
        },
        renderer::{RenderContext, RenderDevice, RenderGraph, RenderQueue},
        texture::GpuImage,
        Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems,
    },
};

use crate::{
    FlatlandGiImages, FlatlandGiSettings, GiDebugMode, GiWindow, LightOccluder2d, CASCADE_COUNT,
    RADIANCE_SCALE, RESOLUTION, TEXEL_SIZE, WINDOW_SIZE,
};

const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
const ALBEDO_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
const VISIBILITY_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
/// Cascades from this one on march a mip of the scene, must match `common.wgsl`
const FIRST_MIP_CASCADE: u32 = 2;
/// Mips above the marched one that are used to find empty space, must match `common.wgsl`
const EMPTY_MIP: u32 = 3;
const SCENE_MIPS: u32 = CASCADE_COUNT - FIRST_MIP_CASCADE + EMPTY_MIP;
/// The scene and the cascades have a layer for the displayed light and one for analytic lights
const LAYERS: u32 = 2;
const FACES: u32 = 6;
/// Length of the cascade 0 interval in texels
const INTERVAL: f32 = 1.0;
const OPAQUE_DENSITY: f32 = 48.0;
const LIGHT_DENSITY: f32 = 1.0;
const WORKGROUP_SIZE: u32 = 8;

const SHAPE_BOX: u32 = 0;
const SHAPE_ELLIPSE: u32 = 1;

#[derive(ShaderType, Clone, Copy, Default)]
struct GiParams {
    window_min: Vec2,
    reprojection: IVec2,
    texel_size: f32,
    resolution: u32,
    cascade: u32,
    cascade_count: u32,
    interval: f32,
    debug_mode: u32,
    include_lights: u32,
    air_density: f32,
}

#[derive(ShaderType, Clone, Copy, Default)]
struct GpuShape {
    center: Vec2,
    axis_x: Vec2,
    axis_y: Vec2,
    kind: u32,
    is_light: u32,
    emission_density: Vec4,
    albedo: Vec4,
}

#[derive(Resource, Default)]
struct ExtractedShapes(Vec<GpuShape>);

#[derive(Resource)]
struct GiBuffers {
    shapes: StorageBuffer<Vec<GpuShape>>,
    shape_count: u32,
    /// One per cascade
    params: Vec<UniformBuffer<GiParams>>,
    previous_window_min: Vec2,
    last_solve: Option<Instant>,
    /// Whether the light is solved this frame
    solve: bool,
}

#[derive(Resource)]
struct GiTextures {
    /// Display layer of the scene before bounced light is added
    raster: TextureView,
    albedo: TextureView,
    scene: TextureView,
    scene_mips: Vec<TextureView>,
    scene_display: TextureView,
    scene_lights: TextureView,
    cascades: [TextureView; 2],
    /// Which probes of the cascade above each probe can see, with a mip per cascade
    visibility: TextureView,
    visibility_mips: Vec<TextureView>,
    faces: TextureView,
    sampler: Sampler,
}

#[derive(Resource)]
struct GiPipelines {
    scene_layout: BindGroupLayoutDescriptor,
    compose_layout: BindGroupLayoutDescriptor,
    mip_layout: BindGroupLayoutDescriptor,
    visibility_layout: BindGroupLayoutDescriptor,
    cascade_layout: BindGroupLayoutDescriptor,
    pack_layout: BindGroupLayoutDescriptor,
    debug_layout: BindGroupLayoutDescriptor,
    scene: CachedRenderPipelineId,
    compose: CachedComputePipelineId,
    mip: CachedComputePipelineId,
    visibility: CachedComputePipelineId,
    cascade: CachedComputePipelineId,
    resolve: CachedComputePipelineId,
    pack: CachedComputePipelineId,
    debug: CachedComputePipelineId,
    _common: Handle<Shader>,
}

#[derive(Resource)]
struct GiBindGroups {
    scene: BindGroup,
    compose: BindGroup,
    mips: Vec<BindGroup>,
    /// Indexed by cascade
    visibility: Vec<BindGroup>,
    /// Indexed by cascade, the first one resolves cascade 0
    cascades: Vec<BindGroup>,
    pack: BindGroup,
    debug: BindGroup,
}

pub(crate) fn build(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app
        .init_resource::<ExtractedShapes>()
        .add_systems(RenderStartup, (init_textures, init_pipelines))
        .add_systems(ExtractSchedule, extract_shapes)
        .add_systems(
            Render,
            (
                prepare_buffers.in_set(RenderSystems::PrepareResources),
                prepare_bind_groups.in_set(RenderSystems::PrepareBindGroups),
            ),
        )
        .add_systems(RenderGraph, solve.before(camera_driver));
}

fn extract_shapes(
    mut shapes: ResMut<ExtractedShapes>,
    settings: Extract<Res<FlatlandGiSettings>>,
    window: Extract<Res<GiWindow>>,
    occluders: Extract<Query<(&GlobalTransform, &LightOccluder2d)>>,
    lights: Extract<Query<(&GlobalTransform, &PointLight)>>,
) {
    shapes.0.clear();
    if !settings.enabled {
        return;
    }
    let window_max = window.min + WINDOW_SIZE;
    let min_half_size = TEXEL_SIZE * 0.75;

    for (transform, occluder) in &occluders {
        let affine = transform.affine();
        let center = affine.translation.xz();
        let mut axis_x = affine.matrix3.x_axis.xz() * occluder.half_extents.x;
        let mut axis_y = affine.matrix3.z_axis.xz() * occluder.half_extents.y;
        let reach = Vec2::splat(axis_x.length() + axis_y.length());
        if (center + reach).cmplt(window.min).any() || (center - reach).cmpgt(window_max).any() {
            continue;
        }

        // Thin boxes are widened to always cover texel centers
        let size_x = axis_x.length();
        let size_y = axis_y.length();
        if size_x < min_half_size {
            axis_x = axis_x.normalize_or(Vec2::X) * min_half_size;
        }
        if size_y < min_half_size {
            axis_y = axis_y.normalize_or(Vec2::Y) * min_half_size;
        }
        let thickness = 2.0 * size_x.min(size_y).max(min_half_size);
        let density = if occluder.transmittance > 0.0 {
            (-occluder.transmittance.min(1.0).ln() / thickness).min(OPAQUE_DENSITY)
        } else {
            OPAQUE_DENSITY
        };

        shapes.0.push(GpuShape {
            center,
            axis_x,
            axis_y,
            kind: SHAPE_BOX,
            is_light: 0,
            emission_density: Vec4::new(0.0, 0.0, 0.0, density),
            albedo: occluder.albedo.to_vec4(),
        });
    }

    // Lights are drawn last, so they are never hidden inside the wall they are mounted on
    let radius = settings.light_radius;
    for (transform, light) in &lights {
        let center = transform.translation().xz();
        if (center + radius).cmplt(window.min).any() || (center - radius).cmpgt(window_max).any() {
            continue;
        }
        // Matches the irradiance of the point light on a surface facing it at the reference distance
        let radiance = light.intensity
            / (4.0 * PI * PI * radius * settings.light_reference_distance)
            * (settings.air_absorption * settings.light_reference_distance).exp()
            * RADIANCE_SCALE;
        // The disc is mostly transparent to not cast shadows, which takes more emission
        // to reach the same radiance. A ray crosses PI / 2 radii of it on average.
        let radiance = radiance / (1.0 - (-LIGHT_DENSITY * radius * PI / 2.0).exp());
        let emission = light.color.to_linear().to_vec3() * radiance;
        shapes.0.push(GpuShape {
            center,
            axis_x: Vec2::X * radius,
            axis_y: Vec2::Y * radius,
            kind: SHAPE_ELLIPSE,
            is_light: 1,
            emission_density: emission.extend(LIGHT_DENSITY),
            albedo: Vec4::ZERO,
        });
    }
}

fn init_textures(mut commands: Commands, render_device: Res<RenderDevice>) {
    let texture = |label, format, size: u32, layers: u32, mips: u32, usage| {
        render_device.create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: layers,
            },
            mip_level_count: mips,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let array_view = |texture: &Texture, mip: Option<u32>| {
        texture.create_view(&TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2Array),
            base_mip_level: mip.unwrap_or(0),
            mip_level_count: mip.map(|_| 1),
            ..default()
        })
    };
    let compute_usage = TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING;
    let target_usage = TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT;

    let scene = texture(
        "gi_scene",
        FORMAT,
        RESOLUTION,
        LAYERS,
        SCENE_MIPS,
        compute_usage | TextureUsages::RENDER_ATTACHMENT,
    );
    let scene_layer = |layer| {
        scene.create_view(&TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2),
            mip_level_count: Some(1),
            base_array_layer: layer,
            array_layer_count: Some(1),
            ..default()
        })
    };
    let cascades = ["gi_cascade_a", "gi_cascade_b"].map(|label| {
        let cascade = texture(label, FORMAT, RESOLUTION * 2, LAYERS, 1, compute_usage);
        array_view(&cascade, None)
    });
    let visibility = texture(
        "gi_visibility",
        VISIBILITY_FORMAT,
        RESOLUTION,
        1,
        CASCADE_COUNT - 1,
        compute_usage,
    );
    let faces = texture(
        "gi_faces",
        FORMAT,
        RESOLUTION,
        FACES * LAYERS,
        1,
        compute_usage,
    );

    commands.insert_resource(GiTextures {
        raster: texture("gi_raster", FORMAT, RESOLUTION, 1, 1, target_usage)
            .create_view(&default()),
        albedo: texture("gi_albedo", ALBEDO_FORMAT, RESOLUTION, 1, 1, target_usage)
            .create_view(&default()),
        scene_mips: (0..SCENE_MIPS)
            .map(|mip| array_view(&scene, Some(mip)))
            .collect(),
        scene_display: scene_layer(0),
        scene_lights: scene_layer(1),
        scene: array_view(&scene, None),
        cascades,
        visibility_mips: (0..CASCADE_COUNT - 1)
            .map(|mip| {
                visibility.create_view(&TextureViewDescriptor {
                    base_mip_level: mip,
                    mip_level_count: Some(1),
                    ..default()
                })
            })
            .collect(),
        visibility: visibility.create_view(&default()),
        faces: array_view(&faces, None),
        sampler: render_device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
    });
    commands.insert_resource(GiBuffers {
        shapes: StorageBuffer::default(),
        shape_count: 0,
        params: (0..CASCADE_COUNT)
            .map(|_| UniformBuffer::default())
            .collect(),
        previous_window_min: Vec2::ZERO,
        last_solve: None,
        solve: false,
    });
}

fn init_pipelines(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    pipeline_cache: Res<PipelineCache>,
) {
    let float = || texture_2d(TextureSampleType::Float { filterable: true });
    let float_array = || texture_2d_array(TextureSampleType::Float { filterable: true });
    let write = StorageTextureAccess::WriteOnly;

    let scene_layout = BindGroupLayoutDescriptor::new(
        "gi_scene_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::VERTEX_FRAGMENT,
            (
                uniform_buffer::<GiParams>(false),
                storage_buffer_read_only::<Vec<GpuShape>>(false),
            ),
        ),
    );
    let compose_layout = BindGroupLayoutDescriptor::new(
        "gi_compose_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                float(),
                float(),
                float_array(),
                texture_storage_2d(FORMAT, write),
                uniform_buffer::<GiParams>(false),
            ),
        ),
    );
    let mip_layout = BindGroupLayoutDescriptor::new(
        "gi_mip_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (float_array(), texture_storage_2d_array(FORMAT, write)),
        ),
    );
    let visibility_layout = BindGroupLayoutDescriptor::new(
        "gi_visibility_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                float_array(),
                sampler(SamplerBindingType::Filtering),
                texture_storage_2d(VISIBILITY_FORMAT, write),
                uniform_buffer::<GiParams>(false),
            ),
        ),
    );
    // Shared by tracing the upper cascades and resolving cascade 0
    let cascade_layout = BindGroupLayoutDescriptor::new(
        "gi_cascade_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                float_array(),
                sampler(SamplerBindingType::Filtering),
                float_array(),
                texture_storage_2d_array(FORMAT, write),
                uniform_buffer::<GiParams>(false),
                float(),
            ),
        ),
    );
    let pack_layout = BindGroupLayoutDescriptor::new(
        "gi_pack_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                float(),
                float_array(),
                texture_storage_3d(FORMAT, write),
                uniform_buffer::<GiParams>(false),
            ),
        ),
    );
    let debug_layout = BindGroupLayoutDescriptor::new(
        "gi_debug_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                float_array(),
                float_array(),
                texture_storage_2d(TextureFormat::Rgba8Unorm, write),
                uniform_buffer::<GiParams>(false),
            ),
        ),
    );

    let scene_shader: Handle<Shader> = asset_server.load("shaders/gi/scene.wgsl");
    let target = |format| {
        Some(ColorTargetState {
            format,
            blend: None,
            write_mask: ColorWrites::ALL,
        })
    };
    let scene = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("gi_scene_pipeline".into()),
        layout: vec![scene_layout.clone()],
        vertex: VertexState {
            shader: scene_shader.clone(),
            entry_point: Some("vertex".into()),
            ..default()
        },
        fragment: Some(FragmentState {
            shader: scene_shader,
            entry_point: Some("fragment".into()),
            targets: vec![target(FORMAT), target(FORMAT), target(ALBEDO_FORMAT)],
            ..default()
        }),
        ..default()
    });
    let compute = |label: &'static str,
                   layout: &BindGroupLayoutDescriptor,
                   path,
                   entry_point: &'static str| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout.clone()],
            shader: asset_server.load(path),
            entry_point: Some(entry_point.into()),
            ..default()
        })
    };

    commands.insert_resource(GiPipelines {
        scene,
        compose: compute(
            "gi_compose_pipeline",
            &compose_layout,
            "shaders/gi/compose.wgsl",
            "compose",
        ),
        mip: compute(
            "gi_mip_pipeline",
            &mip_layout,
            "shaders/gi/mip.wgsl",
            "downsample",
        ),
        visibility: compute(
            "gi_visibility_pipeline",
            &visibility_layout,
            "shaders/gi/visibility.wgsl",
            "visibility",
        ),
        cascade: compute(
            "gi_cascade_pipeline",
            &cascade_layout,
            "shaders/gi/cascade.wgsl",
            "trace",
        ),
        resolve: compute(
            "gi_resolve_pipeline",
            &cascade_layout,
            "shaders/gi/resolve.wgsl",
            "resolve",
        ),
        pack: compute(
            "gi_pack_pipeline",
            &pack_layout,
            "shaders/gi/pack.wgsl",
            "pack",
        ),
        debug: compute(
            "gi_debug_pipeline",
            &debug_layout,
            "shaders/gi/debug.wgsl",
            "debug",
        ),
        scene_layout,
        compose_layout,
        mip_layout,
        visibility_layout,
        cascade_layout,
        pack_layout,
        debug_layout,
        _common: asset_server.load("shaders/gi/common.wgsl"),
    });
}

fn prepare_buffers(
    buffers: ResMut<GiBuffers>,
    mut shapes: ResMut<ExtractedShapes>,
    settings: Res<FlatlandGiSettings>,
    window: Res<GiWindow>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
) {
    let buffers = buffers.into_inner();
    // The volume moves with the window right away, its contents have to follow.
    // The tolerance keeps the rate steady when it is a multiple of the frame time.
    let now = Instant::now();
    let due = buffers.last_solve.is_none_or(|last| {
        settings.max_update_rate <= 0.0
            || (now - last).as_secs_f32() * settings.max_update_rate >= 0.9
    });
    buffers.solve = due || window.min != buffers.previous_window_min;
    if !buffers.solve {
        return;
    }
    buffers.last_solve = Some(now);
    buffers.shape_count = shapes.0.len() as u32;
    // The buffer can't be empty
    if shapes.0.is_empty() {
        shapes.0.push(GpuShape::default());
    }
    std::mem::swap(buffers.shapes.get_mut(), &mut shapes.0);
    buffers.shapes.write_buffer(&render_device, &render_queue);

    let reprojection = ((window.min - buffers.previous_window_min) / TEXEL_SIZE)
        .round()
        .as_ivec2();
    buffers.previous_window_min = window.min;

    for (cascade, params) in buffers.params.iter_mut().enumerate() {
        params.set(GiParams {
            window_min: window.min,
            reprojection,
            texel_size: TEXEL_SIZE,
            resolution: RESOLUTION,
            cascade: cascade as u32,
            cascade_count: CASCADE_COUNT,
            interval: INTERVAL,
            debug_mode: match settings.debug {
                GiDebugMode::None => 0,
                GiDebugMode::Scene => 1,
                GiDebugMode::Indirect => 2,
                GiDebugMode::Total => 3,
            },
            include_lights: settings.include_lights as u32,
            air_density: settings.air_absorption,
        });
        params.write_buffer(&render_device, &render_queue);
    }
}

fn prepare_bind_groups(
    mut commands: Commands,
    pipelines: Res<GiPipelines>,
    pipeline_cache: Res<PipelineCache>,
    textures: Res<GiTextures>,
    buffers: Res<GiBuffers>,
    images: Res<FlatlandGiImages>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    render_device: Res<RenderDevice>,
) {
    let (Some(volume), Some(debug)) = (
        gpu_images.get(&images.volume),
        gpu_images.get(&images.debug),
    ) else {
        return;
    };
    let layout = |descriptor| pipeline_cache.get_bind_group_layout(descriptor);

    let scene = render_device.create_bind_group(
        "gi_scene_bind_group",
        &layout(&pipelines.scene_layout),
        &BindGroupEntries::sequential((&buffers.params[0], &buffers.shapes)),
    );
    let compose = render_device.create_bind_group(
        "gi_compose_bind_group",
        &layout(&pipelines.compose_layout),
        &BindGroupEntries::sequential((
            &textures.raster,
            &textures.albedo,
            &textures.faces,
            &textures.scene_display,
            &buffers.params[0],
        )),
    );
    let mips = textures
        .scene_mips
        .windows(2)
        .map(|views| {
            render_device.create_bind_group(
                "gi_mip_bind_group",
                &layout(&pipelines.mip_layout),
                &BindGroupEntries::sequential((&views[0], &views[1])),
            )
        })
        .collect();
    let visibility = textures
        .visibility_mips
        .iter()
        .zip(&buffers.params)
        .map(|(view, params)| {
            render_device.create_bind_group(
                "gi_visibility_bind_group",
                &layout(&pipelines.visibility_layout),
                &BindGroupEntries::sequential((&textures.scene, &textures.sampler, view, params)),
            )
        })
        .collect();
    // Cascades alternate between the two textures, each one reading the cascade above it
    let cascades = (0..CASCADE_COUNT as usize)
        .map(|cascade| {
            let output = if cascade == 0 {
                &textures.faces
            } else {
                &textures.cascades[cascade % 2]
            };
            render_device.create_bind_group(
                "gi_cascade_bind_group",
                &layout(&pipelines.cascade_layout),
                &BindGroupEntries::sequential((
                    &textures.scene,
                    &textures.sampler,
                    &textures.cascades[(cascade + 1) % 2],
                    output,
                    &buffers.params[cascade],
                    &textures.visibility,
                )),
            )
        })
        .collect();
    let pack = render_device.create_bind_group(
        "gi_pack_bind_group",
        &layout(&pipelines.pack_layout),
        &BindGroupEntries::sequential((
            &textures.raster,
            &textures.faces,
            &volume.texture_view,
            &buffers.params[0],
        )),
    );
    let debug = render_device.create_bind_group(
        "gi_debug_bind_group",
        &layout(&pipelines.debug_layout),
        &BindGroupEntries::sequential((
            &textures.scene,
            &textures.faces,
            &debug.texture_view,
            &buffers.params[0],
        )),
    );

    commands.insert_resource(GiBindGroups {
        scene,
        compose,
        mips,
        visibility,
        cascades,
        pack,
        debug,
    });
}

fn solve(
    mut render_context: RenderContext,
    pipelines: Res<GiPipelines>,
    pipeline_cache: Res<PipelineCache>,
    textures: Res<GiTextures>,
    buffers: Res<GiBuffers>,
    bind_groups: Option<Res<GiBindGroups>>,
    settings: Res<FlatlandGiSettings>,
) {
    let Some(bind_groups) = bind_groups else {
        return;
    };
    if !settings.enabled || !buffers.solve {
        return;
    }
    let (
        Some(scene),
        Some(compose),
        Some(mip),
        Some(visibility),
        Some(cascade),
        Some(resolve),
        Some(pack),
        Some(debug),
    ) = (
        pipeline_cache.get_render_pipeline(pipelines.scene),
        pipeline_cache.get_compute_pipeline(pipelines.compose),
        pipeline_cache.get_compute_pipeline(pipelines.mip),
        pipeline_cache.get_compute_pipeline(pipelines.visibility),
        pipeline_cache.get_compute_pipeline(pipelines.cascade),
        pipeline_cache.get_compute_pipeline(pipelines.resolve),
        pipeline_cache.get_compute_pipeline(pipelines.pack),
        pipeline_cache.get_compute_pipeline(pipelines.debug),
    )
    else {
        return;
    };
    let encoder = render_context.command_encoder();

    {
        let attachment = |view| {
            Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(LinearRgba::NONE.into()),
                    store: StoreOp::Store,
                },
            })
        };
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("gi_scene_pass"),
            color_attachments: &[
                attachment(&textures.raster),
                attachment(&textures.scene_lights),
                attachment(&textures.albedo),
            ],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(scene);
        pass.set_bind_group(0, &bind_groups.scene, &[]);
        pass.draw(0..6, 0..buffers.shape_count);
    }

    let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
        label: Some("gi_solve_pass"),
        ..default()
    });
    let groups = |size: u32| size.div_ceil(WORKGROUP_SIZE);
    let size = groups(RESOLUTION);

    pass.set_pipeline(compose);
    pass.set_bind_group(0, &bind_groups.compose, &[]);
    pass.dispatch_workgroups(size, size, 1);

    pass.set_pipeline(mip);
    for (index, bind_group) in bind_groups.mips.iter().enumerate() {
        let size = groups(RESOLUTION >> (index + 1));
        pass.set_bind_group(0, bind_group, &[]);
        pass.dispatch_workgroups(size, size, LAYERS);
    }

    pass.set_pipeline(visibility);
    for (index, bind_group) in bind_groups.visibility.iter().enumerate() {
        let size = groups(RESOLUTION >> index);
        pass.set_bind_group(0, bind_group, &[]);
        pass.dispatch_workgroups(size, size, 1);
    }

    pass.set_pipeline(cascade);
    for bind_group in bind_groups.cascades[1..].iter().rev() {
        let size = groups(RESOLUTION * 2);
        pass.set_bind_group(0, bind_group, &[]);
        pass.dispatch_workgroups(size, size, 1);
    }

    pass.set_pipeline(resolve);
    pass.set_bind_group(0, &bind_groups.cascades[0], &[]);
    pass.dispatch_workgroups(size, size, 1);

    pass.set_pipeline(pack);
    pass.set_bind_group(0, &bind_groups.pack, &[]);
    pass.dispatch_workgroups(size, size, FACES);

    if settings.debug != GiDebugMode::None {
        pass.set_pipeline(debug);
        pass.set_bind_group(0, &bind_groups.debug, &[]);
        pass.dispatch_workgroups(size, size, 1);
    }
}
