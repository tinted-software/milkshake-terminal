use crate::config::Config;
use crate::markdown::{self, MarkdownDoc};
use crate::pseudo_terminal::{GridSize, PseudoTerminal};
use crate::shell;
use crate::theme::{Rgba, Theme, ansi_to_rgb};
use crate::vte::{MouseMode, Position, ShellIntegrationEvent, Vte, VteEvent, VteHandler};
use bytemuck::{Pod, Zeroable};
use compact_str::CompactString;
use crossbeam_channel::{Receiver, Sender};
use image::GenericImageView;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Instant;
use wgpu::{
    ColorTargetState, FragmentState, PipelineCompilationOptions, PipelineLayoutDescriptor,
    PrimitiveState, RenderPipeline, RenderPipelineDescriptor, ShaderModuleDescriptor, ShaderSource,
    TextureFormat, TextureSampleType, TextureViewDescriptor, TextureViewDimension, VertexAttribute,
    VertexBufferLayout, VertexFormat, VertexState, VertexStepMode,
};
use winit::event_loop::EventLoopProxy;

pub const HISTORY_ROWS: u32 = 1000;
pub const MAX_BLOCKS: usize = 500;
const MAX_RAW_CAPTURE_BYTES: usize = 512 * 1024;

pub const CELL_WIDTH: f32 = 9.0;
pub const CELL_HEIGHT: f32 = 18.0;
pub const FONT_SIZE: f32 = 14.5;

