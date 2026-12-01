use crate::theme::Rgba;
use bytemuck::{Pod, Zeroable};

#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct UiRectVertex {
    pub pos: [f32; 2],
    pub local_pos: [f32; 2],
    pub half_size: [f32; 2],
    pub radius: f32,
    pub border_width: f32,
    pub fill_color: [f32; 4],
    pub border_color: [f32; 4],
}

pub struct UiRectRenderer {
    pipeline: wgpu::RenderPipeline,
    vertex_buffer: wgpu::Buffer,
    vertex_capacity: usize,
    vertex_count: u32,
}

impl UiRectRenderer {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("UI Rect Shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("ui_rect.wgsl").into()),
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("UI Rect Pipeline Layout"),
            bind_group_layouts: &[],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("UI Rect Pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<UiRectVertex>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute {
                            offset: 0,
                            shader_location: 0,
                            format: wgpu::VertexFormat::Float32x2,
                        },
                        wgpu::VertexAttribute {
                            offset: 8,
                            shader_location: 1,
                            format: wgpu::VertexFormat::Float32x2,
                        },
                        wgpu::VertexAttribute {
                            offset: 16,
                            shader_location: 2,
                            format: wgpu::VertexFormat::Float32x2,
                        },
                        wgpu::VertexAttribute {
                            offset: 24,
                            shader_location: 3,
                            format: wgpu::VertexFormat::Float32,
                        },
                        wgpu::VertexAttribute {
                            offset: 28,
                            shader_location: 4,
                            format: wgpu::VertexFormat::Float32,
                        },
                        wgpu::VertexAttribute {
                            offset: 32,
                            shader_location: 5,
                            format: wgpu::VertexFormat::Float32x4,
                        },
                        wgpu::VertexAttribute {
                            offset: 48,
                            shader_location: 6,
                            format: wgpu::VertexFormat::Float32x4,
                        },
                    ],
                }],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let vertex_capacity = 2048;
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("UI Rect Vertex Buffer"),
            size: (vertex_capacity * std::mem::size_of::<UiRectVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            pipeline,
            vertex_buffer,
            vertex_capacity,
            vertex_count: 0,
        }
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[UiRectVertex],
    ) {
        self.vertex_count = vertices.len() as u32;
        if vertices.is_empty() {
            return;
        }

        if vertices.len() > self.vertex_capacity {
            self.vertex_capacity = vertices.len().next_power_of_two();
            self.vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("UI Rect Vertex Buffer"),
                size: (self.vertex_capacity * std::mem::size_of::<UiRectVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }

        queue.write_buffer(&self.vertex_buffer, 0, bytemuck::cast_slice(vertices));
    }

    pub fn render<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        if self.vertex_count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        pass.draw(0..self.vertex_count, 0..1);
    }
}

pub fn push_rect(
    out: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    fill: Rgba,
) {
    push_rounded_rect(out, sw, sh, x, y, w, h, 0.0, 0.0, fill, Rgba::TRANSPARENT);
}

pub fn push_rounded_rect(
    out: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    border_width: f32,
    fill: Rgba,
    border: Rgba,
) {
    if w <= 0.0 || h <= 0.0 || sw <= 0.0 || sh <= 0.0 {
        return;
    }

    let half_w = w * 0.5;
    let half_h = h * 0.5;
    let pad = 1.0; // 1px AA margin
    let x0 = ((x - pad) / sw) * 2.0 - 1.0;
    let x1 = ((x + w + pad) / sw) * 2.0 - 1.0;
    let y0 = 1.0 - ((y - pad) / sh) * 2.0;
    let y1 = 1.0 - ((y + h + pad) / sh) * 2.0;

    let lx0 = -half_w - pad;
    let lx1 = half_w + pad;
    let ly0 = -half_h - pad;
    let ly1 = half_h + pad;

    let half_size = [half_w, half_h];
    let fill_color = fill.to_linear_f32();
    let border_color = border.to_linear_f32();

    let v00 = UiRectVertex {
        pos: [x0, y0],
        local_pos: [lx0, ly0],
        half_size,
        radius,
        border_width,
        fill_color,
        border_color,
    };
    let v10 = UiRectVertex {
        pos: [x1, y0],
        local_pos: [lx1, ly0],
        half_size,
        radius,
        border_width,
        fill_color,
        border_color,
    };
    let v11 = UiRectVertex {
        pos: [x1, y1],
        local_pos: [lx1, ly1],
        half_size,
        radius,
        border_width,
        fill_color,
        border_color,
    };
    let v01 = UiRectVertex {
        pos: [x0, y1],
        local_pos: [lx0, ly1],
        half_size,
        radius,
        border_width,
        fill_color,
        border_color,
    };

    out.extend_from_slice(&[v00, v10, v11, v00, v11, v01]);
}

