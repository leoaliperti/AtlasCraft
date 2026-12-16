struct Frame {
    view_projection: mat4x4<f32>,
    // xyz: camera position. w: unused.
    eye: vec4<f32>,
    // xyz: direction towards the sun. w: grid half extent in metres.
    sun: vec4<f32>,
    // xy: grid centre on the ground.
    grid: vec4<f32>,
}

@group(0) @binding(0) var<uniform> frame: Frame;

struct Terrain {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) height: f32,
}

@vertex
fn terrain_vertex(@location(0) position: vec3<f32>, @location(1) normal: vec3<f32>) -> Terrain {
    return Terrain(frame.view_projection * vec4<f32>(position, 1.0), normal, position.y);
}

@fragment
fn terrain_fragment(in: Terrain) -> @location(0) vec4<f32> {
    let normal = normalize(in.normal);
    let sand = vec3<f32>(0.55, 0.47, 0.28);
    let grass = vec3<f32>(0.17, 0.34, 0.10);
    let rock = vec3<f32>(0.30, 0.27, 0.24);
    var albedo = mix(sand, grass, smoothstep(-1.0, 1.5, in.height));
    albedo = mix(albedo, rock, max(smoothstep(8.0, 13.0, in.height), smoothstep(0.18, 0.35, 1.0 - normal.y)));
    let diffuse = max(dot(normal, frame.sun.xyz), 0.0);
    let sky = 0.5 + 0.5 * normal.y;
    let light = vec3<f32>(1.05, 1.0, 0.9) * diffuse + vec3<f32>(0.22, 0.27, 0.36) * sky;
    return vec4<f32>(to_display(albedo * light), 1.0);
}

struct Ground {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
}

@vertex
fn grid_vertex(@builtin(vertex_index) index: u32) -> Ground {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let ground = frame.grid.xy + corners[index] * frame.sun.w;
    let world = vec3<f32>(ground.x, 0.0, ground.y);
    return Ground(frame.view_projection * vec4<f32>(world, 1.0), world);
}

// Coverage of grid lines one pixel wide, every `spacing` metres.
fn lines(position: vec2<f32>, spacing: f32) -> f32 {
    let cell = position / spacing;
    let width = fwidth(cell);
    let distance = abs(fract(cell - 0.5) - 0.5) / width;
    let coverage = 1.0 - clamp(min(distance.x, distance.y), 0.0, 1.0);
    // Fade out before the lines get denser than the pixels.
    return coverage * (1.0 - smoothstep(0.1, 0.35, max(width.x, width.y)));
}

@fragment
fn grid_fragment(in: Ground) -> @location(0) vec4<f32> {
    let minor = lines(in.world.xz, 8.0);
    let major = lines(in.world.xz, 64.0);
    let reach = length(in.world.xz - frame.eye.xz) / (4.0 * abs(frame.eye.y) + 200.0);
    let fade = 1.0 - smoothstep(0.5, 1.0, reach);
    let alpha = max(minor * 0.28, major * 0.55) * fade;
    return vec4<f32>(0.75, 0.85, 1.0, alpha);
}

// The target is not sRGB: egui samples it as display values.
fn to_display(linear: vec3<f32>) -> vec3<f32> {
    return pow(clamp(linear, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
}
