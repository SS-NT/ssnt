#import gi::common::{GiParams, FACE_COUNT, NOT_FOUND, is_occluded, search_open}

@group(0) @binding(0) var raster: texture_2d<f32>;
@group(0) @binding(1) var albedo: texture_2d<f32>;
@group(0) @binding(2) var previous_faces: texture_2d_array<f32>;
@group(0) @binding(3) var output: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var<uniform> params: GiParams;

// Adds the light bounced off occluders to the display layer of the scene.
// It is taken from the light that reached the nearest open probe in the previous frame.
@compute @workgroup_size(8, 8, 1)
fn compose(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= vec2(params.resolution)) {
        return;
    }
    let position = vec2<i32>(id.xy);
    var value = textureLoad(raster, position, 0);

    if is_occluded(raster, params, position) {
        var directions = array(
            vec2(1, 0), vec2(-1, 0), vec2(0, 1), vec2(0, -1),
            vec2(1, 1), vec2(1, -1), vec2(-1, 1), vec2(-1, -1),
        );
        // The faces of an open probe which receive the same light as a surface looking at it.
        // Diagonals reach the inner side of wall corners and use both faces.
        var faces_x = array(0u, 1u, 4u, 5u, 0u, 0u, 1u, 1u);
        var faces_z = array(0u, 1u, 4u, 5u, 4u, 5u, 4u, 5u);

        var best = NOT_FOUND;
        var best_direction = 0;
        for (var i = 0; i < 8; i++) {
            let distance = search_open(raster, params, position, directions[i]);
            // Lights have no albedo, the sides they cover are not lit through their probes.
            // Sides covered by translucent occluders like windows are lit by the probes inside
            // of them, which see what the side sees. Lighting them like the nearest open side
            // instead makes them glow into the occluder.
            let found = clamp(position + directions[i] * distance, vec2(0), vec2(i32(params.resolution) - 1));
            if distance != NOT_FOUND && textureLoad(raster, found, 0).a > 0.0 && textureLoad(albedo, found, 0).a == 0.0 {
                continue;
            }
            if distance < best {
                best = distance;
                best_direction = i;
            }
        }

        let source = position + directions[best_direction] * best + params.reprojection;
        if best != NOT_FOUND && all(source >= vec2(0)) && all(source < vec2(i32(params.resolution))) {
            let face_x = faces_x[best_direction];
            let face_z = faces_z[best_direction];
            let irradiance = 0.5 * (textureLoad(previous_faces, source, face_x, 0).rgb
                + textureLoad(previous_faces, source, face_x + FACE_COUNT, 0).rgb
                + textureLoad(previous_faces, source, face_z, 0).rgb
                + textureLoad(previous_faces, source, face_z + FACE_COUNT, 0).rgb);
            let bounce = textureLoad(albedo, position, 0).rgb * irradiance;
            value = vec4(value.rgb + bounce * value.a, value.a);
        }
    }

    textureStore(output, id.xy, value);
}
