@group(0) @binding(0) var source: texture_2d_array<f32>;
@group(0) @binding(1) var destination: texture_storage_2d_array<rgba16float, write>;

@compute @workgroup_size(8, 8, 1)
fn downsample(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= textureDimensions(destination)) {
        return;
    }
    let base = vec2<i32>(id.xy) * 2;
    let sum = textureLoad(source, base, id.z, 0)
        + textureLoad(source, base + vec2(1, 0), id.z, 0)
        + textureLoad(source, base + vec2(0, 1), id.z, 0)
        + textureLoad(source, base + vec2(1, 1), id.z, 0);
    textureStore(destination, id.xy, id.z, sum * 0.25);
}
