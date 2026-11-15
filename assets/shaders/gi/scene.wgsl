#import gi::common::GiParams

struct Shape {
    center: vec2<f32>,
    axis_x: vec2<f32>,
    axis_y: vec2<f32>,
    kind: u32,
    // Whether the emission is also covered by an analytic light
    is_light: u32,
    // Emission in rgb, density per meter in a
    emission_density: vec4<f32>,
    albedo: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: GiParams;
@group(0) @binding(1) var<storage, read> shapes: array<Shape>;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) instance: u32,
}

struct FragmentOutput {
    @location(0) display: vec4<f32>,
    @location(1) lights: vec4<f32>,
    @location(2) albedo: vec4<f32>,
}

@vertex
fn vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> VertexOutput {
    var corners = array(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0),
        vec2(-1.0, 1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
    );
    let shape = shapes[instance];
    let local = corners[vertex];
    let world = shape.center + shape.axis_x * local.x + shape.axis_y * local.y;
    let uv = (world - params.window_min) / (params.texel_size * f32(params.resolution));

    var out: VertexOutput;
    out.position = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.local = local;
    out.instance = instance;
    return out;
}

@fragment
fn fragment(in: VertexOutput) -> FragmentOutput {
    let shape = shapes[in.instance];
    if shape.kind == 1u && dot(in.local, in.local) > 1.0 {
        discard;
    }
    let density = shape.emission_density.a;
    let emission = vec4(shape.emission_density.rgb * density, 0.0);

    var out: FragmentOutput;
    out.display = vec4(0.0, 0.0, 0.0, density);
    out.lights = vec4(0.0);
    if shape.is_light == 1u {
        out.lights = emission;
    } else {
        out.display += emission;
    }
    out.albedo = shape.albedo;
    return out;
}
