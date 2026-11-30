struct VertexInput {
    @location(0) pos: vec2<f32>,
    @location(1) local_pos: vec2<f32>,
    @location(2) half_size: vec2<f32>,
    @location(3) radius: f32,
    @location(4) border_width: f32,
    @location(5) fill_color: vec4<f32>,
    @location(6) border_color: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) pos: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) half_size: vec2<f32>,
    @location(2) radius: f32,
    @location(3) border_width: f32,
    @location(4) fill_color: vec4<f32>,
    @location(5) border_color: vec4<f32>,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.pos = vec4<f32>(in.pos, 0.0, 1.0);
    out.local_pos = in.local_pos;
    out.half_size = in.half_size;
    out.radius = in.radius;
    out.border_width = in.border_width;
    out.fill_color = in.fill_color;
    out.border_color = in.border_color;
    return out;
}

fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - b + vec2<f32>(r, r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0, 0.0))) - r;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let r = min(in.radius, min(in.half_size.x, in.half_size.y));
    let d = sd_rounded_box(in.local_pos, in.half_size, r);
    let aa = max(fwidth(d), 0.5);
    let outer_alpha = 1.0 - smoothstep(-aa, aa, d);
    if (outer_alpha <= 0.001) {
        discard;
    }

    var col = in.fill_color;
    if (in.border_width > 0.0 && in.border_color.a > 0.0) {
        let inner_t = smoothstep(-in.border_width - aa, -in.border_width + aa, d);
        let border_mix = inner_t * in.border_color.a;
        col = vec4<f32>(
            mix(in.fill_color.rgb, in.border_color.rgb, border_mix),
            max(in.fill_color.a, border_mix)
        );
    }

    return vec4<f32>(col.rgb, col.a * outer_alpha);
}
