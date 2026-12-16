struct Frame {
    view_projection: mat4x4<f32>,
    // xyz: camera position. w: unused.
    eye: vec4<f32>,
    // xyz: direction towards the sun. w: half extent of the grid and sea squares in metres.
    sun: vec4<f32>,
    // xy: brush centre on the ground. z: brush radius.
    brush: vec4<f32>,
    // x: brush hardness. y: square brush. z: there is a brush. w: there is a sea.
    flags: vec4<f32>,
}

@group(0) @binding(0) var<uniform> frame: Frame;

// The colour the viewport is cleared to; deep water and the far sea fade into it.
const BACKGROUND: vec3<f32> = vec3<f32>(0.09, 0.11, 0.15);
const BRUSH_COLOR: vec3<f32> = vec3<f32>(1.0, 0.92, 0.45);
// Slightly over zero: the barely raised rim of painted land lies under water, so the coast follows
// a contour of the heights instead of the square cells at the edge of the brush.
const SEA_HEIGHT: f32 = 0.12;

struct Terrain {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) world: vec3<f32>,
}

@vertex
fn terrain_vertex(@location(0) position: vec3<f32>, @location(1) normal: vec3<f32>) -> Terrain {
    return Terrain(frame.view_projection * vec4<f32>(position, 1.0), normal, position);
}

@fragment
fn terrain_fragment(in: Terrain) -> @location(0) vec4<f32> {
    let normal = normalize(in.normal);
    let height = in.world.y;
    let sand = vec3<f32>(0.62, 0.52, 0.29);
    let grass = vec3<f32>(0.17, 0.34, 0.10);
    let rock = vec3<f32>(0.30, 0.27, 0.24);
    var albedo = mix(sand, grass, smoothstep(0.7, 2.0, height));
    let steep = smoothstep(0.18, 0.35, 1.0 - normal.y) * smoothstep(-0.5, 1.5, height);
    albedo = mix(albedo, rock, max(smoothstep(14.0, 22.0, height), steep));
    let diffuse = max(dot(normal, frame.sun.xyz), 0.0);
    let sky = 0.5 + 0.5 * normal.y;
    let light = vec3<f32>(1.05, 1.0, 0.9) * diffuse + vec3<f32>(0.22, 0.27, 0.36) * sky;
    // The sea bed darkens with depth until it looks like open water.
    // The very rim of painted land, barely above zero, is hidden too: it ends in square cells.
    let rim = smoothstep(-0.3, 0.0, height) * (1.0 - smoothstep(0.02, SEA_HEIGHT, height));
    let deep = max(smoothstep(0.0, 6.0, -height), rim);
    var color = mix(to_display(albedo * light), BACKGROUND, deep);
    // Under water the outline belongs to the surface of the sea.
    let outline = brush_line(in.world.xz) * step(SEA_HEIGHT, height);
    color = mix(color, BRUSH_COLOR, outline);
    return vec4<f32>(color, 1.0);
}

struct Ground {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
}

// The sea and the grid are squares centred under the camera.
fn square(index: u32, height: f32) -> Ground {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let ground = frame.eye.xz + corners[index] * frame.sun.w;
    let world = vec3<f32>(ground.x, height, ground.y);
    return Ground(frame.view_projection * vec4<f32>(world, 1.0), world);
}

@vertex
fn sea_vertex(@builtin(vertex_index) index: u32) -> Ground {
    return square(index, SEA_HEIGHT);
}

@vertex
fn grid_vertex(@builtin(vertex_index) index: u32) -> Ground {
    return square(index, 0.0);
}

@fragment
fn sea_fragment(in: Ground) -> @location(0) vec4<f32> {
    let view = normalize(frame.eye.xyz - in.world);
    let glance = pow(1.0 - clamp(view.y, 0.0, 1.0), 3.0);
    let water = mix(vec3<f32>(0.07, 0.30, 0.46), vec3<f32>(0.35, 0.50, 0.62), glance);
    let reach = length(in.world.xz - frame.eye.xz) / (6.0 * abs(frame.eye.y) + 800.0);
    let far = smoothstep(0.4, 1.0, reach);
    var color = mix(water, BACKGROUND, far);
    var alpha = mix(0.62, 1.0, far);
    let outline = brush_line(in.world.xz);
    color = mix(color, BRUSH_COLOR, outline);
    alpha = max(alpha, outline);
    return vec4<f32>(color, alpha);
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

// Coverage of the brush outline at a point of the ground.
fn brush_line(position: vec2<f32>) -> f32 {
    let offset = position - frame.brush.xy;
    let square = max(abs(offset.x), abs(offset.y));
    let reach = select(length(offset), square, frame.flags.y > 0.5);
    let width = max(fwidth(reach), 1e-4);
    let edge = 1.0 - clamp(abs(reach - frame.brush.z) / width - 0.5, 0.0, 1.0);
    let core = 1.0 - clamp(abs(reach - frame.brush.z * frame.flags.x) / width, 0.0, 1.0);
    return max(edge, core * 0.45) * frame.flags.z;
}

@fragment
fn grid_fragment(in: Ground) -> @location(0) vec4<f32> {
    let minor = lines(in.world.xz, 8.0);
    let major = lines(in.world.xz, 64.0);
    let reach = length(in.world.xz - frame.eye.xz) / (4.0 * abs(frame.eye.y) + 200.0);
    let fade = 1.0 - smoothstep(0.5, 1.0, reach);
    // Fainter over the sea, so that the water reads as water.
    let strength = mix(1.0, 0.35, frame.flags.w);
    let grid = max(minor * 0.28, major * 0.55) * fade * strength;
    // Without a sea, the outline over empty ground is drawn here.
    let outline = brush_line(in.world.xz) * (1.0 - frame.flags.w);
    let color = mix(vec3<f32>(0.75, 0.85, 1.0), BRUSH_COLOR, outline);
    return vec4<f32>(color, max(grid, outline));
}

// The target is not sRGB: egui samples it as display values.
fn to_display(linear: vec3<f32>) -> vec3<f32> {
    return pow(clamp(linear, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
}
