#import gi::common::{GiParams, FACE_COUNT, NOT_FOUND, SEARCH_DISTANCE, is_occluded, search_open}

@group(0) @binding(0) var raster: texture_2d<f32>;
@group(0) @binding(1) var faces: texture_2d_array<f32>;
@group(0) @binding(2) var volume: texture_storage_3d<rgba16float, write>;
@group(0) @binding(3) var<uniform> params: GiParams;

// Packs the ambient cubes into the irradiance volume layout.
// Probes inside occluders take each face from the nearest open probe that face looks at.
// The 3D surfaces shaded by them lie inside the occluders.
@compute @workgroup_size(8, 8, 1)
fn pack(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= vec2(params.resolution)) {
        return;
    }
    let face = id.z;
    let position = vec2<i32>(id.xy);
    var source = position;

    var directions = array(
        vec2(1, 0), vec2(-1, 0), vec2(0, 1), vec2(0, -1),
        vec2(1, 1), vec2(1, -1), vec2(-1, 1), vec2(-1, -1),
    );
    // Index into directions for the horizontal faces
    var preferred = array(0, 1, -1, -1, 2, 3);
    let facing = preferred[face];

    if is_occluded(raster, params, position) {
        // A probe straight ahead of the face is best, then one diagonally ahead, then any.
        // Diagonals reach the inner side of wall corners.
        var best = NOT_FOUND;
        var best_ahead = NOT_FOUND;
        var source_ahead = position;
        for (var i = 0; i < 8; i++) {
            let distance = search_open(raster, params, position, directions[i]);
            if distance == NOT_FOUND {
                continue;
            }
            let candidate = position + directions[i] * distance;
            // Probes inside translucent occluders like windows see both sides of them
            let clamped = clamp(candidate, vec2(0), vec2(i32(params.resolution) - 1));
            if textureLoad(raster, clamped, 0).a > 0.0 {
                continue;
            }
            if distance < best {
                best = distance;
                source = candidate;
            }
            if facing >= 0 && dot(directions[i], directions[facing]) > 0 {
                if i == facing {
                    best_ahead = 0;
                    source_ahead = candidate;
                } else if distance < best_ahead {
                    best_ahead = distance;
                    source_ahead = candidate;
                }
            }
        }
        if best_ahead != NOT_FOUND {
            source = source_ahead;
        }
    } else if facing >= 0 && textureLoad(raster, position, 0).a > 0.0 {
        // Inside translucent occluders like windows, horizontal faces use the open probe straight
        // ahead as well. Surfaces in there are lit like the walls beside them that way, instead
        // of by the sides of those walls.
        for (var distance = 1; distance <= SEARCH_DISTANCE; distance++) {
            let candidate = position + directions[facing] * distance;
            if any(candidate < vec2(0)) || any(candidate >= vec2(i32(params.resolution))) || is_occluded(raster, params, candidate) {
                break;
            }
            if textureLoad(raster, candidate, 0).a == 0.0 {
                source = candidate;
                break;
            }
        }
    }

    var value = textureLoad(faces, source, face, 0);
    if params.include_lights == 1u {
        value += textureLoad(faces, source, face + FACE_COUNT, 0);
    }
    let axis = face / 2u;
    let negative = face % 2u;
    textureStore(volume, vec3(id.x, negative, id.y + axis * params.resolution), value);
}