pub fn draw_icon_plus(
    out: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgba,
) {
    let t = (size * 0.16).max(1.2);
    push_rounded_rect(
        out,
        sw,
        sh,
        cx - size * 0.5,
        cy - t * 0.5,
        size,
        t,
        t * 0.5,
        0.0,
        color,
        Rgba::TRANSPARENT,
    );
    push_rounded_rect(
        out,
        sw,
        sh,
        cx - t * 0.5,
        cy - size * 0.5,
        t,
        size,
        t * 0.5,
        0.0,
        color,
        Rgba::TRANSPARENT,
    );
}

pub fn draw_icon_close(
    out: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgba,
) {
    let steps = 5;
    let r = size * 0.42;
    let dot = (size * 0.17).max(1.3);
    for i in 0..steps {
        let t = (i as f32 / (steps - 1) as f32) * 2.0 - 1.0;
        let dx = t * r;
        let dy = t * r;
        push_rounded_rect(
            out,
            sw,
            sh,
            cx + dx - dot * 0.5,
            cy + dy - dot * 0.5,
            dot,
            dot,
            dot * 0.5,
            0.0,
            color,
            Rgba::TRANSPARENT,
        );
        push_rounded_rect(
            out,
            sw,
            sh,
            cx + dx - dot * 0.5,
            cy - dy - dot * 0.5,
            dot,
            dot,
            dot * 0.5,
            0.0,
            color,
            Rgba::TRANSPARENT,
        );
    }
}

pub fn draw_icon_copy(
    out: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgba,
) {
    let w = size * 0.62;
    let h = size * 0.72;
    let bw = (size * 0.11).max(1.1);
    let r = (size * 0.14).max(1.5);
    // Back sheet outline (top-left offset)
    push_rounded_rect(
        out,
        sw,
        sh,
        cx - size * 0.44,
        cy - size * 0.46,
        w,
        h,
        r,
        bw,
        Rgba::TRANSPARENT,
        color.with_alpha(180),
    );
    // Front sheet outline
    push_rounded_rect(
        out,
        sw,
        sh,
        cx - size * 0.18,
        cy - size * 0.22,
        w,
        h,
        r,
        bw,
        crate::theme::Theme::BG_PILL,
        color,
    );
}

pub fn draw_icon_file(
    out: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgba,
) {
    let w = size * 0.72;
    let h = size * 0.88;
    let bw = (size * 0.11).max(1.1);
    let r = (size * 0.14).max(1.5);
    let x = cx - w * 0.5;
    let y = cy - h * 0.5;
    push_rounded_rect(out, sw, sh, x, y, w, h, r, bw, Rgba::TRANSPARENT, color);
    let line_w = w * 0.52;
    let line_h = (size * 0.09).max(1.0);
    push_rect(
        out,
        sw,
        sh,
        x + w * 0.24,
        y + h * 0.34,
        line_w,
        line_h,
        color,
    );
    push_rect(
        out,
        sw,
        sh,
        x + w * 0.24,
        y + h * 0.56,
        line_w * 0.78,
        line_h,
        color,
    );
}

pub fn draw_icon_terminal(
    out: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgba,
) {
    let w = size * 0.96;
    let h = size * 0.78;
    let bw = (size * 0.11).max(1.1);
    let r = (size * 0.16).max(1.5);
    let x = cx - w * 0.5;
    let y = cy - h * 0.5;
    push_rounded_rect(out, sw, sh, x, y, w, h, r, bw, Rgba::TRANSPARENT, color);
    let dot = (size * 0.13).max(1.3);
    push_rect(out, sw, sh, x + w * 0.24, cy - dot * 0.9, dot, dot, color);
    push_rect(out, sw, sh, x + w * 0.36, cy - dot * 0.2, dot, dot, color);
    push_rect(out, sw, sh, x + w * 0.24, cy + dot * 0.5, dot, dot, color);
    push_rect(
        out,
        sw,
        sh,
        x + w * 0.52,
        cy + dot * 0.6,
        w * 0.26,
        (dot * 0.75).max(1.1),
        color,
    );
}

