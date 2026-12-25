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
    // The painted surface: premultiplied linear colour and coverage.
    @location(2) paint: vec4<f32>,
}

@vertex
fn terrain_vertex(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) paint: vec4<f32>,
) -> Terrain {
    return Terrain(frame.view_projection * vec4<f32>(position, 1.0), normal, position, paint);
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
    albedo = albedo * (1.0 - in.paint.a) + in.paint.rgb;
    let light = daylight(normal);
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

@vertex
fn water_vertex(@location(0) position: vec3<f32>) -> Ground {
    return Ground(frame.view_projection * vec4<f32>(position, 1.0), position);
}

// Rivers and lakes: clearer than the sea, so that their beds show.
@fragment
fn water_fragment(in: Ground) -> @location(0) vec4<f32> {
    let view = normalize(frame.eye.xyz - in.world);
    let glance = pow(1.0 - clamp(view.y, 0.0, 1.0), 3.0);
    let water = mix(vec3<f32>(0.10, 0.42, 0.62), vec3<f32>(0.48, 0.66, 0.78), glance);
    let outline = brush_line(in.world.xz);
    let color = mix(water, BRUSH_COLOR, outline);
    return vec4<f32>(color, max(mix(0.68, 0.92, glance), outline));
}

struct Model {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) world: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) tint: vec4<f32>,
}

@vertex
fn object_vertex(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    // xyz: position. w: sine of the yaw.
    @location(3) place: vec4<f32>,
    // xyz: scale. w: cosine of the yaw.
    @location(4) scale: vec4<f32>,
    @location(5) tint: vec4<f32>,
) -> Model {
    let world = turn(position * scale.xyz, place.w, scale.w) + place.xyz;
    // A stretched surface keeps its normal at right angles by dividing by the stretch.
    let facing = turn(normal / scale.xyz, place.w, scale.w);
    return Model(frame.view_projection * vec4<f32>(world, 1.0), facing, world, color, tint);
}

@vertex
fn scatter_vertex(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    // xyz: position. w: yaw.
    @location(3) place: vec4<f32>,
    // xyz: where the model's up points. w: scale.
    @location(4) up: vec4<f32>,
) -> Model {
    let sine = sin(place.w);
    let cosine = cos(place.w);
    let world = tilt(turn(position * up.w, sine, cosine), up.xyz) + place.xyz;
    let facing = tilt(turn(normal, sine, cosine), up.xyz);
    return Model(frame.view_projection * vec4<f32>(world, 1.0), facing, world, color, vec4<f32>(0.0));
}

@vertex
fn road_vertex(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
) -> Model {
    return Model(frame.view_projection * vec4<f32>(position, 1.0), normal, position, color, vec4<f32>(0.0));
}

// Roads lie on the ground, so the brush outline shows on them too.
@fragment
fn road_fragment(in: Model) -> @location(0) vec4<f32> {
    let color = mix(model_color(in), BRUSH_COLOR, brush_line(in.world.xz));
    return vec4<f32>(color, 1.0);
}

// The smallest rotation that takes +Y to `up`, which never points downwards.
fn tilt(v: vec3<f32>, up: vec3<f32>) -> vec3<f32> {
    let axis = vec3<f32>(up.z, 0.0, -up.x);
    return v * up.y + cross(axis, v) + axis * (dot(axis, v) / (1.0 + up.y));
}

fn turn(v: vec3<f32>, sine: f32, cosine: f32) -> vec3<f32> {
    return vec3<f32>(v.x * cosine + v.z * sine, v.y, v.z * cosine - v.x * sine);
}

// The colour of a surface of a model, lit like the ground.
fn model_color(in: Model) -> vec3<f32> {
    var normal = normalize(in.normal);
    // Single faces, such as leaves, are lit on the side that is seen.
    if dot(normal, frame.eye.xyz - in.world) < 0.0 {
        normal = -normal;
    }
    let albedo = pow(in.color, vec3<f32>(2.2));
    let color = to_display(albedo * daylight(normal));
    return mix(color, in.tint.rgb, in.tint.a);
}

@fragment
fn object_fragment(in: Model) -> @location(0) vec4<f32> {
    return vec4<f32>(model_color(in), 1.0);
}

@fragment
fn ghost_fragment(in: Model) -> @location(0) vec4<f32> {
    return vec4<f32>(model_color(in), 0.6);
}

// Light of the sun and the sky on a surface.
fn daylight(normal: vec3<f32>) -> vec3<f32> {
    let diffuse = max(dot(normal, frame.sun.xyz), 0.0);
    let sky = 0.5 + 0.5 * normal.y;
    return vec3<f32>(1.05, 1.0, 0.9) * diffuse + vec3<f32>(0.22, 0.27, 0.36) * sky;
}

// The target is not sRGB: egui samples it as display values.
fn to_display(linear: vec3<f32>) -> vec3<f32> {
    return pow(clamp(linear, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
}