pub fn scaled_metrics(scale_factor: f64) -> (f32, f32, f32) {
    let scale = scale_factor.max(1.0) as f32;
    (CELL_WIDTH * scale, CELL_HEIGHT * scale, FONT_SIZE * scale)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CursorPos {
    pub x: u32,
    pub y: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CellStyle {
    pub fg: Rgba,
    pub bg: Option<Rgba>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
    pub strikethrough: bool,
}

impl Default for CellStyle {
    fn default() -> Self {
        Self {
            fg: Theme::FG_PRIMARY,
            bg: None,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            reverse: false,
            strikethrough: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub ch: char,
    pub style: CellStyle,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: CellStyle::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AnimatedCursor {
    pub position: (f32, f32),
    pub target: (f32, f32),
    pub last_tick: Instant,
    pub trail: VecDeque<CursorTrailSample>,
}

#[derive(Clone, Copy, Debug)]
pub struct CursorTrailSample {
    pub position: (f32, f32),
    pub born_at: Instant,
}

impl AnimatedCursor {
    pub fn new(position: CursorPos) -> Self {
        let now = Instant::now();
        Self {
            position: (position.x as f32, position.y as f32),
            target: (position.x as f32, position.y as f32),
            last_tick: now,
            trail: VecDeque::new(),
        }
    }

    pub fn set_target(&mut self, target: CursorPos) {
        let tx = target.x as f32;
        let ty = target.y as f32;
        if (self.target.0 - tx).abs() > 0.001 || (self.target.1 - ty).abs() > 0.001 {
            self.target = (tx, ty);
        }
    }

    pub fn snap(&mut self) {
        self.position = self.target;
        self.trail.clear();
    }

    pub fn update(&mut self) -> bool {
        let now = Instant::now();
        let dt = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;

        let mut changed = false;
        let smoothing = 1.0 - (-dt.as_secs_f32() * 24.0).exp();

        let dx = self.target.0 - self.position.0;
        let dy = self.target.1 - self.position.1;

        if dx.abs() > 0.001 || dy.abs() > 0.001 {
            self.trail.push_front(CursorTrailSample {
                position: self.position,
                born_at: now,
            });
            while self.trail.len() > 8 {
                self.trail.pop_back();
            }
            self.position.0 += dx * smoothing;
            self.position.1 += dy * smoothing;
            changed = true;
        } else {
            self.position = self.target;
        }

        while let Some(sample) = self.trail.back() {
            if now.duration_since(sample.born_at).as_millis() > 140 {
                self.trail.pop_back();
                changed = true;
            } else {
                break;
            }
        }

        changed || !self.trail.is_empty()
    }
}

const IMAGE_SHADER: &str = r#"
struct VertexInput {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
};

struct VertexOutput {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.pos = vec4<f32>(in.pos, 0.0, 1.0);
    out.uv = in.uv;
    return out;
}

@group(0) @binding(0) var image_tex: texture_2d<f32>;
@group(0) @binding(1) var image_sampler: sampler;

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    return textureSample(image_tex, image_sampler, in.uv);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ImageVertex {
    pos: [f32; 2],
    uv: [f32; 2],
}

pub struct ImageSprite {
    pub texture: wgpu::Texture,
    pub bind_group: wgpu::BindGroup,
    pub pipeline: RenderPipeline,
    pub vertex_buffer: wgpu::Buffer,
    pub vertex_count: u32,
    pub width: u32,
    pub height: u32,
    pub x: f32,
    pub y: f32,
}

impl ImageSprite {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: TextureFormat,
        rgba: &[u8],
        width: u32,
        height: u32,
        x: f32,
        y: f32,
        surface_width: f32,
        surface_height: f32,
    ) -> io::Result<Self> {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("terminal-image-texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        queue.write_texture(
            texture.as_image_copy(),
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("terminal-image-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("terminal-image-bind-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("terminal-image-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("terminal-image-shader"),
            source: ShaderSource::Wgsl(IMAGE_SHADER.into()),
        });

        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("terminal-image-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                buffers: &[VertexBufferLayout {
                    array_stride: std::mem::size_of::<ImageVertex>() as u64,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 0,
                            shader_location: 0,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 8,
                            shader_location: 1,
                        },
                    ],
                }],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let view = texture.create_view(&TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("terminal-image-bind-group"),
            layout: &bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("terminal-image-vertex-buffer"),
            size: (6 * std::mem::size_of::<ImageVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mut sprite = Self {
            texture,
            bind_group,
            pipeline,
            vertex_buffer,
            vertex_count: 6,
            width,
            height,
            x,
            y,
        };
        sprite.update_vertices(queue, surface_width, surface_height);
        Ok(sprite)
    }

    pub fn update_vertices(
        &mut self,
        queue: &wgpu::Queue,
        surface_width: f32,
        surface_height: f32,
    ) {
        let x0 = (self.x / surface_width) * 2.0 - 1.0;
        let x1 = ((self.x + self.width as f32) / surface_width) * 2.0 - 1.0;
        let y0 = 1.0 - (self.y / surface_height) * 2.0;
        let y1 = 1.0 - ((self.y + self.height as f32) / surface_height) * 2.0;

        let vertices = [
            ImageVertex {
                pos: [x0, y0],
                uv: [0.0, 0.0],
            },
            ImageVertex {
                pos: [x1, y0],
                uv: [1.0, 0.0],
            },
            ImageVertex {
                pos: [x1, y1],
                uv: [1.0, 1.0],
            },
            ImageVertex {
                pos: [x0, y0],
                uv: [0.0, 0.0],
            },
            ImageVertex {
                pos: [x1, y1],
                uv: [1.0, 1.0],
            },
            ImageVertex {
                pos: [x0, y1],
                uv: [0.0, 1.0],
            },
        ];

        queue.write_buffer(&self.vertex_buffer, 0, bytemuck::cast_slice(&vertices));
    }

    pub fn render<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        pass.draw(0..self.vertex_count, 0..1);
    }
}

#[derive(Clone, Debug)]
struct SavedScreen {
    cells: Vec<Cell>,
    row_start: usize,
    cursor: CursorPos,
    style: CellStyle,
    saved_cursor: Option<CursorPos>,
    screen_top: u32,
    margin_top: Option<u32>,
    margin_bottom: Option<u32>,
    max_written_row: u32,
}

#[derive(Debug)]
pub struct TerminalModel {
    pub cols: u32,
    pub viewport_rows: u32,
    pub row_start: usize,
    pub cells: Vec<Cell>,
    pub cursor: CursorPos,
    pub style: CellStyle,
    pub saved_cursor: Option<CursorPos>,
    pub scroll_offset: i32,
    pub mouse_mode: MouseMode,
    pub mouse_protocol_sgr: bool,
    pub focus_reporting: bool,
    pub bracketed_paste: bool,
    pub cursor_hidden: bool,
    pub dirty_rows: Vec<bool>,
    pub screen_top: u32,
    pub margin_top: Option<u32>,
    pub margin_bottom: Option<u32>,
    pub is_alt_buffer: bool,
    pub max_written_row: u32,
    saved_main: Option<SavedScreen>,
}

impl TerminalModel {
    pub fn new(cols: u32, viewport_rows: u32) -> Self {
        let cols = cols.max(1);
        let viewport_rows = viewport_rows.clamp(1, HISTORY_ROWS);
        Self {
            cols,
            viewport_rows,
            row_start: 0,
            cells: vec![Cell::default(); (cols * HISTORY_ROWS) as usize],
            cursor: CursorPos { x: 0, y: 0 },
            style: CellStyle::default(),
            saved_cursor: None,
            scroll_offset: 0,
            mouse_mode: MouseMode::None,
            mouse_protocol_sgr: false,
            focus_reporting: false,
            bracketed_paste: false,
            cursor_hidden: false,
            dirty_rows: vec![true; HISTORY_ROWS as usize],
            screen_top: 0,
            margin_top: None,
            margin_bottom: None,
            is_alt_buffer: false,
            max_written_row: 0,
            saved_main: None,
        }
    }

    pub fn resize(&mut self, cols: u32, viewport_rows: u32) {
        let new_cols = cols.max(1);
        let viewport_rows = viewport_rows.clamp(1, HISTORY_ROWS);
        if new_cols != self.cols {
            let old_cols = self.cols;
            let old_row_start = self.row_start;
            let old_cells = std::mem::take(&mut self.cells);
            self.cells = vec![Cell::default(); (new_cols * HISTORY_ROWS) as usize];

            for y in 0..HISTORY_ROWS {
                for x in 0..old_cols.min(new_cols) {
                    let old_physical_row = (old_row_start + y as usize) % HISTORY_ROWS as usize;
                    let old_idx = old_physical_row * old_cols as usize + x as usize;
                    let new_physical_row = (self.row_start + y as usize) % HISTORY_ROWS as usize;
                    let new_idx = new_physical_row * new_cols as usize + x as usize;
                    self.cells[new_idx] = old_cells[old_idx];
                }
            }
            self.cols = new_cols;
            self.cursor.x = self.cursor.x.min(self.cols.saturating_sub(1));
            self.dirty_rows.fill(true);
        }

        self.viewport_rows = viewport_rows;
        self.screen_top = self
            .screen_top
            .min(HISTORY_ROWS.saturating_sub(viewport_rows));
        self.scroll_offset = self.scroll_offset.clamp(0, self.screen_top as i32);
    }

    pub fn index(&self, y: u32, x: u32) -> usize {
        let row = (self.row_start + y as usize) % HISTORY_ROWS as usize;
        row * self.cols as usize + x as usize
    }

    pub fn get(&self, y: u32, x: u32) -> Cell {
        self.cells[self.index(y, x)]
    }

    pub fn set(&mut self, y: u32, x: u32, cell: Cell) {
        if y >= HISTORY_ROWS || x >= self.cols {
            return;
        }
        let idx = self.index(y, x);
        if self.cells[idx].ch != cell.ch || self.cells[idx].style != cell.style {
            self.cells[idx] = cell;
            let physical_row = (self.row_start + y as usize) % HISTORY_ROWS as usize;
            self.dirty_rows[physical_row] = true;
        }
        if cell.ch != ' ' || cell.style.bg.is_some() {
            self.max_written_row = self.max_written_row.max(y);
        }
    }

    pub fn reset_live_screen(&mut self) {
        let style = CellStyle::default();
        self.cells.fill(Cell { ch: ' ', style });
        self.dirty_rows.fill(true);
        self.row_start = 0;
        self.screen_top = 0;
        self.scroll_offset = 0;
        self.cursor = CursorPos { x: 0, y: 0 };
        self.max_written_row = 0;
        self.margin_top = None;
        self.margin_bottom = None;
    }

    pub fn clear_all(&mut self) {
        let style = self.clear_style();
        self.cells.fill(Cell { ch: ' ', style });
        self.dirty_rows.fill(true);
        self.max_written_row = 0;
    }

    fn clear_style(&self) -> CellStyle {
        CellStyle {
            fg: Theme::FG_PRIMARY,
            bg: self.style.bg,
            ..CellStyle::default()
        }
    }

    fn clear_cell(&mut self, y: u32, x: u32) {
        let style = self.clear_style();
        self.set(y, x, Cell { ch: ' ', style });
    }

    fn clear_row(&mut self, y: u32) {
        let style = self.clear_style();
        for x in 0..self.cols {
            let idx = self.index(y, x);
            self.cells[idx] = Cell { ch: ' ', style };
        }
        let physical_row = (self.row_start + y as usize) % HISTORY_ROWS as usize;
        self.dirty_rows[physical_row] = true;
    }

    fn scroll_up_one(&mut self) {
        self.row_start = (self.row_start + 1) % HISTORY_ROWS as usize;
        self.clear_row(HISTORY_ROWS - 1);
        self.cursor.y = HISTORY_ROWS - 1;
        self.max_written_row = self.max_written_row.saturating_sub(1);
    }

    fn ensure_cursor_visible(&mut self) {
        while self.cursor.y >= HISTORY_ROWS {
            self.scroll_up_one();
        }

        if self.cursor.y < self.screen_top {
            self.screen_top = self.cursor.y;
        } else if self.cursor.y >= self.screen_top + self.viewport_rows {
            if self.is_alt_buffer {
                self.cursor.y = self.screen_top + self.viewport_rows - 1;
            } else {
                self.screen_top = self.cursor.y - (self.viewport_rows - 1);
            }
        }
    }

    pub fn screen_top(&self) -> u32 {
        self.screen_top
    }

    pub fn current_view_top(&self) -> u32 {
        let screen_top = self.screen_top as i32;
        (screen_top - self.scroll_offset).max(0) as u32
    }

    pub fn apply_vte_event(
        &mut self,
        event: &VteEvent,
        writer: &Sender<Vec<u8>>,
        on_image: &mut dyn FnMut(CompactString),
    ) {
        let current_screen_top = self.screen_top;
        match *event {
            VteEvent::Echo(character) => {
                if character == '\t' {
                    let next_tab = (self.cursor.x / 8 + 1) * 8;
                    self.move_right(next_tab.saturating_sub(self.cursor.x));
                    self.ensure_cursor_visible();
                    return;
                }

                self.ensure_cursor_visible();
                self.set(
                    self.cursor.y,
                    self.cursor.x,
                    Cell {
                        ch: character,
                        style: self.style,
                    },
                );
                self.move_right(1);
            }
            VteEvent::LineFeed => {
                self.move_down(1);
                self.max_written_row = self.max_written_row.max(self.cursor.y);
            }
            VteEvent::Backspace => {
                self.cursor.x = self.cursor.x.saturating_sub(1);
            }
            VteEvent::Goto(Position { x, y }) => {
                let x = x.saturating_sub(1).min(self.cols.saturating_sub(1));
                let y = current_screen_top + y.saturating_sub(1);
                self.cursor = CursorPos { x, y };
                self.ensure_cursor_visible();
            }
            VteEvent::GotoX(x) => {
                self.cursor.x = x.min(self.cols.saturating_sub(1));
            }
            VteEvent::GotoY(y) => {
                self.cursor.y = current_screen_top + y.saturating_sub(1);
                self.ensure_cursor_visible();
            }
            VteEvent::SaveCursorPosition => {
                self.saved_cursor = Some(self.cursor);
            }
            VteEvent::RestoreCursorPosition => {
                if let Some(cursor) = self.saved_cursor {
                    self.cursor = cursor;
                    self.ensure_cursor_visible();
                }
            }
            VteEvent::LineUp(rows) => {
                self.move_up(rows);
                self.cursor.x = 0;
            }
            VteEvent::LineDown(rows) => {
                self.move_down(rows);
                self.cursor.x = 0;
            }
            VteEvent::MoveUp(rows) => self.move_up(rows),
            VteEvent::MoveDown(rows) => self.move_down(rows),
            VteEvent::MoveLeft(cols) => {
                self.cursor.x = self.cursor.x.saturating_sub(cols);
            }
            VteEvent::MoveRight(cols) => self.move_right(cols),
            VteEvent::ScrollUp(n) => {
                let mt = self.margin_top.unwrap_or(0) as usize;
                let mb = self.margin_bottom.unwrap_or(self.viewport_rows - 1) as usize;
                self.scroll_region_up(n as usize, mt, mb);
            }
            VteEvent::ScrollDown(n) => {
                let mt = self.margin_top.unwrap_or(0) as usize;
                let mb = self.margin_bottom.unwrap_or(self.viewport_rows - 1) as usize;
                self.scroll_region_down(n as usize, mt, mb);
            }
            VteEvent::ReportCursorPosition => {
                let row_in_view = self.cursor.y as i32 - current_screen_top as i32 + 1;
                let col_in_view = self.cursor.x + 1;
                let response = format!("\x1b[{row_in_view};{col_in_view}R");
                let _ = writer.send(response.into_bytes());
            }
            VteEvent::ReportDeviceAttributes => {
                let _ = writer.send(b"\x1b[?1;2c".to_vec());
            }
            VteEvent::ReportVersion => {
                let _ = writer.send(b"\x1b[>1;256;0c".to_vec());
            }
            VteEvent::Reset => self.style = CellStyle::default(),
            VteEvent::Bold => self.style.bold = true,
            VteEvent::Dim => self.style.dim = true,
            VteEvent::NormalIntensity => {
                self.style.bold = false;
                self.style.dim = false;
            }
            VteEvent::Italic => self.style.italic = true,
            VteEvent::NotItalic => self.style.italic = false,
            VteEvent::Underline => self.style.underline = true,
            VteEvent::NotUnderline => self.style.underline = false,
            VteEvent::Reverse => self.style.reverse = true,
            VteEvent::NotReverse => self.style.reverse = false,
            VteEvent::Strikethrough => self.style.strikethrough = true,
            VteEvent::NotStrikethrough => self.style.strikethrough = false,
            VteEvent::Foreground(color) => self.style.fg = ansi_to_rgb(color),
            VteEvent::ResetForeground => self.style.fg = CellStyle::default().fg,
            VteEvent::Background(color) => self.style.bg = Some(ansi_to_rgb(color)),
            VteEvent::ResetBackground => self.style.bg = None,
            VteEvent::ClearLeft => {
                let y = self.cursor.y;
                for x in 0..self.cursor.x {
                    self.clear_cell(y, x);
                }
            }
            VteEvent::ClearRight => {
                let y = self.cursor.y;
                for x in self.cursor.x..self.cols {
                    self.clear_cell(y, x);
                }
            }
            VteEvent::ClearLine => {
                self.clear_row(self.cursor.y);
            }
            VteEvent::ClearUp => {
                let st = self.screen_top;
                for y in st..self.cursor.y {
                    self.clear_row(y);
                }
                for x in 0..self.cursor.x {
                    self.clear_cell(self.cursor.y, x);
                }
            }
            VteEvent::ClearDown => {
                let st = self.screen_top;
                let bottom = (st + self.viewport_rows).min(HISTORY_ROWS);
                for x in self.cursor.x..self.cols {
                    self.clear_cell(self.cursor.y, x);
                }
                for y in (self.cursor.y + 1)..bottom {
                    self.clear_row(y);
                }
            }
            VteEvent::ClearAll | VteEvent::ClearEverything => {
                self.clear_all();
                self.cursor = CursorPos {
                    x: 0,
                    y: current_screen_top,
                };
            }
            VteEvent::Image(ref image) => {
                on_image(image.clone());
            }
            VteEvent::EnableMouseMode(mode) => match mode {
                MouseMode::Sgr => self.mouse_protocol_sgr = true,
                _ => self.mouse_mode = mode,
            },
            VteEvent::DisableMouseMode(mode) => match mode {
                MouseMode::Sgr => self.mouse_protocol_sgr = false,
                _ => {
                    if self.mouse_mode == mode {
                        self.mouse_mode = MouseMode::None;
                    }
                }
            },
            VteEvent::EnableBracketedPaste => self.bracketed_paste = true,
            VteEvent::DisableBracketedPaste => self.bracketed_paste = false,
            VteEvent::EnableAlternativeBuffer => {
                if !self.is_alt_buffer {
                    self.saved_main = Some(SavedScreen {
                        cells: self.cells.clone(),
                        row_start: self.row_start,
                        cursor: self.cursor,
                        style: self.style,
                        saved_cursor: self.saved_cursor,
                        screen_top: self.screen_top,
                        margin_top: self.margin_top,
                        margin_bottom: self.margin_bottom,
                        max_written_row: self.max_written_row,
                    });
                }
                self.is_alt_buffer = true;
                self.clear_all();
                self.cursor_hidden = false;
                self.screen_top = 0;
                self.row_start = 0;
                self.margin_top = None;
                self.margin_bottom = None;
                self.cursor = CursorPos { x: 0, y: 0 };
            }
            VteEvent::DisableAlternativeBuffer => {
                self.is_alt_buffer = false;
                if let Some(saved) = self.saved_main.take() {
                    if saved.cells.len() == self.cells.len() {
                        self.cells = saved.cells;
                        self.row_start = saved.row_start;
                        self.screen_top = saved.screen_top;
                        self.max_written_row = saved.max_written_row;
                    } else {
                        self.clear_all();
                        self.screen_top = 0;
                    }
                    self.cursor = saved.cursor;
                    self.style = saved.style;
                    self.saved_cursor = saved.saved_cursor;
                    self.margin_top = saved.margin_top;
                    self.margin_bottom = saved.margin_bottom;
                    self.dirty_rows.fill(true);
                } else {
                    self.clear_all();
                    self.screen_top = 0;
                    self.cursor = CursorPos { x: 0, y: 0 };
                }
                self.cursor_hidden = false;
            }
            VteEvent::EnableFocusReporting => self.focus_reporting = true,
            VteEvent::DisableFocusReporting => self.focus_reporting = false,
            VteEvent::ShowCursor => self.cursor_hidden = false,
            VteEvent::HideCursor => self.cursor_hidden = true,
            VteEvent::InsertLine(n) => self.insert_line(n),
            VteEvent::DeleteLine(n) => self.delete_line(n),
            VteEvent::InsertCharacter(n) => self.insert_character(n),
            VteEvent::DeleteCharacter(n) => self.delete_character(n),
            VteEvent::EraseCharacter(n) => self.erase_character(n),
            VteEvent::FullReset => {
                self.clear_all();
                self.style = CellStyle::default();
                self.cursor_hidden = false;
                self.cursor = CursorPos { x: 0, y: 0 };
                self.screen_top = 0;
                self.margin_top = None;
                self.margin_bottom = None;
                self.is_alt_buffer = false;
            }
            VteEvent::SetMargin { top, bottom } => {
                let st = self.screen_top;
                let top_val = top.unwrap_or(0);
                let bottom_val = bottom.unwrap_or(0);

                let t = if top_val == 0 { 1 } else { top_val }.saturating_sub(1);
                let b = if bottom_val == 0 {
                    self.viewport_rows
                } else {
                    bottom_val
                }
                .saturating_sub(1)
                .min(self.viewport_rows.saturating_sub(1));

                if t < b {
                    self.margin_top = Some(t);
                    self.margin_bottom = Some(b);
                } else {
                    self.margin_top = None;
                    self.margin_bottom = None;
                }
                self.cursor.x = 0;
                self.cursor.y = st + self.margin_top.unwrap_or(0);
            }
            VteEvent::Index => self.move_down(1),
            VteEvent::ReverseIndex => {
                let screen_top = self.screen_top;
                let cy_rel = self.cursor.y.saturating_sub(screen_top);
                let mt = self.margin_top.unwrap_or(0);
                if cy_rel == mt {
                    let mb = self.margin_bottom.unwrap_or(self.viewport_rows - 1);
                    self.scroll_region_down(1, mt as usize, mb as usize);
                } else {
                    self.cursor.y = self.cursor.y.saturating_sub(1);
                }
            }
            VteEvent::NextLine => {
                self.cursor.x = 0;
                self.move_down(1);
            }
            _ => {}
        }

        self.ensure_cursor_visible();
        self.scroll_offset = self.scroll_offset.clamp(0, self.screen_top as i32);
    }

    fn move_up(&mut self, rows: u32) {
        self.cursor.y = self.cursor.y.saturating_sub(rows.max(1));
    }

    fn move_down(&mut self, rows: u32) {
        let rows = rows.max(1);
        let screen_top = self.screen_top;
        let cy_rel = self.cursor.y.saturating_sub(screen_top);

        let mt = self.margin_top.unwrap_or(0);
        let mb = self.margin_bottom.unwrap_or(self.viewport_rows - 1);

        if cy_rel == mb {
            self.scroll_region_up(rows as usize, mt as usize, mb as usize);
            return;
        } else if cy_rel >= mt && cy_rel < mb && cy_rel + rows >= mb {
            let to_move = mb - cy_rel;
            let to_scroll = rows - to_move;
            self.cursor.y += to_move;
            if to_scroll > 0 {
                self.scroll_region_up(to_scroll as usize, mt as usize, mb as usize);
            }
            return;
        }

        self.cursor.y = self.cursor.y.saturating_add(rows);
        self.ensure_cursor_visible();
    }

    fn scroll_region_up(&mut self, n: usize, mt: usize, mb: usize) {
        let screen_top = self.screen_top as usize;
        let start_y = screen_top + mt;
        let end_y = screen_top + mb + 1;
        for y in start_y..end_y {
            let src_y = y + n;
            if src_y < end_y {
                for x in 0..self.cols {
                    let cell = self.get(src_y as u32, x);
                    self.set(y as u32, x, cell);
                }
            } else {
                self.clear_row(y as u32);
            }
            let physical = (self.row_start + y) % HISTORY_ROWS as usize;
            self.dirty_rows[physical] = true;
        }
    }

    fn scroll_region_down(&mut self, n: usize, mt: usize, mb: usize) {
        let screen_top = self.screen_top as usize;
        let start_y = screen_top + mt;
        let end_y = screen_top + mb + 1;

        for y in (start_y..end_y).rev() {
            if y >= start_y + n {
                let src_y = y - n;
                for x in 0..self.cols {
                    let cell = self.get(src_y as u32, x);
                    self.set(y as u32, x, cell);
                }
            } else {
                self.clear_row(y as u32);
            }
            let physical = (self.row_start + y) % HISTORY_ROWS as usize;
            self.dirty_rows[physical] = true;
        }
    }

    fn move_right(&mut self, cols: u32) {
        self.cursor.x = self.cursor.x.saturating_add(cols.max(1));
        if self.cursor.x >= self.cols {
            self.cursor.y = self.cursor.y.saturating_add(self.cursor.x / self.cols);
            self.cursor.x %= self.cols;
            self.ensure_cursor_visible();
        }
    }

    fn insert_line(&mut self, n: u32) {
        let n = n.max(1) as usize;
        let screen_top = self.screen_top as usize;
        let current_y = self.cursor.y as usize;

        let mt = self.margin_top.unwrap_or(0) as usize;
        let mb = self.margin_bottom.unwrap_or(self.viewport_rows - 1) as usize;

        let start_y = screen_top + mt;
        let limit_y = screen_top + mb + 1;

        if current_y < start_y || current_y >= limit_y {
            return;
        }

        for y in (current_y..limit_y).rev() {
            let target_y = y + n;
            if target_y < limit_y {
                for x in 0..self.cols {
                    let cell = self.get(y as u32, x);
                    self.set(target_y as u32, x, cell);
                }
                let phys = (self.row_start + target_y) % HISTORY_ROWS as usize;
                self.dirty_rows[phys] = true;
            }
            if y < current_y + n {
                self.clear_row(y as u32);
            }
            let phys = (self.row_start + y) % HISTORY_ROWS as usize;
            self.dirty_rows[phys] = true;
        }
    }

    fn delete_line(&mut self, n: u32) {
        let n = n.max(1) as usize;
        let screen_top = self.screen_top as usize;
        let current_y = self.cursor.y as usize;

        let mt = self.margin_top.unwrap_or(0) as usize;
        let mb = self.margin_bottom.unwrap_or(self.viewport_rows - 1) as usize;

        let start_y = screen_top + mt;
        let limit_y = screen_top + mb + 1;

        if current_y < start_y || current_y >= limit_y {
            return;
        }

        for y in current_y..limit_y {
            let src_y = y + n;
            if src_y < limit_y {
                for x in 0..self.cols {
                    let cell = self.get(src_y as u32, x);
                    self.set(y as u32, x, cell);
                }
            } else {
                self.clear_row(y as u32);
            }
            let phys = (self.row_start + y) % HISTORY_ROWS as usize;
            self.dirty_rows[phys] = true;
        }
    }

    fn insert_character(&mut self, n: u32) {
        let n = n.max(1) as usize;
        let y = self.cursor.y;
        let x = self.cursor.x as usize;
        for col in (x..self.cols as usize).rev() {
            let target_col = col + n;
            if target_col < self.cols as usize {
                let cell = self.get(y, col as u32);
                self.set(y, target_col as u32, cell);
            }
        }
        for col in x..(x + n).min(self.cols as usize) {
            self.clear_cell(y, col as u32);
        }
    }

    fn delete_character(&mut self, n: u32) {
        let n = n.max(1) as usize;
        let y = self.cursor.y;
        let x = self.cursor.x as usize;
        for col in x..self.cols as usize {
            let src_col = col + n;
            if src_col < self.cols as usize {
                let cell = self.get(y, src_col as u32);
                self.set(y, col as u32, cell);
            } else {
                self.clear_cell(y, col as u32);
            }
        }
    }

    fn erase_character(&mut self, n: u32) {
        let n = n.max(1);
        for x in self.cursor.x..(self.cursor.x + n).min(self.cols) {
            self.clear_cell(self.cursor.y, x);
        }
    }

    /// Snapshots trimmed non-empty lines from `[start_row..=end_row]`.
    pub fn snapshot_lines(&self, start_row: u32, end_row: u32) -> Vec<StyledLine> {
        if end_row < start_row || start_row >= HISTORY_ROWS {
            return Vec::new();
        }
        let end = end_row.min(HISTORY_ROWS - 1);
        let mut lines = Vec::new();
        for y in start_row..=end {
            let mut last_non_empty = 0usize;
            let mut row_cells = Vec::with_capacity(self.cols as usize);
            for x in 0..self.cols {
                let cell = self.get(y, x);
                if cell.ch != ' ' || cell.style.bg.is_some() {
                    last_non_empty = x as usize + 1;
                }
                row_cells.push(cell);
            }
            row_cells.truncate(last_non_empty);
            lines.push(StyledLine { cells: row_cells });
        }

        while lines.last().is_some_and(|l| l.cells.is_empty()) {
            lines.pop();
        }
        lines
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlockViewMode {
    Native,
    Raw,
}

#[derive(Clone, Debug)]
pub struct StyledLine {
    pub cells: Vec<Cell>,
}

#[derive(Clone, Debug)]
pub struct TerminalBlock {
    pub id: u64,
    pub cwd: String,
    pub git_branch: Option<String>,
    pub command: String,
    pub command_name: String,
    pub exit_code: Option<i32>,
    pub raw_lines: Vec<StyledLine>,
    pub raw_text: String,
    pub markdown: Option<MarkdownDoc>,
    pub view_mode: BlockViewMode,
}

pub struct TerminalTab {
    pub id: u64,
    pub title: String,
    pub cwd: String,
    pub git_branch: Option<String>,
    pub terminal: TerminalModel,
    pub blocks: Vec<TerminalBlock>,
    pub pty: Option<PseudoTerminal>,
    pub reader: Receiver<VteEvent>,
    pub writer: Sender<Vec<u8>>,
    pub cursor: AnimatedCursor,
    pub scroll_y: f32,
    pub pinned_to_bottom: bool,
    pub images: Vec<ImageSprite>,

    next_block_id: u64,
    in_command_output: bool,
    pending_command: Option<String>,
    output_start_row: u32,
    raw_output_buf: String,
    output_had_ansi: bool,
    command_used_alt_buffer: bool,
}

impl TerminalTab {
    pub fn spawn(
        id: u64,
        grid: GridSize,
        config: &Config,
        initial_cwd: Option<&Path>,
        proxy: EventLoopProxy,
        redraw_pending: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let mut pty = PseudoTerminal::new(grid)?;
        let mut command = shell::build_command(&config.shell, initial_cwd);
        pty.spawn(&mut command)?;

        let (reader_tx, reader_rx) = crossbeam_channel::unbounded::<VteEvent>();
        let mut pty_reader = pty.reader()?;
        thread::spawn(move || {
            let mut parser = Vte::new(VteChannelHandler(reader_tx));
            let mut bytes = [0u8; 4096];
            loop {
                match pty_reader.read(&mut bytes) {
                    Ok(0) | Err(_) => {
                        if !redraw_pending.swap(true, Ordering::AcqRel) {
                            proxy.wake_up();
                        }
                        break;
                    }
                    Ok(amount) => {
                        parser.process(&bytes[..amount]);
                        if !redraw_pending.swap(true, Ordering::AcqRel) {
                            proxy.wake_up();
                        }
                    }
                }
            }
        });

        let (writer_tx, writer_rx) = crossbeam_channel::unbounded::<Vec<u8>>();
        let mut pty_writer = pty.writer()?;
        thread::spawn(move || {
            for payload in writer_rx {
                let _ = pty_writer.write_all(&payload);
                let _ = pty_writer.flush();
            }
        });

        let cwd_path = initial_cwd
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| Path::new(".").to_path_buf());
        let cwd = cwd_path.to_string_lossy().into_owned();
        let title = shell::short_dir_name(&cwd);
        let git_branch = shell::detect_git_branch(&cwd);

        Ok(Self {
            id,
            title,
            cwd,
            git_branch,
            terminal: TerminalModel::new(grid.cols, grid.rows),
            blocks: Vec::new(),
            pty: Some(pty),
            reader: reader_rx,
            writer: writer_tx,
            cursor: AnimatedCursor::new(CursorPos { x: 0, y: 0 }),
            scroll_y: 0.0,
            pinned_to_bottom: true,
            images: Vec::new(),
            next_block_id: 1,
            in_command_output: false,
            pending_command: None,
            output_start_row: 0,
            raw_output_buf: String::new(),
            output_had_ansi: false,
            command_used_alt_buffer: false,
        })
    }

    #[cfg(test)]
    pub fn new_headless(cols: u32, rows: u32) -> (Self, Sender<VteEvent>, Receiver<Vec<u8>>) {
        let (reader_tx, reader_rx) = crossbeam_channel::unbounded::<VteEvent>();
        let (writer_tx, writer_rx) = crossbeam_channel::unbounded::<Vec<u8>>();
        let tab = Self {
            id: 1,
            title: "~".to_string(),
            cwd: "/home/theo".to_string(),
            git_branch: None,
            terminal: TerminalModel::new(cols, rows),
            blocks: Vec::new(),
            pty: None,
            reader: reader_rx,
            writer: writer_tx,
            cursor: AnimatedCursor::new(CursorPos { x: 0, y: 0 }),
            scroll_y: 0.0,
            pinned_to_bottom: true,
            images: Vec::new(),
            next_block_id: 1,
            in_command_output: false,
            pending_command: None,
            output_start_row: 0,
            raw_output_buf: String::new(),
            output_had_ansi: false,
            command_used_alt_buffer: false,
        };
        (tab, reader_tx, writer_rx)
    }

    pub fn resize(&mut self, grid: GridSize) {
        self.terminal.resize(grid.cols, grid.rows);
        if let Some(pty) = &self.pty
            && let Err(e) = pty.resize(grid)
        {
            tracing::warn!("Failed to resize PTY: {e}");
        }
    }

    pub fn pump_events(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: TextureFormat,
        surface_width: f32,
        surface_height: f32,
        scale_factor: f64,
        auto_markdown: bool,
    ) -> bool {
        let mut changed = false;
        while let Ok(event) = self.reader.try_recv() {
            changed = true;
            let cursor_x = self.terminal.cursor.x;
            let cursor_y = self.terminal.cursor.y;
            let mut decoded_images = Vec::new();
            self.apply_event(event, auto_markdown, &mut |image_b64| {
                if let Ok(image_data) =
                    base64::Engine::decode(&base64::engine::general_purpose::STANDARD, image_b64)
                    && let Ok(decoded) = image::load_from_memory(&image_data)
                {
                    decoded_images.push(decoded);
                }
            });

            for decoded in decoded_images {
                let rgba = decoded.to_rgba8();
                let (width, height) = decoded.dimensions();
                let x = cursor_x as f32 * CELL_WIDTH * scale_factor as f32;
                let y = cursor_y as f32 * CELL_HEIGHT * scale_factor as f32;
                if let Ok(sprite) = ImageSprite::new(
                    device,
                    queue,
                    format,
                    &rgba,
                    width,
                    height,
                    x,
                    y,
                    surface_width,
                    surface_height,
                ) {
                    self.images.push(sprite);
                }
            }
        }

        self.cursor.set_target(self.terminal.cursor);
        if self.terminal.cursor_hidden {
            self.cursor.snap();
        }
        changed
    }

    pub fn apply_event(
        &mut self,
        event: VteEvent,
        auto_markdown: bool,
        on_image: &mut dyn FnMut(CompactString),
    ) {
        match event {
            VteEvent::SetTitle(title) => {
                if !title.is_empty() && (self.in_command_output || self.terminal.is_alt_buffer) {
                    self.title = title.to_string();
                }
                return;
            }
            VteEvent::SetCwd(path) => {
                self.update_cwd(&path);
                return;
            }
            VteEvent::ShellIntegration(si) => {
                match si {
                    ShellIntegrationEvent::PromptStart => {
                        if !self.in_command_output && !self.terminal.is_alt_buffer {
                            self.terminal.reset_live_screen();
                        }
                    }
                    ShellIntegrationEvent::PromptEnd => {}
                    ShellIntegrationEvent::CommandLine(cmd) => {
                        let cleaned = cmd.trim_end_matches(['\r', '\n']).to_string();
                        self.pending_command = Some(cleaned);
                    }
                    ShellIntegrationEvent::CommandOutputStart => {
                        self.in_command_output = true;
                        self.output_start_row = self.terminal.cursor.y;
                        self.raw_output_buf.clear();
                        self.output_had_ansi = false;
                        self.command_used_alt_buffer = false;
                    }
                    ShellIntegrationEvent::CommandFinished(exit_code) => {
                        self.commit_command_block(exit_code, auto_markdown);
                    }
                    ShellIntegrationEvent::Property { key, value } => {
                        if key == "Cwd" && !value.is_empty() {
                            self.update_cwd(&value);
                        }
                    }
                }
                return;
            }
            VteEvent::ClearAll | VteEvent::ClearEverything if !self.terminal.is_alt_buffer => {
                self.blocks.clear();
                self.scroll_y = 0.0;
                self.pinned_to_bottom = true;
                self.in_command_output = false;
                self.pending_command = None;
                self.raw_output_buf.clear();
                self.terminal.reset_live_screen();
                return;
            }
            _ => {}
        }

        if self.in_command_output && !self.terminal.is_alt_buffer {
            match &event {
                VteEvent::Echo(ch) => {
                    if self.raw_output_buf.len() < MAX_RAW_CAPTURE_BYTES {
                        self.raw_output_buf.push(*ch);
                    }
                }
                VteEvent::LineFeed => {
                    if self.raw_output_buf.len() < MAX_RAW_CAPTURE_BYTES {
                        self.raw_output_buf.push('\n');
                    }
                }
                VteEvent::GotoX(0) => {
                    if self.raw_output_buf.len() < MAX_RAW_CAPTURE_BYTES {
                        self.raw_output_buf.push('\r');
                    }
                }
                VteEvent::Foreground(_) | VteEvent::Background(_) => {
                    self.output_had_ansi = true;
                }
                VteEvent::EnableAlternativeBuffer => {
                    self.command_used_alt_buffer = true;
                }
                _ => {}
            }
        } else if matches!(event, VteEvent::EnableAlternativeBuffer) && self.in_command_output {
            self.command_used_alt_buffer = true;
        }

        self.terminal
            .apply_vte_event(&event, &self.writer, on_image);
    }

    fn update_cwd(&mut self, cwd: &str) {
        self.cwd = cwd.to_string();
        self.title = shell::short_dir_name(cwd);
        self.git_branch = shell::detect_git_branch(cwd);
    }

    fn commit_command_block(&mut self, exit_code: Option<i32>, auto_markdown: bool) {
        self.in_command_output = false;
        let cmd = self.pending_command.take().unwrap_or_default();

        let raw_lines = if self.command_used_alt_buffer {
            Vec::new()
        } else {
            self.terminal
                .snapshot_lines(self.output_start_row, self.terminal.max_written_row)
        };

        let raw_text = if !self.raw_output_buf.is_empty() && !self.command_used_alt_buffer {
            normalize_captured_output(&self.raw_output_buf)
        } else {
            lines_to_plain_text(&raw_lines)
        };

        let cmd_trimmed = cmd.trim();
        if !cmd_trimmed.is_empty() || !raw_lines.is_empty() {
            let markdown = if !self.command_used_alt_buffer
                && markdown::is_markdown_output(cmd_trimmed, &raw_text, self.output_had_ansi)
            {
                Some(markdown::parse_markdown(&raw_text))
            } else {
                None
            };

            let view_mode = if markdown.is_some() && auto_markdown {
                BlockViewMode::Native
            } else {
                BlockViewMode::Raw
            };

            let command_name = extract_command_name(cmd_trimmed);
            let block_id = self.next_block_id;
            self.next_block_id += 1;

            self.blocks.push(TerminalBlock {
                id: block_id,
                cwd: self.cwd.clone(),
                git_branch: self.git_branch.clone(),
                command: cmd_trimmed.to_string(),
                command_name,
                exit_code,
                raw_lines,
                raw_text,
                markdown,
                view_mode,
            });

            if self.blocks.len() > MAX_BLOCKS {
                self.blocks.remove(0);
            }
        }

        self.raw_output_buf.clear();
        self.output_had_ansi = false;
        if self.command_used_alt_buffer {
            self.title = shell::short_dir_name(&self.cwd);
        }
        self.command_used_alt_buffer = false;
        self.terminal.reset_live_screen();
    }

    pub fn clear_blocks(&mut self) {
        self.blocks.clear();
        self.scroll_y = 0.0;
        self.pinned_to_bottom = true;
    }
}

fn extract_command_name(command: &str) -> String {
    let last_pipe = command.rsplit('|').next().unwrap_or(command).trim();
    let first = last_pipe.split_whitespace().next().unwrap_or("shell");
    Path::new(first)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(first)
        .to_string()
}

fn normalize_captured_output(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut line_start = 0usize;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                // Standard CRLF line ending: keep current line, let '\n' advance.
                continue;
            }
            // Bare CR (e.g. progress bar overwrite): rewind current line.
            out.truncate(line_start);
        } else if ch == '\n' {
            out.push('\n');
            line_start = out.len();
        } else {
            out.push(ch);
        }
    }
    out.trim_end_matches('\n').to_string()
}

fn lines_to_plain_text(lines: &[StyledLine]) -> String {
    lines
        .iter()
        .map(|l| l.cells.iter().map(|c| c.ch).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

struct VteChannelHandler(Sender<VteEvent>);

impl VteHandler for VteChannelHandler {
    fn vte_event(&mut self, event: VteEvent) {
        let _ = self.0.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_osc633_session_markdown_block_lifecycle() {
        let (mut tab, tx, _rx) = TerminalTab::new_headless(100, 40);
        let mut parser = Vte::new(VteChannelHandler(tx));

        let stream = concat!(
            "\x1b]633;A\x1b\\",
            "\x1b]633;P;Cwd=/home/theo\x1b\\",
            "~ > \x1b]633;B\x1b\\cd src/burn-vllm/\r\n",
            "\x1b]633;E;cd src/burn-vllm/\x1b\\",
            "\x1b]633;C\x1b\\",
            "\x1b]633;D;0\x1b\\",
            "\x1b]633;A\x1b\\",
            "\x1b]633;P;Cwd=/home/theo/src/burn-vllm\x1b\\",
            "burn-vllm > \x1b]633;B\x1b\\cat README.md\r\n",
            "\x1b]633;E;cat README.md\x1b\\",
            "\x1b]633;C\x1b\\",
            "# burn-vllm\r\n\r\nA Rust port of `vllm.cpp`.\r\n\r\n## Usage\r\n\r\n```sh\r\ncargo build --release\r\n```\r\n",
            "\x1b]633;D;0\x1b\\",
        );

        parser.process(stream.as_bytes());
        while let Ok(ev) = tab.reader.try_recv() {
            tab.apply_event(ev, true, &mut |_| {});
        }

        assert_eq!(tab.cwd, "/home/theo/src/burn-vllm");
        assert_eq!(tab.title, "burn-vllm");
        assert_eq!(tab.blocks.len(), 2);

        let cd_block = &tab.blocks[0];
        assert_eq!(cd_block.command, "cd src/burn-vllm/");
        assert!(cd_block.raw_lines.is_empty());
        assert!(cd_block.markdown.is_none());

        let md_block = &tab.blocks[1];
        assert_eq!(md_block.command, "cat README.md");
        assert_eq!(md_block.command_name, "cat");
        assert!(md_block.markdown.is_some());
        assert_eq!(md_block.view_mode, BlockViewMode::Native);
    }
}