pub fn draw_icon_arrow_down(
    out: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgba,
) {
    let stem_w = (size * 0.14).max(1.5);
    let stem_h = size * 0.66;
    push_rounded_rect(
        out,
        sw,
        sh,
        cx - stem_w * 0.5,
        cy - size * 0.38,
        stem_w,
        stem_h,
        stem_w * 0.5,
        0.0,
        color,
        Rgba::TRANSPARENT,
    );
    let dot = (size * 0.15).max(1.4);
    for i in 0..4 {
        let f = i as f32 / 3.0;
        let dx = f * size * 0.30;
        let dy = size * 0.32 - f * size * 0.26;
        push_rounded_rect(
            out,
            sw,
            sh,
            cx - dx - dot * 0.5,
            cy + dy - dot * 0.5,
            dot,
            dot,
            dot * 0.5,
            0.0,
            color,
            Rgba::TRANSPARENT,
        );
        push_rounded_rect(
            out,
            sw,
            sh,
            cx + dx - dot * 0.5,
            cy + dy - dot * 0.5,
            dot,
            dot,
            dot * 0.5,
            0.0,
            color,
            Rgba::TRANSPARENT,
        );
    }
}

pub fn draw_icon_sparkle(
    out: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgba,
) {
    let t = (size * 0.15).max(1.3);
    push_rounded_rect(
        out,
        sw,
        sh,
        cx - t * 0.5,
        cy - size * 0.45,
        t,
        size * 0.90,
        t * 0.5,
        0.0,
        color,
        Rgba::TRANSPARENT,
    );
    push_rounded_rect(
        out,
        sw,
        sh,
        cx - size * 0.45,
        cy - t * 0.5,
        size * 0.90,
        t,
        t * 0.5,
        0.0,
        color,
        Rgba::TRANSPARENT,
    );
    let c = size * 0.26;
    push_rounded_rect(
        out,
        sw,
        sh,
        cx - c * 0.5,
        cy - c * 0.5,
        c,
        c,
        c * 0.5,
        0.0,
        color,
        Rgba::TRANSPARENT,
    );
}

pub fn draw_icon_gear(
    out: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgba,
) {
    let r = size * 0.30;
    let bw = (size * 0.12).max(1.1);
    // Ring
    push_rounded_rect(
        out,
        sw,
        sh,
        cx - r,
        cy - r,
        r * 2.0,
        r * 2.0,
        r,
        bw,
        Rgba::TRANSPARENT,
        color,
    );
    // Hub
    let hub = size * 0.16;
    push_rounded_rect(
        out,
        sw,
        sh,
        cx - hub * 0.5,
        cy - hub * 0.5,
        hub,
        hub,
        hub * 0.5,
        0.0,
        color,
        Rgba::TRANSPARENT,
    );
    // Eight teeth around the ring
    let t = size * 0.16;
    let d = r + t * 0.35;
    for i in 0..8 {
        let ang = i as f32 * std::f32::consts::FRAC_PI_4;
        let tx = cx + ang.cos() * d;
        let ty = cy + ang.sin() * d;
        push_rounded_rect(
            out,
            sw,
            sh,
            tx - t * 0.5,
            ty - t * 0.5,
            t,
            t,
            t * 0.3,
            0.0,
            color,
            Rgba::TRANSPARENT,
        );
    }
}

pub fn draw_icon_search(
    out: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgba,
) {
    let r = size * 0.32;
    let bw = (size * 0.13).max(1.1);
    let ccx = cx - size * 0.07;
    let ccy = cy - size * 0.07;
    push_rounded_rect(
        out,
        sw,
        sh,
        ccx - r,
        ccy - r,
        r * 2.0,
        r * 2.0,
        r,
        bw,
        Rgba::TRANSPARENT,
        color,
    );
    // Diagonal handle
    let dot = (size * 0.13).max(1.2);
    let diag = std::f32::consts::FRAC_1_SQRT_2;
    let start = r * 0.95;
    let step = r * 0.55;
    for i in 0..3 {
        let d = start + i as f32 * step;
        let px = ccx + d * diag;
        let py = ccy + d * diag;
        push_rounded_rect(
            out,
            sw,
            sh,
            px - dot * 0.5,
            py - dot * 0.5,
            dot,
            dot,
            dot * 0.5,
            0.0,
            color,
            Rgba::TRANSPARENT,
        );
    }
}
