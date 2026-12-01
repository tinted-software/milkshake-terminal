#![allow(dead_code)]

use crate::bloom::BloomRenderer;
use crate::config::Config;
use crate::markdown::layout_markdown;
use crate::pseudo_terminal::GridSize;
use crate::shell::short_dir_name;
use crate::terminal::{
    BlockViewMode, HISTORY_ROWS, StyledLine, TerminalBlock, TerminalTab, scaled_metrics,
};
use crate::text::{FontAtlas, SDFTextRenderer, TextVertex, generate_atlas};
use crate::theme::{Rgba, Theme};
use crate::ui_rect::{
    Rect, UiRectRenderer, UiRectVertex, draw_icon_arrow_down, draw_icon_close, draw_icon_copy,
    draw_icon_file, draw_icon_gear, draw_icon_plus, draw_icon_search, draw_icon_sparkle,
    draw_icon_terminal, push_rect, push_rounded_rect,
};
use crate::vte::MouseMode;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wgpu::{
    CompositeAlphaMode, CurrentSurfaceTexture, DeviceDescriptor, Instance, LoadOp, Operations,
    PresentMode, RenderPassColorAttachment, RenderPassDescriptor, RequestAdapterOptions,
    SurfaceConfiguration, TextureFormat, TextureUsages, TextureViewDescriptor,
};
use winit::application::ApplicationHandler;
use winit::cursor::CursorIcon;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowAttributes, WindowId};

mod bloom;
mod config;
mod convert;
#[cfg(target_os = "macos")]
mod macos_transparency;
mod markdown;
mod pseudo_terminal;
mod shell;
mod terminal;
mod text;
mod theme;
mod ui_rect;
mod vte;

pub const FONT_DATA: &[u8] = include_bytes!("../assets/fonts/FiraCode.ttc");

const TOP_BAR_HEIGHT_LOGICAL: f32 = 38.0;
const PADDING_X_LOGICAL: f32 = 20.0;
const PADDING_Y_LOGICAL: f32 = 14.0;
const BLOCK_GAP_LOGICAL: f32 = 18.0;
const TOAST_DURATION: Duration = Duration::from_millis(2200);

const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 3.0;
const ZOOM_STEP: f32 = 1.1;
const BLOOM_LEVELS: [f32; 3] = [0.12, 0.25, 0.45];
const BLOOM_LEVEL_LABELS: [&str; 3] = ["Low", "Medium", "High"];
const TRANSPARENCY_LEVELS: [f32; 5] = [0.70, 0.85, 0.92, 0.96, 0.99];

const SETTINGS_WIDTH_LOGICAL: f32 = 860.0;
const SETTINGS_HEIGHT_LOGICAL: f32 = 560.0;
const SETTINGS_SIDEBAR_W_LOGICAL: f32 = 200.0;
const SETTINGS_ROW_H_LOGICAL: f32 = 58.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsCategory {
    General,
    Appearance,
    Terminal,
}

impl SettingsCategory {
    const ALL: [SettingsCategory; 3] = [
        SettingsCategory::General,
        SettingsCategory::Appearance,
        SettingsCategory::Terminal,
    ];

    fn title(self) -> &'static str {
        match self {
            SettingsCategory::General => "General",
            SettingsCategory::Appearance => "Appearance",
            SettingsCategory::Terminal => "Terminal",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsRow {
    MarkdownAutoPreview,
    Bloom,
    BloomIntensity(u8),
    Transparency,
    TransparencyOpacity(u8),
    Zoom,
}

struct SettingsRowSpec {
    section: &'static str,
    title: &'static str,
    desc: &'static str,
    row: SettingsRow,
}

fn category_rows(category: SettingsCategory) -> &'static [SettingsRowSpec] {
    match category {
        SettingsCategory::General => &[SettingsRowSpec {
            section: "Interface",
            title: "Markdown auto-preview",
            desc: "Render command output that looks like Markdown as rich text.",
            row: SettingsRow::MarkdownAutoPreview,
        }],
        SettingsCategory::Appearance => &[
            SettingsRowSpec {
                section: "Effects",
                title: "Bloom glow",
                desc: "Draw a soft glow around bright text and UI accents.",
                row: SettingsRow::Bloom,
            },
            SettingsRowSpec {
                section: "Effects",
                title: "Bloom intensity",
                desc: "How strongly bright content blooms.",
                row: SettingsRow::BloomIntensity(0),
            },
            SettingsRowSpec {
                section: "Window",
                title: "Window transparency",
                desc: "Let the desktop show through the terminal background.",
                row: SettingsRow::Transparency,
            },
            SettingsRowSpec {
                section: "Window",
                title: "Background opacity",
                desc: "How see-through the window background is.",
                row: SettingsRow::TransparencyOpacity(0),
            },
        ],
        SettingsCategory::Terminal => &[SettingsRowSpec {
            section: "Display",
            title: "Zoom",
            desc: "Font and cell size. Also Ctrl+scroll wheel or Ctrl +/-.",
            row: SettingsRow::Zoom,
        }],
    }
}

#[derive(Clone, Debug, PartialEq)]
enum HitAction {
    SwitchTab(usize),
    CloseTab(usize),
    NewTab,
    ClearActiveTab,
    BlockSetMode { block_id: u64, mode: BlockViewMode },
    BlockCopy { block_id: u64 },
    ScrollToBottom,
    ScrollbarTrack,
    ToggleSettings,
    CloseSettings,
    SelectSettingsCategory(SettingsCategory),
    SettingsToggle(SettingsRow),
    SetBloomIntensity(u8),
    SetTransparencyOpacity(u8),
    SettingsZoomStep(i32),
    SettingsZoomReset,
}

#[derive(Clone, Debug)]
struct UiHitbox {
    rect: Rect,
    action: HitAction,
}

struct Toast {
    message: String,
    created_at: Instant,
}

struct WindowState {
    window: Arc<dyn Window>,
    proxy: EventLoopProxy,
    redraw_pending: Arc<AtomicBool>,

    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    surface_config: SurfaceConfiguration,

    font_atlas: FontAtlas,
    face: ttf_parser::Face<'static>,

    viewport_rect_renderer: UiRectRenderer,
    viewport_text_renderer: SDFTextRenderer,
    overlay_rect_renderer: UiRectRenderer,
    overlay_text_renderer: SDFTextRenderer,
    settings_rect_renderer: UiRectRenderer,
    settings_text_renderer: SDFTextRenderer,

    scale_factor: f64,
    font_scale: f32,
    config: Config,
    bloom_renderer: BloomRenderer,
    main_scene_texture: Option<wgpu::Texture>,
    main_scene_view: Option<wgpu::TextureView>,

    tabs: Vec<TerminalTab>,
    active_tab: usize,
    next_tab_id: u64,

    hitboxes: Vec<UiHitbox>,
    hovered_hitbox: Option<usize>,
    last_mouse_pos_px: (f32, f32),
    last_grid_mouse: (u32, u32),
    modifiers: ModifiersState,
    is_mouse_down: bool,
    dragging_scrollbar: bool,
    last_max_scroll: f32,

    settings_open: bool,
    settings_category: SettingsCategory,
    settings_scroll: f32,
    settings_search: String,
    settings_content_h: f32,
    settings_viewport_h: f32,
    settings_dialog_rect: Rect,
    settings_content_scissor: Option<(u32, u32, u32, u32)>,

    toast: Option<Toast>,
    #[cfg(not(target_os = "android"))]
    clipboard: Option<arboard::Clipboard>,
}

impl WindowState {
    async fn new(
        window: Arc<dyn Window>,
        proxy: EventLoopProxy,
        redraw_pending: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let size = window.surface_size();
        let scale_factor = window.scale_factor();

        let mut instance_descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        instance_descriptor.backends = wgpu::Backends::all();
        let instance = Instance::new(instance_descriptor);
        let surface = instance
            .create_surface(window.clone())
            .map_err(|e| io::Error::other(format!("create_surface failed: {e}")))?;

        let adapter = instance
            .request_adapter(&RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .map_err(|e| io::Error::other(format!("request_adapter failed: {e}")))?;

        let (device, queue) = adapter
            .request_device(&DeviceDescriptor {
                required_features: wgpu::Features::empty(),
                required_limits: adapter.limits(),
                ..Default::default()
            })
            .await
            .map_err(|e| io::Error::other(format!("request_device failed: {e}")))?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, TextureFormat::Rgba8Unorm | TextureFormat::Bgra8Unorm))
            .or_else(|| caps.formats.iter().copied().find(|f| f.is_srgb()))
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| io::Error::other("no surface format available"))?;
        let present_mode = PresentMode::AutoVsync;
        let alpha_mode = if caps
            .alpha_modes
            .contains(&CompositeAlphaMode::PostMultiplied)
        {
            CompositeAlphaMode::PostMultiplied
        } else if caps.alpha_modes.contains(&CompositeAlphaMode::Opaque) {
            CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes[0]
        };

        let limits = device.limits();
        let width = size.width.clamp(1, limits.max_texture_dimension_2d);
        let height = size.height.clamp(1, limits.max_texture_dimension_2d);

        let config = Config::load();
        let mut surface_config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        if config.transparency.enabled
            && caps
                .alpha_modes
                .contains(&CompositeAlphaMode::PostMultiplied)
        {
            surface_config.alpha_mode = CompositeAlphaMode::PostMultiplied;
        }
        surface.configure(&device, &surface_config);

        let font_atlas = generate_atlas(&device, &queue, FONT_DATA);
        let viewport_rect_renderer = UiRectRenderer::new(&device, format);
        let viewport_text_renderer = SDFTextRenderer::new(&device, format);
        let overlay_rect_renderer = UiRectRenderer::new(&device, format);
        let overlay_text_renderer = SDFTextRenderer::new(&device, format);
        let settings_rect_renderer = UiRectRenderer::new(&device, format);
        let settings_text_renderer = SDFTextRenderer::new(&device, format);
        let bloom_renderer = BloomRenderer::new(&device, format);

        let (main_scene_texture, main_scene_view) = if config.bloom.enabled {
            Self::create_scene_texture(&device, format, width, height)
        } else {
            (None, None)
        };

        #[cfg(target_os = "macos")]
        if config.transparency.enabled {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(handle) = window.window_handle()
                && let RawWindowHandle::AppKit(appkit) = handle.as_raw()
            {
                let ptr = appkit.ns_view.as_ptr();
                unsafe {
                    macos_transparency::make_window_transparent(ptr);
                }
            }
        }

        let grid = grid_from_surface(width, height, scale_factor);
        let first_tab = TerminalTab::spawn(
            1,
            grid,
            &config,
            None,
            proxy.clone(),
            redraw_pending.clone(),
        )?;

        let face = ttf_parser::Face::parse(FONT_DATA, 4)
            .unwrap_or_else(|_| ttf_parser::Face::parse(FONT_DATA, 0).unwrap());

        Ok(Self {
            window,
            proxy,
            redraw_pending,
            device,
            queue,
            surface,
            surface_config,
            font_atlas,
            face,
            viewport_rect_renderer,
            viewport_text_renderer,
            overlay_rect_renderer,
            overlay_text_renderer,
            settings_rect_renderer,
            settings_text_renderer,
            scale_factor,
            font_scale: 1.0,
            config,
            bloom_renderer,
            main_scene_texture,
            main_scene_view,
            tabs: vec![first_tab],
            active_tab: 0,
            next_tab_id: 2,
            hitboxes: Vec::new(),
            hovered_hitbox: None,
            last_mouse_pos_px: (0.0, 0.0),
            last_grid_mouse: (0, 0),
            modifiers: ModifiersState::default(),
            is_mouse_down: false,
            dragging_scrollbar: false,
            last_max_scroll: 0.0,
            settings_open: false,
            settings_category: SettingsCategory::General,
            settings_scroll: 0.0,
            settings_search: String::new(),
            settings_content_h: 0.0,
            settings_viewport_h: 1.0,
            settings_dialog_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
            settings_content_scissor: None,
            toast: None,
            #[cfg(not(target_os = "android"))]
            clipboard: arboard::Clipboard::new().ok(),
        })
    }

    fn create_scene_texture(
        device: &wgpu::Device,
        format: TextureFormat,
        width: u32,
        height: u32,
    ) -> (Option<wgpu::Texture>, Option<wgpu::TextureView>) {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Main Scene Texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = tex.create_view(&TextureViewDescriptor::default());
        (Some(tex), Some(view))
    }

    fn current_grid(&self) -> GridSize {
        grid_from_surface(
            self.surface_config.width,
            self.surface_config.height,
            self.effective_scale(),
        )
    }

    fn effective_scale(&self) -> f64 {
        (self.scale_factor.max(1.0) as f32 * self.font_scale) as f64
    }

    fn adjust_zoom(&mut self, factor: f32) {
        self.set_zoom((self.font_scale * factor).clamp(MIN_ZOOM, MAX_ZOOM));
    }

    fn reset_zoom(&mut self) {
        self.set_zoom(1.0);
    }

    fn set_zoom(&mut self, zoom: f32) {
        if (self.font_scale - zoom).abs() < 0.001 {
            return;
        }
        self.font_scale = zoom;
        let grid = self.current_grid();
        for tab in &mut self.tabs {
            tab.resize(grid);
        }
        self.show_toast(format!("Zoom {}%", (zoom * 100.0).round() as i32));
    }

    fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
        if self.settings_open {
            self.settings_scroll = 0.0;
            self.settings_search.clear();
        }
    }

    fn set_bloom_enabled(&mut self, on: bool) {
        self.config.bloom.enabled = on;
        if on {
            let (tex, view) = Self::create_scene_texture(
                &self.device,
                self.surface_config.format,
                self.surface_config.width,
                self.surface_config.height,
            );
            self.main_scene_texture = tex;
            self.main_scene_view = view;
        } else {
            self.main_scene_texture = None;
            self.main_scene_view = None;
        }
        self.config.save();
        self.show_toast(if on {
            "Bloom glow enabled"
        } else {
            "Bloom glow disabled"
        });
    }

    fn set_markdown_auto_preview(&mut self, on: bool) {
        self.config.markdown.auto_preview = on;
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            for block in &mut tab.blocks {
                if block.markdown.is_some() {
                    block.view_mode = if on {
                        BlockViewMode::Native
                    } else {
                        BlockViewMode::Raw
                    };
                }
            }
        }
        self.config.save();
        self.show_toast(if on {
            "Auto Markdown preview enabled"
        } else {
            "Auto Markdown preview disabled"
        });
    }

    fn set_transparency_enabled(&mut self, on: bool) {
        self.config.transparency.enabled = on;
        #[cfg(target_os = "macos")]
        if on {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(handle) = self.window.window_handle()
                && let RawWindowHandle::AppKit(appkit) = handle.as_raw()
            {
                unsafe {
                    macos_transparency::make_window_transparent(appkit.ns_view.as_ptr());
                }
            }
        }
        self.config.save();
        self.show_toast(if on {
            "Window transparency enabled"
        } else {
            "Window transparency disabled"
        });
    }

    fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }

        let limits = self.device.limits();
        let width = width.clamp(1, limits.max_texture_dimension_2d);
        let height = height.clamp(1, limits.max_texture_dimension_2d);

        self.surface_config.width = width;
        self.surface_config.height = height;
        self.surface.configure(&self.device, &self.surface_config);

        self.scale_factor = self.window.scale_factor();
        let grid = self.current_grid();
        for tab in &mut self.tabs {
            tab.resize(grid);
        }

        if self.config.bloom.enabled {
            let (tex, view) =
                Self::create_scene_texture(&self.device, self.surface_config.format, width, height);
            self.main_scene_texture = tex;
            self.main_scene_view = view;
        }
    }

    fn spawn_new_tab(&mut self) {
        let grid = self.current_grid();
        let cwd = self
            .tabs
            .get(self.active_tab)
            .map(|t| PathBuf::from(&t.cwd))
            .filter(|p| p.is_dir());
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        match TerminalTab::spawn(
            id,
            grid,
            &self.config,
            cwd.as_deref(),
            self.proxy.clone(),
            self.redraw_pending.clone(),
        ) {
            Ok(tab) => {
                self.tabs.push(tab);
                self.active_tab = self.tabs.len() - 1;
                self.show_toast("New shell tab opened");
            }
            Err(err) => {
                self.show_toast(format!("Failed to open tab: {err}"));
            }
        }
    }

    fn close_tab(&mut self, idx: usize, event_loop: Option<&dyn ActiveEventLoop>) {
        if self.tabs.len() <= 1 {
            if let Some(el) = event_loop {
                el.exit();
            }
            return;
        }
        if idx < self.tabs.len() {
            self.tabs.remove(idx);
            if self.active_tab >= self.tabs.len() {
                self.active_tab = self.tabs.len() - 1;
            } else if idx < self.active_tab {
                self.active_tab = self.active_tab.saturating_sub(1);
            }
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some(Toast {
            message: msg.into(),
            created_at: Instant::now(),
        });
    }

    fn copy_text(&mut self, text: &str, label: &str) {
        #[cfg(not(target_os = "android"))]
        if let Some(cb) = &mut self.clipboard
            && cb.set_text(text.to_string()).is_ok()
        {
            self.show_toast(label);
            return;
        }
        let _ = (text, label);
        self.show_toast("Clipboard unavailable");
    }

    fn paste_clipboard(&mut self) {
        #[cfg(not(target_os = "android"))]
        if let Some(cb) = &mut self.clipboard
            && let Ok(text) = cb.get_text()
            && !text.is_empty()
            && let Some(tab) = self.tabs.get_mut(self.active_tab)
        {
            tab.pinned_to_bottom = true;
            if tab.terminal.bracketed_paste {
                let mut payload = Vec::with_capacity(text.len() + 12);
                payload.extend_from_slice(b"\x1b[200~");
                payload.extend_from_slice(text.as_bytes());
                payload.extend_from_slice(b"\x1b[201~");
                let _ = tab.writer.send(payload);
            } else {
                let _ = tab.writer.send(text.into_bytes());
            }
        }
    }

    fn handle_keyboard(
        &mut self,
        event: &winit::event::KeyEvent,
        event_loop: &dyn ActiveEventLoop,
    ) {
        if event.state != ElementState::Pressed {
            return;
        }

        let ctrl = self.modifiers.control_key();
        let shift = self.modifiers.shift_key();
        let meta_key = self.modifiers.meta_key();

        // Settings dialog is modal: it captures the keyboard
        if self.settings_open {
            if (ctrl || meta_key)
                && let Key::Character(c) = &event.logical_key
                && c.to_ascii_lowercase().as_str() == ","
            {
                self.toggle_settings();
                return;
            }
            if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                self.toggle_settings();
                return;
            }
            if !ctrl && !meta_key {
                match &event.logical_key {
                    Key::Named(NamedKey::Backspace) => {
                        self.settings_search.pop();
                    }
                    Key::Character(c) => {
                        self.settings_search.push_str(c);
                    }
                    _ => {}
                }
            }
            return;
        }

        // Settings + zoom shortcuts: Ctrl+, / Ctrl +/- / Ctrl+0 (or Cmd on macOS)
        if (ctrl || meta_key)
            && let Key::Character(c) = &event.logical_key
        {
            match c.to_ascii_lowercase().as_str() {
                "," => {
                    self.toggle_settings();
                    return;
                }
                "=" | "+" => {
                    self.adjust_zoom(ZOOM_STEP);
                    return;
                }
                "-" | "_" => {
                    self.adjust_zoom(1.0 / ZOOM_STEP);
                    return;
                }
                "0" => {
                    self.reset_zoom();
                    return;
                }
                _ => {}
            }
        }

        // Tab & UI shortcuts
        if ((ctrl && shift) || meta_key)
            && let Key::Character(c) = &event.logical_key
        {
            match c.to_ascii_lowercase().as_str() {
                "t" => {
                    self.spawn_new_tab();
                    return;
                }
                "w" => {
                    self.close_tab(self.active_tab, Some(event_loop));
                    return;
                }
                "m" => {
                    if let Some(tab) = self.tabs.get_mut(self.active_tab)
                        && let Some(block) =
                            tab.blocks.iter_mut().rev().find(|b| b.markdown.is_some())
                    {
                        block.view_mode = match block.view_mode {
                            BlockViewMode::Native => BlockViewMode::Raw,
                            BlockViewMode::Raw => BlockViewMode::Native,
                        };
                        let label = match block.view_mode {
                            BlockViewMode::Native => "Switched preview to Native",
                            BlockViewMode::Raw => "Switched preview to Raw",
                        };
                        self.show_toast(label);
                    }
                    return;
                }
                "c" => {
                    if let Some(raw) = self
                        .tabs
                        .get(self.active_tab)
                        .and_then(|t| t.blocks.last())
                        .map(|b| b.raw_text.clone())
                        .filter(|s| !s.is_empty())
                    {
                        self.copy_text(&raw, "Copied last output to clipboard");
                    }
                    return;
                }
                "v" => {
                    self.paste_clipboard();
                    return;
                }
                "k" => {
                    if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                        tab.clear_blocks();
                    }
                    self.show_toast("Cleared terminal blocks");
                    return;
                }
                _ => {}
            }
        }

        if ctrl && matches!(event.logical_key, Key::Named(NamedKey::Tab)) {
            if self.tabs.len() > 1 {
                if shift {
                    self.active_tab = if self.active_tab == 0 {
                        self.tabs.len() - 1
                    } else {
                        self.active_tab - 1
                    };
                } else {
                    self.active_tab = (self.active_tab + 1) % self.tabs.len();
                }
            }
            return;
        }

        // Scrollback shortcuts
        if shift {
            let page = (self.surface_config.height as f32 * 0.8).max(100.0);
            if matches!(event.logical_key, Key::Named(NamedKey::PageUp)) {
                if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                    tab.pinned_to_bottom = false;
                    tab.scroll_y = (tab.scroll_y - page).max(0.0);
                }
                return;
            }
            if matches!(event.logical_key, Key::Named(NamedKey::PageDown)) {
                if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                    tab.scroll_y = (tab.scroll_y + page).min(self.last_max_scroll);
                    if tab.scroll_y >= self.last_max_scroll - 2.0 {
                        tab.pinned_to_bottom = true;
                    }
                }
                return;
            }
        }

        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };

        // Any terminal input returns viewport to the live prompt
        if !matches!(
            event.logical_key,
            Key::Named(NamedKey::Shift)
                | Key::Named(NamedKey::Control)
                | Key::Named(NamedKey::Alt)
                | Key::Named(NamedKey::Meta)
        ) {
            tab.pinned_to_bottom = true;
        }

        if ctrl
            && let Key::Character(c) = &event.logical_key
            && let Some(ch) = c.chars().next()
            && ch.is_ascii_alphabetic()
        {
            let code = (ch.to_ascii_uppercase() as u8) - b'@';
            let _ = tab.writer.send(vec![code]);
            return;
        }

        if let Some(payload) = convert::convert_key_with_mods(
            &event.logical_key.as_ref(),
            event.text.as_deref(),
            self.modifiers,
        ) {
            let _ = tab.writer.send(payload.as_bytes().to_vec());
        }
    }

    fn handle_mouse_wheel(&mut self, delta: MouseScrollDelta) {
        let scale = self.scale_factor.max(1.0) as f32;

        if self.settings_open {
            let wheel_dy = match delta {
                MouseScrollDelta::LineDelta(_, y) => y * 40.0 * scale,
                MouseScrollDelta::PixelDelta(pos) => pos.y as f32,
            };
            let max_scroll = (self.settings_content_h - self.settings_viewport_h).max(0.0);
            self.settings_scroll = (self.settings_scroll - wheel_dy).clamp(0.0, max_scroll);
            return;
        }

        // Ctrl+wheel zooms the terminal instead of scrolling
        if self.modifiers.control_key() || self.modifiers.meta_key() {
            let dir = match delta {
                MouseScrollDelta::LineDelta(_, y) => y,
                MouseScrollDelta::PixelDelta(pos) => pos.y as f32,
            };
            if dir > 0.0 {
                self.adjust_zoom(ZOOM_STEP);
            } else if dir < 0.0 {
                self.adjust_zoom(1.0 / ZOOM_STEP);
            }
            return;
        }

        let top_bar_h = TOP_BAR_HEIGHT_LOGICAL * scale;
        if self.last_mouse_pos_px.1 < top_bar_h {
            return;
        }

        let (_, cell_height, _) = scaled_metrics(self.effective_scale());
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };

        if tab.terminal.is_alt_buffer && tab.terminal.mouse_mode != MouseMode::None {
            let btn = match delta {
                MouseScrollDelta::LineDelta(_, y) => {
                    if y > 0.0 {
                        64
                    } else {
                        65
                    }
                }
                MouseScrollDelta::PixelDelta(pos) => {
                    if pos.y > 0.0 {
                        64
                    } else {
                        65
                    }
                }
            };
            let (x, y) = self.last_grid_mouse;
            self.report_mouse(btn, x, y, true);
            return;
        }

        let dy = match delta {
            MouseScrollDelta::LineDelta(_, y) => y * cell_height * 3.0,
            MouseScrollDelta::PixelDelta(pos) => pos.y as f32,
        };

        let new_scroll = (tab.scroll_y - dy).clamp(0.0, self.last_max_scroll);
        tab.scroll_y = new_scroll;
        tab.pinned_to_bottom = new_scroll >= (self.last_max_scroll - 2.0).max(0.0);
    }

    fn handle_cursor_moved(&mut self, pos: PhysicalPosition<f64>) {
        let px = pos.x as f32;
        let py = pos.y as f32;
        self.last_mouse_pos_px = (px, py);

        if self.dragging_scrollbar {
            let scale = self.scale_factor.max(1.0) as f32;
            let top_bar_h = TOP_BAR_HEIGHT_LOGICAL * scale;
            let viewport_h = (self.surface_config.height as f32 - top_bar_h).max(1.0);
            let ratio = ((py - top_bar_h) / viewport_h).clamp(0.0, 1.0);
            if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                tab.scroll_y = ratio * self.last_max_scroll;
                tab.pinned_to_bottom = ratio >= 0.99;
            }
            return;
        }

        let prev_hover = self.hovered_hitbox;
        self.hovered_hitbox = self.hitboxes.iter().rposition(|h| h.rect.contains(px, py));
        if self.hovered_hitbox != prev_hover {
            let icon = if self.hovered_hitbox.is_some() {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            };
            self.window.set_cursor(icon.into());
        }

        let scale = self.scale_factor.max(1.0) as f32;
        let top_bar_h = TOP_BAR_HEIGHT_LOGICAL * scale;
        let (cell_width, cell_height, _) = scaled_metrics(self.effective_scale());
        let gx = ((px - PADDING_X_LOGICAL * scale).max(0.0) / cell_width).floor() as u32;
        let gy = ((py - top_bar_h).max(0.0) / cell_height).floor() as u32;
        self.last_grid_mouse = (gx, gy);

        if let Some(tab) = self.tabs.get(self.active_tab)
            && tab.terminal.is_alt_buffer
            && !self.settings_open
        {
            let is_any = tab.terminal.mouse_mode == MouseMode::AnyMotion;
            let is_btn = tab.terminal.mouse_mode == MouseMode::ButtonMotion && self.is_mouse_down;
            if is_any || is_btn {
                self.report_mouse(32, gx, gy, true);
            }
        }
    }

    fn handle_mouse_input(
        &mut self,
        state: ElementState,
        button: MouseButton,
        pos: PhysicalPosition<f64>,
        event_loop: &dyn ActiveEventLoop,
    ) {
        let px = pos.x as f32;
        let py = pos.y as f32;
        self.last_mouse_pos_px = (px, py);

        if button == MouseButton::Left && state == ElementState::Released {
            self.dragging_scrollbar = false;
        }

        // Modal settings dialog: presses inside go to its hitboxes, presses outside close it.
        // Non-press events are ignored so the release after the opening click can't re-toggle.
        if self.settings_open {
            if button == MouseButton::Left && state == ElementState::Pressed {
                if !self.settings_dialog_rect.contains(px, py) {
                    self.settings_open = false;
                } else if let Some(hit) = self
                    .hitboxes
                    .iter()
                    .rev()
                    .find(|h| h.rect.contains(px, py))
                    .cloned()
                {
                    self.execute_hit_action(hit.action, py, event_loop);
                }
            }
            return;
        }

        if button == MouseButton::Left
            && state == ElementState::Pressed
            && let Some(hit) = self
                .hitboxes
                .iter()
                .rev()
                .find(|h| h.rect.contains(px, py))
                .cloned()
        {
            self.execute_hit_action(hit.action, py, event_loop);
            return;
        }

        self.is_mouse_down = state == ElementState::Pressed;
        let scale = self.scale_factor.max(1.0) as f32;
        let top_bar_h = TOP_BAR_HEIGHT_LOGICAL * scale;
        if py < top_bar_h {
            return;
        }

        let (cell_width, cell_height, _) = scaled_metrics(self.effective_scale());
        let gx = ((px - PADDING_X_LOGICAL * scale).max(0.0) / cell_width).floor() as u32;
        let gy = ((py - top_bar_h).max(0.0) / cell_height).floor() as u32;
        self.last_grid_mouse = (gx, gy);

        let btn = match button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            _ => return,
        };
        self.report_mouse(btn, gx, gy, state == ElementState::Pressed);
    }

    fn execute_hit_action(&mut self, action: HitAction, py: f32, event_loop: &dyn ActiveEventLoop) {
        match action {
            HitAction::SwitchTab(idx) => {
                if idx < self.tabs.len() {
                    self.active_tab = idx;
                }
            }
            HitAction::CloseTab(idx) => {
                self.close_tab(idx, Some(event_loop));
            }
            HitAction::NewTab => {
                self.spawn_new_tab();
            }
            HitAction::ToggleSettings => self.toggle_settings(),
            HitAction::CloseSettings => self.settings_open = false,
            HitAction::SelectSettingsCategory(category) => {
                if self.settings_category != category {
                    self.settings_category = category;
                    self.settings_scroll = 0.0;
                }
            }
            HitAction::SettingsToggle(row) => match row {
                SettingsRow::MarkdownAutoPreview => {
                    let on = !self.config.markdown.auto_preview;
                    self.set_markdown_auto_preview(on);
                }
                SettingsRow::Bloom => {
                    let on = !self.config.bloom.enabled;
                    self.set_bloom_enabled(on);
                }
                SettingsRow::Transparency => {
                    let on = !self.config.transparency.enabled;
                    self.set_transparency_enabled(on);
                }
                _ => {}
            },
            HitAction::SetBloomIntensity(level) => {
                let level = (level as usize).min(BLOOM_LEVELS.len() - 1);
                self.config.bloom.intensity = BLOOM_LEVELS[level];
                self.config.save();
                self.show_toast(format!("Bloom intensity: {}", BLOOM_LEVEL_LABELS[level]));
            }
            HitAction::SetTransparencyOpacity(level) => {
                let level = (level as usize).min(TRANSPARENCY_LEVELS.len() - 1);
                self.config.transparency.opacity = TRANSPARENCY_LEVELS[level];
                self.config.save();
                self.show_toast(format!(
                    "Background opacity: {}%",
                    (TRANSPARENCY_LEVELS[level] * 100.0).round() as i32
                ));
            }
            HitAction::SettingsZoomStep(dir) => {
                if dir < 0 {
                    self.adjust_zoom(1.0 / ZOOM_STEP);
                } else {
                    self.adjust_zoom(ZOOM_STEP);
                }
            }
            HitAction::SettingsZoomReset => self.reset_zoom(),
            HitAction::ClearActiveTab => {
                if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                    tab.clear_blocks();
                }
                self.show_toast("Cleared terminal blocks");
            }
            HitAction::BlockSetMode { block_id, mode } => {
                if let Some(tab) = self.tabs.get_mut(self.active_tab)
                    && let Some(block) = tab.blocks.iter_mut().find(|b| b.id == block_id)
                    && block.markdown.is_some()
                {
                    block.view_mode = mode;
                }
            }
            HitAction::BlockCopy { block_id } => {
                if let Some(raw) = self
                    .tabs
                    .get(self.active_tab)
                    .and_then(|t| t.blocks.iter().find(|b| b.id == block_id))
                    .map(|b| b.raw_text.clone())
                {
                    self.copy_text(&raw, "Copied output to clipboard");
                }
            }
            HitAction::ScrollToBottom => {
                if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                    tab.pinned_to_bottom = true;
                    tab.scroll_y = self.last_max_scroll;
                }
            }
            HitAction::ScrollbarTrack => {
                self.dragging_scrollbar = true;
                let scale = self.scale_factor.max(1.0) as f32;
                let top_bar_h = TOP_BAR_HEIGHT_LOGICAL * scale;
                let viewport_h = (self.surface_config.height as f32 - top_bar_h).max(1.0);
                let ratio = ((py - top_bar_h) / viewport_h).clamp(0.0, 1.0);
                if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                    tab.scroll_y = ratio * self.last_max_scroll;
                    tab.pinned_to_bottom = ratio >= 0.99;
                }
            }
        }
    }

    fn report_mouse(&mut self, button: u32, x: u32, y: u32, pressed: bool) {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return;
        };
        if tab.terminal.mouse_mode == MouseMode::None {
            return;
        }

        let x = x.min(tab.terminal.cols.saturating_sub(1));
        let y = y.min(tab.terminal.viewport_rows.saturating_sub(1));

        let mut b = button;
        if self.modifiers.shift_key() {
            b |= 4;
        }
        if self.modifiers.alt_key() {
            b |= 8;
        }
        if self.modifiers.control_key() {
            b |= 16;
        }

        if tab.terminal.mouse_protocol_sgr {
            let suffix = if pressed { 'M' } else { 'm' };
            let report = format!("\x1b[<{};{};{}{}", b, x + 1, y + 1, suffix);
            let _ = tab.writer.send(report.into_bytes());
        } else if x < 223 && y < 223 {
            let mut data = Vec::with_capacity(6);
            data.extend_from_slice(b"\x1b[M");
            let b_val = if pressed { b } else { 3 | (b & 0x1c) };
            data.push((b_val as u8).wrapping_add(32));
            data.push((x as u8).wrapping_add(33));
            data.push((y as u8).wrapping_add(33));
            let _ = tab.writer.send(data);
        }
    }

    fn handle_focus(&mut self, focused: bool) {
        if let Some(tab) = self.tabs.get(self.active_tab)
            && tab.terminal.focus_reporting
        {
            let escape = if focused { b"\x1b[I" } else { b"\x1b[O" };
            let _ = tab.writer.send(escape.to_vec());
        }
    }

    fn redraw(&mut self) {
        let sw = self.surface_config.width as f32;
        let sh = self.surface_config.height as f32;
        let scale = self.scale_factor.max(1.0) as f32;
        let auto_md = self.config.markdown.auto_preview;

        let effective_scale = self.effective_scale();
        for tab in &mut self.tabs {
            tab.pump_events(
                &self.device,
                &self.queue,
                self.surface_config.format,
                sw,
                sh,
                effective_scale,
                auto_md,
            );
        }

        if let Some(toast) = &self.toast
            && toast.created_at.elapsed() >= TOAST_DURATION
        {
            self.toast = None;
        }

        self.hitboxes.clear();

        let mut vp_rects: Vec<UiRectVertex> = Vec::new();
        let mut vp_texts: Vec<TextVertex> = Vec::new();
        let mut ov_rects: Vec<UiRectVertex> = Vec::new();
        let mut ov_texts: Vec<TextVertex> = Vec::new();

        let top_bar_h = TOP_BAR_HEIGHT_LOGICAL * scale;
        let pad_x = PADDING_X_LOGICAL * scale;
        let pad_y = PADDING_Y_LOGICAL * scale;
        let (cell_width, cell_height, font_size) = scaled_metrics(self.effective_scale());
        let metrics = &self.font_atlas.metrics;
        let face = &self.face;

        let is_alt_buffer = self
            .tabs
            .get(self.active_tab)
            .is_some_and(|t| t.terminal.is_alt_buffer);

        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            if is_alt_buffer {
                self.last_max_scroll = 0.0;
                let view_top = tab.terminal.current_view_top();
                let view_rows = tab.terminal.viewport_rows;
                for row_idx in 0..view_rows {
                    let y_row = view_top + row_idx;
                    let py = top_bar_h + row_idx as f32 * cell_height;
                    for col in 0..tab.terminal.cols {
                        let cell = tab.terminal.get(y_row, col);
                        let px = pad_x + col as f32 * cell_width;
                        let (fg, bg) = if cell.style.reverse {
                            (
                                cell.style.bg.unwrap_or(Theme::BG_WINDOW),
                                Some(cell.style.fg),
                            )
                        } else {
                            (cell.style.fg, cell.style.bg)
                        };
                        if let Some(bg_c) = bg {
                            push_rect(&mut vp_rects, sw, sh, px, py, cell_width, cell_height, bg_c);
                        }
                        let mut ch = cell.ch;
                        if is_custom_block(ch)
                            && append_custom_block(
                                &mut vp_rects,
                                sw,
                                sh,
                                px,
                                py,
                                cell_width,
                                cell_height,
                                ch,
                                fg,
                            )
                        {
                            ch = ' ';
                        }
                        if ch != ' ' {
                            let weight = if cell.style.bold { 0.9 } else { 0.0 };
                            let fg_adj = if cell.style.dim {
                                fg.with_alpha(155)
                            } else {
                                fg
                            };
                            SDFTextRenderer::layout_char_styled(
                                metrics,
                                face,
                                ch,
                                px,
                                py,
                                cell_width,
                                cell_height,
                                font_size,
                                sw,
                                sh,
                                fg_adj.to_linear_f32(),
                                weight,
                                cell.style.italic,
                                &mut vp_texts,
                            );
                        }
                    }
                }

                // Cursor in alt buffer
                if !tab.terminal.cursor_hidden {
                    let cx = pad_x + tab.cursor.position.0 * cell_width;
                    let cy = top_bar_h + (tab.cursor.position.1 - view_top as f32) * cell_height;
                    push_rounded_rect(
                        &mut vp_rects,
                        sw,
                        sh,
                        cx,
                        cy + 1.0 * scale,
                        2.5 * scale,
                        (cell_height - 2.0 * scale).max(4.0),
                        1.2 * scale,
                        0.0,
                        Theme::ACCENT_CYAN_BRIGHT,
                        Rgba::TRANSPARENT,
                    );
                }
            } else {
                // Tern document stream + live prompt
                let content_w = (sw - pad_x * 2.0 - 12.0 * scale).max(160.0 * scale);
                let block_gap = BLOCK_GAP_LOGICAL * scale;
                let header_h = cell_height + 6.0 * scale;

                // Pass 1: measure total document height
                let mut block_heights = Vec::with_capacity(tab.blocks.len());
                let mut doc_h = pad_y;
                for block in &tab.blocks {
                    let body_h = measure_block_body(
                        block,
                        content_w,
                        font_size,
                        cell_height,
                        scale,
                        sw,
                        sh,
                        metrics,
                        face,
                    );
                    let bh = header_h
                        + if body_h > 0.0 {
                            8.0 * scale + body_h
                        } else {
                            0.0
                        };
                    block_heights.push(bh);
                    doc_h += bh + block_gap;
                }

                let live_rows =
                    (tab.terminal.max_written_row.max(tab.terminal.cursor.y) + 1).min(HISTORY_ROWS);
                let live_h = live_rows as f32 * cell_height + pad_y * 2.0;
                doc_h += live_h;

                let viewport_h = (sh - top_bar_h).max(1.0);
                let max_scroll = (doc_h - viewport_h).max(0.0);
                self.last_max_scroll = max_scroll;

                if tab.pinned_to_bottom {
                    tab.scroll_y = max_scroll;
                } else {
                    tab.scroll_y = tab.scroll_y.clamp(0.0, max_scroll);
                }

                let scroll_y = tab.scroll_y;
                let mut cur_y = top_bar_h + pad_y - scroll_y;

                // Pass 2: render visible blocks
                let mut block_hitboxes = Vec::new();
                for (block, &bh) in tab.blocks.iter().zip(block_heights.iter()) {
                    let block_bottom = cur_y + bh;
                    if block_bottom >= top_bar_h - 40.0 && cur_y <= sh + 40.0 {
                        render_block(
                            block,
                            pad_x,
                            cur_y,
                            content_w,
                            font_size,
                            cell_width,
                            cell_height,
                            scale,
                            sw,
                            sh,
                            metrics,
                            face,
                            &mut vp_rects,
                            &mut vp_texts,
                            &mut block_hitboxes,
                        );
                    }
                    cur_y += bh + block_gap;
                }
                self.hitboxes
                    .extend(block_hitboxes.into_iter().filter_map(|mut h| {
                        if h.rect.y + h.rect.h <= top_bar_h {
                            return None;
                        }
                        if h.rect.y < top_bar_h {
                            let clipped_h = (h.rect.y + h.rect.h) - top_bar_h;
                            h.rect.y = top_bar_h;
                            h.rect.h = clipped_h;
                        }
                        Some(h)
                    }));

                // Live terminal prompt & streaming area
                let live_top_y = cur_y;
                for row in 0..live_rows {
                    let py = live_top_y + row as f32 * cell_height;
                    if py + cell_height < top_bar_h || py > sh {
                        continue;
                    }
                    for col in 0..tab.terminal.cols {
                        let cell = tab.terminal.get(row, col);
                        let px = pad_x + col as f32 * cell_width;
                        let (fg, bg) = if cell.style.reverse {
                            (
                                cell.style.bg.unwrap_or(Theme::BG_WINDOW),
                                Some(cell.style.fg),
                            )
                        } else {
                            (cell.style.fg, cell.style.bg)
                        };
                        if let Some(bg_c) = bg {
                            push_rect(&mut vp_rects, sw, sh, px, py, cell_width, cell_height, bg_c);
                        }
                        let mut ch = cell.ch;
                        if is_custom_block(ch)
                            && append_custom_block(
                                &mut vp_rects,
                                sw,
                                sh,
                                px,
                                py,
                                cell_width,
                                cell_height,
                                ch,
                                fg,
                            )
                        {
                            ch = ' ';
                        }
                        if ch != ' ' {
                            let weight = if cell.style.bold { 0.9 } else { 0.0 };
                            SDFTextRenderer::layout_char_styled(
                                metrics,
                                face,
                                ch,
                                px,
                                py,
                                cell_width,
                                cell_height,
                                font_size,
                                sw,
                                sh,
                                fg.to_linear_f32(),
                                weight,
                                cell.style.italic,
                                &mut vp_texts,
                            );
                        }
                    }
                }

                // Live animated cursor + subtle trail
                if !tab.terminal.cursor_hidden {
                    for (idx, sample) in std::iter::once((tab.cursor.position, 235u8))
                        .chain(tab.cursor.trail.iter().enumerate().map(|(i, s)| {
                            let a = match i {
                                0 => 130,
                                1 => 85,
                                2 => 50,
                                _ => 25,
                            };
                            (s.position, a)
                        }))
                        .enumerate()
                    {
                        let cx = pad_x + sample.0.0 * cell_width;
                        let cy = live_top_y + sample.0.1 * cell_height + 1.5 * scale;
                        if cy + cell_height < top_bar_h || cy > sh {
                            continue;
                        }
                        let w = if idx == 0 { 2.4 * scale } else { 2.0 * scale };
                        let h = (cell_height - 3.0 * scale).max(4.0);
                        push_rounded_rect(
                            &mut vp_rects,
                            sw,
                            sh,
                            cx,
                            cy,
                            w,
                            h,
                            w * 0.5,
                            0.0,
                            Theme::ACCENT_CYAN_BRIGHT.with_alpha(sample.1),
                            Rgba::TRANSPARENT,
                        );
                    }
                }

                // Scrollbar thumb
                if max_scroll > 0.0 {
                    let track_x = sw - 8.0 * scale;
                    let track_w = 5.0 * scale;
                    let ratio = (viewport_h / doc_h).clamp(0.08, 1.0);
                    let thumb_h = (viewport_h * ratio).max(28.0 * scale);
                    let thumb_y = top_bar_h + (scroll_y / max_scroll) * (viewport_h - thumb_h);
                    let track_rect =
                        Rect::new(track_x - 6.0 * scale, top_bar_h, 14.0 * scale, viewport_h);
                    let hovered =
                        track_rect.contains(self.last_mouse_pos_px.0, self.last_mouse_pos_px.1);
                    push_rounded_rect(
                        &mut ov_rects,
                        sw,
                        sh,
                        track_x,
                        thumb_y,
                        track_w,
                        thumb_h,
                        track_w * 0.5,
                        0.0,
                        if hovered || self.dragging_scrollbar {
                            Theme::SCROLLBAR_THUMB_HOVER
                        } else {
                            Theme::SCROLLBAR_THUMB
                        },
                        Rgba::TRANSPARENT,
                    );
                    self.hitboxes.push(UiHitbox {
                        rect: track_rect,
                        action: HitAction::ScrollbarTrack,
                    });
                }

                // Floating scroll-to-bottom button (bottom right, matching screenshot)
                if !tab.pinned_to_bottom && max_scroll > 0.0 {
                    let btn_sz = 32.0 * scale;
                    let bx = sw - btn_sz - 18.0 * scale;
                    let by = sh - btn_sz - 18.0 * scale;
                    let btn_rect = Rect::new(bx, by, btn_sz, btn_sz);
                    let hovered =
                        btn_rect.contains(self.last_mouse_pos_px.0, self.last_mouse_pos_px.1);
                    push_rounded_rect(
                        &mut ov_rects,
                        sw,
                        sh,
                        bx,
                        by,
                        btn_sz,
                        btn_sz,
                        btn_sz * 0.5,
                        1.0 * scale,
                        if hovered {
                            Theme::BG_PILL_ACTIVE
                        } else {
                            Theme::BG_PILL
                        },
                        Theme::BORDER_PILL,
                    );
                    draw_icon_arrow_down(
                        &mut ov_rects,
                        sw,
                        sh,
                        bx + btn_sz * 0.5,
                        by + btn_sz * 0.5,
                        14.0 * scale,
                        Theme::FG_BRIGHT,
                    );
                    self.hitboxes.push(UiHitbox {
                        rect: btn_rect,
                        action: HitAction::ScrollToBottom,
                    });
                }
            }
        }

        // Top Bar (Tern-inspired dark tab strip)
        self.layout_top_bar(sw, sh, scale, &mut ov_rects, &mut ov_texts);

        // Settings dialog (modal overlay: keep top-bar hitboxes, drop viewport ones)
        if self.settings_open {
            self.hitboxes.retain(|h| h.rect.y < top_bar_h);
            self.layout_settings(sw, sh, scale, &mut ov_rects, &mut ov_texts);
        } else {
            self.settings_content_scissor = None;
        }

        // Bottom-center toast notification (matching screenshot)
        if let Some(toast) = &self.toast {
            let metrics = &self.font_atlas.metrics;
            let face = &self.face;
            let t_font = 12.0 * scale;
            let t_cw = SDFTextRenderer::char_advance(metrics, t_font);
            let t_w = SDFTextRenderer::text_width(&toast.message, t_cw);
            let pill_w = t_w + 38.0 * scale;
            let pill_h = 30.0 * scale;
            let px = (sw - pill_w) * 0.5;
            let py = sh - pill_h - 18.0 * scale;

            push_rounded_rect(
                &mut ov_rects,
                sw,
                sh,
                px,
                py,
                pill_w,
                pill_h,
                pill_h * 0.5,
                1.0 * scale,
                Theme::BG_TOAST,
                Theme::BORDER_TOAST,
            );
            // Info dot on left
            let dot_sz = 12.0 * scale;
            push_rounded_rect(
                &mut ov_rects,
                sw,
                sh,
                px + 12.0 * scale,
                py + (pill_h - dot_sz) * 0.5,
                dot_sz,
                dot_sz,
                dot_sz * 0.5,
                1.2 * scale,
                Theme::ACCENT_CYAN.with_alpha(30),
                Theme::ACCENT_CYAN,
            );
            SDFTextRenderer::layout_text_styled(
                metrics,
                face,
                &toast.message,
                px + 30.0 * scale,
                py + (pill_h - t_font * 1.25) * 0.5,
                t_cw,
                t_font * 1.25,
                t_font,
                sw,
                sh,
                Theme::FG_BRIGHT.to_linear_f32(),
                0.0,
                false,
                &mut ov_texts,
            );
        }

        self.viewport_rect_renderer
            .prepare(&self.device, &self.queue, &vp_rects);
        self.viewport_text_renderer
            .prepare(&self.device, &self.queue, &vp_texts);
        self.overlay_rect_renderer
            .prepare(&self.device, &self.queue, &ov_rects);
        self.overlay_text_renderer
            .prepare(&self.device, &self.queue, &ov_texts);

        let frame = match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(f) | CurrentSurfaceTexture::Suboptimal(f) => f,
            CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.surface_config);
                return;
            }
            _ => return,
        };
        let view = frame.texture.create_view(&TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("terminal-encoder"),
            });

        let scene_view = if self.config.bloom.enabled {
            self.main_scene_view.as_ref().unwrap()
        } else {
            &view
        };

        let bg = Theme::BG_WINDOW.to_linear_f32();
        let bg_alpha = if self.config.transparency.enabled {
            self.config.transparency.opacity as f64
        } else {
            1.0
        };
        let clear_color = wgpu::Color {
            r: bg[0] as f64,
            g: bg[1] as f64,
            b: bg[2] as f64,
            a: bg_alpha,
        };

        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("terminal-pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            // Viewport pass clipped below top bar
            let top_y_u32 = (top_bar_h.floor() as u32).min(self.surface_config.height);
            let vp_h_u32 = self.surface_config.height.saturating_sub(top_y_u32);
            if vp_h_u32 > 0 && self.surface_config.width > 0 {
                pass.set_scissor_rect(0, top_y_u32, self.surface_config.width, vp_h_u32);
                self.viewport_rect_renderer.render(&mut pass);
                self.viewport_text_renderer
                    .render(&self.font_atlas, &mut pass);
                if let Some(tab) = self.tabs.get(self.active_tab) {
                    for image in &tab.images {
                        image.render(&mut pass);
                    }
                }
            }

            // Full-window overlay pass (top bar, toast, floating scroll button)
            if self.surface_config.width > 0 && self.surface_config.height > 0 {
                pass.set_scissor_rect(0, 0, self.surface_config.width, self.surface_config.height);
                self.overlay_rect_renderer.render(&mut pass);
                self.overlay_text_renderer
                    .render(&self.font_atlas, &mut pass);
            }

            // Settings dialog content, scissored to the dialog's content pane
            if let Some((sx, sy, scw, sch)) = self.settings_content_scissor {
                let w = scw.min(self.surface_config.width.saturating_sub(sx));
                let h = sch.min(self.surface_config.height.saturating_sub(sy));
                if w > 0 && h > 0 {
                    pass.set_scissor_rect(sx, sy, w, h);
                    self.settings_rect_renderer.render(&mut pass);
                    self.settings_text_renderer
                        .render(&self.font_atlas, &mut pass);
                }
            }
        }

        if self.config.bloom.enabled {
            self.bloom_renderer.render(
                &self.device,
                &self.queue,
                &mut encoder,
                self.main_scene_view.as_ref().unwrap(),
                &view,
                self.surface_config.width,
                self.surface_config.height,
                &self.config.bloom,
                if self.config.transparency.enabled {
                    self.config.transparency.opacity
                } else {
                    1.0
                },
            );
        }

        self.queue.submit(Some(encoder.finish()));
        frame.present();

        let cursor_animating = self
            .tabs
            .get_mut(self.active_tab)
            .is_some_and(|t| t.cursor.update());
        if cursor_animating || self.toast.is_some() {
            self.window.request_redraw();
        }
    }

    fn layout_top_bar(
        &mut self,
        sw: f32,
        sh: f32,
        scale: f32,
        rects: &mut Vec<UiRectVertex>,
        texts: &mut Vec<TextVertex>,
    ) {
        let bar_h = TOP_BAR_HEIGHT_LOGICAL * scale;
        let metrics = &self.font_atlas.metrics;
        let face = &self.face;

        // Top bar background + subtle bottom border
        push_rect(rects, sw, sh, 0.0, 0.0, sw, bar_h, Theme::BG_TOPBAR);
        push_rect(
            rects,
            sw,
            sh,
            0.0,
            bar_h - 1.0 * scale,
            sw,
            1.0 * scale,
            Theme::BORDER_SUBTLE,
        );

        // Brand badge on far left
        let badge_sz = 20.0 * scale;
        let badge_x = 12.0 * scale;
        let badge_y = (bar_h - badge_sz) * 0.5;
        push_rounded_rect(
            rects,
            sw,
            sh,
            badge_x,
            badge_y,
            badge_sz,
            badge_sz,
            badge_sz * 0.5,
            1.0 * scale,
            Theme::ACCENT_CYAN.with_alpha(30),
            Theme::ACCENT_CYAN.with_alpha(150),
        );
        draw_icon_terminal(
            rects,
            sw,
            sh,
            badge_x + badge_sz * 0.5,
            badge_y + badge_sz * 0.5,
            11.0 * scale,
            Theme::ACCENT_CYAN_BRIGHT,
        );

        let tab_font = 12.0 * scale;
        let tab_cw = SDFTextRenderer::char_advance(metrics, tab_font);
        let tab_h = 26.0 * scale;
        let tab_y = (bar_h - tab_h) * 0.5;
        let mut cur_x = badge_x + badge_sz + 12.0 * scale;

        // Right-side controls first so we know max tab strip width
        let ctrl_font = 11.5 * scale;
        let ctrl_cw = SDFTextRenderer::char_advance(metrics, ctrl_font);
        let ctrl_h = 24.0 * scale;
        let ctrl_y = (bar_h - ctrl_h) * 0.5;
        let mut right_x = sw - 12.0 * scale;

        // Settings gear button (opens the settings dialog)
        let gear_sz = 26.0 * scale;
        let gear_y = (bar_h - gear_sz) * 0.5;
        right_x -= gear_sz;
        let gear_active = self.settings_open;
        push_rounded_rect(
            rects,
            sw,
            sh,
            right_x,
            gear_y,
            gear_sz,
            gear_sz,
            gear_sz * 0.5,
            1.0 * scale,
            if gear_active {
                Theme::BG_PILL_ACTIVE
            } else {
                Theme::BG_PILL
            },
            Theme::BORDER_PILL,
        );
        draw_icon_gear(
            rects,
            sw,
            sh,
            right_x + gear_sz * 0.5,
            gear_y + gear_sz * 0.5,
            14.0 * scale,
            if gear_active {
                Theme::FG_BRIGHT
            } else {
                Theme::FG_MUTED
            },
        );
        self.hitboxes.push(UiHitbox {
            rect: Rect::new(right_x, gear_y, gear_sz, gear_sz),
            action: HitAction::ToggleSettings,
        });

        right_x -= 8.0 * scale;

        // Clear button
        let clear_label = "Clear";
        let clear_w = SDFTextRenderer::text_width(clear_label, ctrl_cw) + 18.0 * scale;
        right_x -= clear_w;
        push_rounded_rect(
            rects,
            sw,
            sh,
            right_x,
            ctrl_y,
            clear_w,
            ctrl_h,
            6.0 * scale,
            1.0 * scale,
            Theme::BG_PILL,
            Theme::BORDER_PILL,
        );
        SDFTextRenderer::layout_text_styled(
            metrics,
            face,
            clear_label,
            right_x + 9.0 * scale,
            ctrl_y + (ctrl_h - ctrl_font * 1.25) * 0.5,
            ctrl_cw,
            ctrl_font * 1.25,
            ctrl_font,
            sw,
            sh,
            Theme::FG_MUTED.to_linear_f32(),
            0.0,
            false,
            texts,
        );
        self.hitboxes.push(UiHitbox {
            rect: Rect::new(right_x, ctrl_y, clear_w, ctrl_h),
            action: HitAction::ClearActiveTab,
        });

        // Tabs on left up to `right_x - 38*scale`
        let max_tabs_x = (right_x - 36.0 * scale).max(cur_x);
        for idx in 0..self.tabs.len() {
            let is_active = idx == self.active_tab;
            let raw_title = &self.tabs[idx].title;
            let title: String = if raw_title.chars().count() > 16 {
                let mut s: String = raw_title.chars().take(15).collect();
                s.push('…');
                s
            } else {
                raw_title.clone()
            };
            let label_w = SDFTextRenderer::text_width(&title, tab_cw);
            let show_close = is_active || self.tabs.len() > 1;
            let tab_w = 26.0 * scale
                + label_w
                + if show_close {
                    24.0 * scale
                } else {
                    12.0 * scale
                };
            if cur_x + tab_w > max_tabs_x {
                break;
            }

            let tab_rect = Rect::new(cur_x, tab_y, tab_w, tab_h);
            push_rounded_rect(
                rects,
                sw,
                sh,
                cur_x,
                tab_y,
                tab_w,
                tab_h,
                7.0 * scale,
                if is_active { 1.0 * scale } else { 0.0 },
                if is_active {
                    Theme::BG_TAB_ACTIVE
                } else {
                    Rgba::TRANSPARENT
                },
                if is_active {
                    Theme::BORDER_TAB_ACTIVE
                } else {
                    Rgba::TRANSPARENT
                },
            );
            draw_icon_terminal(
                rects,
                sw,
                sh,
                cur_x + 13.0 * scale,
                tab_y + tab_h * 0.5,
                10.0 * scale,
                if is_active {
                    Theme::ACCENT_CYAN
                } else {
                    Theme::FG_MUTED
                },
            );
            SDFTextRenderer::layout_text_styled(
                metrics,
                face,
                &title,
                cur_x + 23.0 * scale,
                tab_y + (tab_h - tab_font * 1.25) * 0.5,
                tab_cw,
                tab_font * 1.25,
                tab_font,
                sw,
                sh,
                if is_active {
                    Theme::FG_BRIGHT.to_linear_f32()
                } else {
                    Theme::FG_MUTED.to_linear_f32()
                },
                if is_active { 0.5 } else { 0.0 },
                false,
                texts,
            );

            self.hitboxes.push(UiHitbox {
                rect: tab_rect,
                action: HitAction::SwitchTab(idx),
            });

            if show_close {
                let close_sz = 14.0 * scale;
                let close_x = cur_x + tab_w - close_sz - 6.0 * scale;
                let close_y = tab_y + (tab_h - close_sz) * 0.5;
                draw_icon_close(
                    rects,
                    sw,
                    sh,
                    close_x + close_sz * 0.5,
                    close_y + close_sz * 0.5,
                    7.5 * scale,
                    if is_active {
                        Theme::FG_MUTED
                    } else {
                        Theme::FG_DIM
                    },
                );
                self.hitboxes.push(UiHitbox {
                    rect: Rect::new(close_x, close_y, close_sz, close_sz),
                    action: HitAction::CloseTab(idx),
                });
            }

            cur_x += tab_w + 6.0 * scale;
        }

        // `+` New Tab button
        let plus_sz = 24.0 * scale;
        if cur_x + plus_sz <= right_x - 8.0 * scale {
            let plus_y = (bar_h - plus_sz) * 0.5;
            push_rounded_rect(
                rects,
                sw,
                sh,
                cur_x,
                plus_y,
                plus_sz,
                plus_sz,
                6.0 * scale,
                0.0,
                Theme::BG_TAB_HOVER,
                Rgba::TRANSPARENT,
            );
            draw_icon_plus(
                rects,
                sw,
                sh,
                cur_x + plus_sz * 0.5,
                plus_y + plus_sz * 0.5,
                10.0 * scale,
                Theme::FG_MUTED,
            );
            self.hitboxes.push(UiHitbox {
                rect: Rect::new(cur_x, plus_y, plus_sz, plus_sz),
                action: HitAction::NewTab,
            });
        }
    }

    fn layout_settings(
        &mut self,
        sw: f32,
        sh: f32,
        scale: f32,
        rects: &mut Vec<UiRectVertex>,
        texts: &mut Vec<TextVertex>,
    ) {
        let metrics = &self.font_atlas.metrics;
        let face = &self.face;
        let bar_h = TOP_BAR_HEIGHT_LOGICAL * scale;

        // Dim scrim behind the dialog
        push_rect(rects, sw, sh, 0.0, 0.0, sw, sh, Rgba::rgba(0, 0, 0, 110));

        // Dialog frame
        let w = (SETTINGS_WIDTH_LOGICAL * scale)
            .min(sw - 32.0 * scale)
            .max(320.0 * scale);
        let h = (SETTINGS_HEIGHT_LOGICAL * scale)
            .min(sh - bar_h - 24.0 * scale)
            .max(240.0 * scale);
        let dx = (sw - w) * 0.5;
        let dy = bar_h + (sh - bar_h - h) * 0.5;
        push_rounded_rect(
            rects,
            sw,
            sh,
            dx,
            dy,
            w,
            h,
            10.0 * scale,
            1.0 * scale,
            Theme::BG_WINDOW,
            Theme::BORDER_TAB_ACTIVE,
        );
        self.settings_dialog_rect = Rect::new(dx, dy, w, h);

        let sidebar_w = SETTINGS_SIDEBAR_W_LOGICAL * scale;

        // Sidebar header: accent badge + title
        let badge_sz = 24.0 * scale;
        let badge_x = dx + 16.0 * scale;
        let badge_y = dy + 14.0 * scale;
        push_rounded_rect(
            rects,
            sw,
            sh,
            badge_x,
            badge_y,
            badge_sz,
            badge_sz,
            badge_sz * 0.5,
            1.0 * scale,
            Theme::ACCENT_CYAN.with_alpha(30),
            Theme::ACCENT_CYAN.with_alpha(150),
        );
        draw_icon_gear(
            rects,
            sw,
            sh,
            badge_x + badge_sz * 0.5,
            badge_y + badge_sz * 0.5,
            13.0 * scale,
            Theme::ACCENT_CYAN_BRIGHT,
        );
        let head_font = 13.0 * scale;
        let head_cw = SDFTextRenderer::char_advance(metrics, head_font);
        SDFTextRenderer::layout_text_styled(
            metrics,
            face,
            "Settings",
            badge_x + badge_sz + 9.0 * scale,
            badge_y + (badge_sz - head_font * 1.25) * 0.5,
            head_cw,
            head_font * 1.25,
            head_font,
            sw,
            sh,
            Theme::FG_BRIGHT.to_linear_f32(),
            0.5,
            false,
            texts,
        );

        // Search box
        let search_x = dx + 16.0 * scale;
        let search_y = dy + 52.0 * scale;
        let search_w = sidebar_w - 32.0 * scale;
        let search_h = 28.0 * scale;
        push_rounded_rect(
            rects,
            sw,
            sh,
            search_x,
            search_y,
            search_w,
            search_h,
            search_h * 0.5,
            1.0 * scale,
            Theme::BG_PILL,
            Theme::BORDER_PILL,
        );
        draw_icon_search(
            rects,
            sw,
            sh,
            search_x + 14.0 * scale,
            search_y + search_h * 0.5,
            11.0 * scale,
            Theme::FG_MUTED,
        );
        let s_font = 11.5 * scale;
        let s_cw = SDFTextRenderer::char_advance(metrics, s_font);
        let query = self.settings_search.trim().to_lowercase();
        let (label_src, label_color) = if query.is_empty() {
            ("Search settings", Theme::FG_DIM)
        } else {
            (self.settings_search.as_str(), Theme::FG_BRIGHT)
        };
        let max_label_chars = (((search_w - 30.0 * scale) / s_cw).floor() as usize).max(1);
        let label = if label_src.chars().count() > max_label_chars {
            let mut s: String = label_src.chars().take(max_label_chars - 1).collect();
            s.push('…');
            s
        } else {
            label_src.to_string()
        };
        SDFTextRenderer::layout_text_styled(
            metrics,
            face,
            &label,
            search_x + 24.0 * scale,
            search_y + (search_h - s_font * 1.25) * 0.5,
            s_cw,
            s_font * 1.25,
            s_font,
            sw,
            sh,
            label_color.to_linear_f32(),
            0.0,
            false,
            texts,
        );

        // Category list
        let group_font = 10.5 * scale;
        let mut cy = search_y + search_h + 16.0 * scale;
        SDFTextRenderer::layout_text_styled(
            metrics,
            face,
            "App",
            dx + 20.0 * scale,
            cy,
            SDFTextRenderer::char_advance(metrics, group_font),
            group_font * 1.25,
            group_font,
            sw,
            sh,
            Theme::FG_DIM.to_linear_f32(),
            0.0,
            false,
            texts,
        );
        cy += 22.0 * scale;

        let cat_font = 12.0 * scale;
        let cat_cw = SDFTextRenderer::char_advance(metrics, cat_font);
        let item_h = 28.0 * scale;
        let item_x = dx + 12.0 * scale;
        let item_w = sidebar_w - 24.0 * scale;
        for cat in SettingsCategory::ALL {
            let is_sel = cat == self.settings_category && query.is_empty();
            if is_sel {
                push_rounded_rect(
                    rects,
                    sw,
                    sh,
                    item_x,
                    cy,
                    item_w,
                    item_h,
                    7.0 * scale,
                    0.0,
                    Theme::BG_PILL_ACTIVE,
                    Rgba::TRANSPARENT,
                );
            }
            let icon_color = if is_sel {
                Theme::FG_BRIGHT
            } else {
                Theme::FG_MUTED
            };
            match cat {
                SettingsCategory::General => draw_icon_gear(
                    rects,
                    sw,
                    sh,
                    item_x + 15.0 * scale,
                    cy + item_h * 0.5,
                    11.0 * scale,
                    icon_color,
                ),
                SettingsCategory::Appearance => draw_icon_sparkle(
                    rects,
                    sw,
                    sh,
                    item_x + 15.0 * scale,
                    cy + item_h * 0.5,
                    11.0 * scale,
                    icon_color,
                ),
                SettingsCategory::Terminal => draw_icon_terminal(
                    rects,
                    sw,
                    sh,
                    item_x + 15.0 * scale,
                    cy + item_h * 0.5,
                    11.0 * scale,
                    icon_color,
                ),
            }
            SDFTextRenderer::layout_text_styled(
                metrics,
                face,
                cat.title(),
                item_x + 30.0 * scale,
                cy + (item_h - cat_font * 1.25) * 0.5,
                cat_cw,
                cat_font * 1.25,
                cat_font,
                sw,
                sh,
                if is_sel {
                    Theme::FG_BRIGHT.to_linear_f32()
                } else {
                    Theme::FG_MUTED.to_linear_f32()
                },
                if is_sel { 0.4 } else { 0.0 },
                false,
                texts,
            );
            self.hitboxes.push(UiHitbox {
                rect: Rect::new(item_x, cy, item_w, item_h),
                action: HitAction::SelectSettingsCategory(cat),
            });
            cy += item_h + 4.0 * scale;
        }

        // Version footer
        let ver = format!("v{}", env!("CARGO_PKG_VERSION"));
        let ver_font = 10.0 * scale;
        SDFTextRenderer::layout_text_styled(
            metrics,
            face,
            &ver,
            dx + 16.0 * scale,
            dy + h - 24.0 * scale,
            SDFTextRenderer::char_advance(metrics, ver_font),
            ver_font * 1.25,
            ver_font,
            sw,
            sh,
            Theme::FG_DIM.to_linear_f32(),
            0.0,
            false,
            texts,
        );

        // Sidebar divider
        push_rect(
            rects,
            sw,
            sh,
            dx + sidebar_w,
            dy,
            1.0 * scale,
            h,
            Theme::BORDER_SUBTLE,
        );

        // Content header + close button
        let content_x = dx + sidebar_w + 22.0 * scale;
        let content_w = dx + w - 22.0 * scale - content_x;
        let pane_title_font = 16.0 * scale;
        let pane_title_cw = SDFTextRenderer::char_advance(metrics, pane_title_font);
        let heading = if query.is_empty() {
            self.settings_category.title()
        } else {
            "Search"
        };
        SDFTextRenderer::layout_text_styled(
            metrics,
            face,
            heading,
            content_x,
            dy + 18.0 * scale,
            pane_title_cw,
            pane_title_font * 1.25,
            pane_title_font,
            sw,
            sh,
            Theme::FG_BRIGHT.to_linear_f32(),
            0.5,
            false,
            texts,
        );

        let close_sz = 26.0 * scale;
        let close_x = dx + w - close_sz - 14.0 * scale;
        let close_y = dy + 14.0 * scale;
        draw_icon_close(
            rects,
            sw,
            sh,
            close_x + close_sz * 0.5,
            close_y + close_sz * 0.5,
            10.0 * scale,
            Theme::FG_MUTED,
        );
        self.hitboxes.push(UiHitbox {
            rect: Rect::new(close_x, close_y, close_sz, close_sz),
            action: HitAction::CloseSettings,
        });

        // Content pane (rows render into a scissored pass so scrolling clips cleanly)
        let pane_x = content_x;
        let pane_y = dy + 52.0 * scale;
        let pane_w = content_w;
        let pane_h = (dy + h - 16.0 * scale - pane_y).max(1.0);
        self.settings_viewport_h = pane_h;
        let pane = Rect::new(pane_x, pane_y, pane_w, pane_h);

        let sx = (pane_x.floor() as u32).min(self.surface_config.width);
        let sy = (pane_y.floor() as u32).min(self.surface_config.height);
        let scw = (pane_w.ceil() as u32).min(self.surface_config.width - sx);
        let sch = (pane_h.ceil() as u32).min(self.surface_config.height - sy);
        self.settings_content_scissor = if scw > 0 && sch > 0 {
            Some((sx, sy, scw, sch))
        } else {
            None
        };

        // Rows
        let row_h = SETTINGS_ROW_H_LOGICAL * scale;
        let row_title_font = 12.5 * scale;
        let row_title_cw = SDFTextRenderer::char_advance(metrics, row_title_font);
        let desc_font = 10.5 * scale;
        let desc_cw = SDFTextRenderer::char_advance(metrics, desc_font);
        let pad_x = 14.0 * scale;
        let ctrl_reserve = 190.0 * scale;

        let cats: &[SettingsCategory] = if query.is_empty() {
            &[self.settings_category]
        } else {
            &SettingsCategory::ALL
        };

        let mut y = pane_y - self.settings_scroll;
        for &cat in cats {
            let specs = category_rows(cat);
            let mut i = 0;
            while i < specs.len() {
                let section = specs[i].section;
                let mut j = i;
                while j < specs.len() && specs[j].section == section {
                    j += 1;
                }
                let group = &specs[i..j];
                i = j;
                let rows: Vec<&SettingsRowSpec> = group
                    .iter()
                    .filter(|s| {
                        query.is_empty()
                            || s.title.to_lowercase().contains(&query)
                            || s.desc.to_lowercase().contains(&query)
                    })
                    .collect();
                if rows.is_empty() {
                    continue;
                }

                SDFTextRenderer::layout_text_styled(
                    metrics,
                    face,
                    section,
                    pane_x,
                    y,
                    row_title_cw,
                    row_title_font * 1.25,
                    row_title_font,
                    sw,
                    sh,
                    Theme::FG_BRIGHT.to_linear_f32(),
                    0.5,
                    false,
                    texts,
                );
                y += 24.0 * scale;

                let card_h = rows.len() as f32 * row_h;
                push_rounded_rect(
                    rects,
                    sw,
                    sh,
                    pane_x,
                    y,
                    pane_w,
                    card_h,
                    8.0 * scale,
                    1.0 * scale,
                    Theme::BG_TAB_HOVER,
                    Theme::BORDER_SUBTLE,
                );

                for (ri, spec) in rows.iter().enumerate() {
                    let ry = y + ri as f32 * row_h;
                    if ri > 0 {
                        push_rect(
                            rects,
                            sw,
                            sh,
                            pane_x + 12.0 * scale,
                            ry,
                            pane_w - 24.0 * scale,
                            1.0 * scale,
                            Theme::BORDER_SUBTLE,
                        );
                    }
                    SDFTextRenderer::layout_text_styled(
                        metrics,
                        face,
                        spec.title,
                        pane_x + pad_x,
                        ry + 10.0 * scale,
                        row_title_cw,
                        row_title_font * 1.25,
                        row_title_font,
                        sw,
                        sh,
                        Theme::FG_PRIMARY.to_linear_f32(),
                        0.0,
                        false,
                        texts,
                    );
                    let desc =
                        truncate_to_width(spec.desc, pane_w - pad_x * 2.0 - ctrl_reserve, desc_cw);
                    SDFTextRenderer::layout_text_styled(
                        metrics,
                        face,
                        &desc,
                        pane_x + pad_x,
                        ry + 29.0 * scale,
                        desc_cw,
                        desc_font * 1.25,
                        desc_font,
                        sw,
                        sh,
                        Theme::FG_MUTED.to_linear_f32(),
                        0.0,
                        false,
                        texts,
                    );
                    render_settings_control(
                        rects,
                        texts,
                        metrics,
                        face,
                        &mut self.hitboxes,
                        spec.row,
                        pane_x + pane_w - pad_x,
                        ry + row_h * 0.5,
                        scale,
                        sw,
                        sh,
                        pane,
                        self.config.markdown.auto_preview,
                        self.config.bloom.enabled,
                        self.config.bloom.intensity,
                        self.config.transparency.enabled,
                        self.config.transparency.opacity,
                        self.font_scale,
                    );
                }
                y += card_h + 16.0 * scale;
            }
            if !query.is_empty() {
                y += 4.0 * scale;
            }
        }

        self.settings_content_h = ((y + self.settings_scroll) - pane_y).max(0.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_settings_control(
    rects: &mut Vec<UiRectVertex>,
    texts: &mut Vec<TextVertex>,
    metrics: &crate::text::FontMetrics,
    face: &ttf_parser::Face,
    hitboxes: &mut Vec<UiHitbox>,
    row: SettingsRow,
    right_x: f32,
    center_y: f32,
    scale: f32,
    sw: f32,
    sh: f32,
    pane: Rect,
    auto_markdown: bool,
    bloom_enabled: bool,
    bloom_intensity: f32,
    transparency_enabled: bool,
    transparency_opacity: f32,
    font_scale: f32,
) {
    match row {
        SettingsRow::MarkdownAutoPreview => {
            let r = push_toggle(rects, sw, sh, right_x, center_y, scale, auto_markdown);
            if let Some(r) = intersect_rect(r, pane) {
                hitboxes.push(UiHitbox {
                    rect: r,
                    action: HitAction::SettingsToggle(SettingsRow::MarkdownAutoPreview),
                });
            }
        }
        SettingsRow::Bloom => {
            let r = push_toggle(rects, sw, sh, right_x, center_y, scale, bloom_enabled);
            if let Some(r) = intersect_rect(r, pane) {
                hitboxes.push(UiHitbox {
                    rect: r,
                    action: HitAction::SettingsToggle(SettingsRow::Bloom),
                });
            }
        }
        SettingsRow::Transparency => {
            let r = push_toggle(
                rects,
                sw,
                sh,
                right_x,
                center_y,
                scale,
                transparency_enabled,
            );
            if let Some(r) = intersect_rect(r, pane) {
                hitboxes.push(UiHitbox {
                    rect: r,
                    action: HitAction::SettingsToggle(SettingsRow::Transparency),
                });
            }
        }
        SettingsRow::BloomIntensity(_) => {
            let active = nearest_index(&BLOOM_LEVELS, bloom_intensity);
            let segs = push_segmented(
                rects,
                texts,
                metrics,
                face,
                sw,
                sh,
                right_x,
                center_y,
                scale,
                &BLOOM_LEVEL_LABELS,
                active,
            );
            for (i, seg) in segs.into_iter().enumerate() {
                if let Some(r) = intersect_rect(seg, pane) {
                    hitboxes.push(UiHitbox {
                        rect: r,
                        action: HitAction::SetBloomIntensity(i as u8),
                    });
                }
            }
        }
        SettingsRow::TransparencyOpacity(_) => {
            let labels: Vec<String> = TRANSPARENCY_LEVELS
                .iter()
                .map(|v| format!("{}%", (*v * 100.0).round() as i32))
                .collect();
            let label_refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
            let active = nearest_index(&TRANSPARENCY_LEVELS, transparency_opacity);
            let segs = push_segmented(
                rects,
                texts,
                metrics,
                face,
                sw,
                sh,
                right_x,
                center_y,
                scale,
                &label_refs,
                active,
            );
            for (i, seg) in segs.into_iter().enumerate() {
                if let Some(r) = intersect_rect(seg, pane) {
                    hitboxes.push(UiHitbox {
                        rect: r,
                        action: HitAction::SetTransparencyOpacity(i as u8),
                    });
                }
            }
        }
        SettingsRow::Zoom => {
            let font = 12.0 * scale;
            let cw = SDFTextRenderer::char_advance(metrics, font);
            let btn = 26.0 * scale;
            let pct_w = 56.0 * scale;
            let gap = 5.0 * scale;
            let total = btn + gap + pct_w + gap + btn;
            let x0 = right_x - total;
            let y0 = center_y - btn * 0.5;

            push_rounded_rect(
                rects,
                sw,
                sh,
                x0,
                y0,
                btn,
                btn,
                6.0 * scale,
                1.0 * scale,
                Theme::BG_PILL,
                Theme::BORDER_PILL,
            );
            SDFTextRenderer::layout_text_styled(
                metrics,
                face,
                "-",
                x0 + btn * 0.5 - cw * 0.5,
                y0 + (btn - font * 1.25) * 0.5,
                cw,
                font * 1.25,
                font,
                sw,
                sh,
                Theme::FG_BRIGHT.to_linear_f32(),
                0.0,
                false,
                texts,
            );

            let pct_x = x0 + btn + gap;
            let pct = format!("{}%", (font_scale * 100.0).round() as i64);
            let pct_text_w = SDFTextRenderer::text_width(&pct, cw);
            push_rounded_rect(
                rects,
                sw,
                sh,
                pct_x,
                y0,
                pct_w,
                btn,
                6.0 * scale,
                1.0 * scale,
                Theme::BG_PILL_ACTIVE,
                Theme::BORDER_PILL,
            );
            SDFTextRenderer::layout_text_styled(
                metrics,
                face,
                &pct,
                pct_x + (pct_w - pct_text_w) * 0.5,
                y0 + (btn - font * 1.25) * 0.5,
                cw,
                font * 1.25,
                font,
                sw,
                sh,
                Theme::FG_BRIGHT.to_linear_f32(),
                0.4,
                false,
                texts,
            );

            let plus_x = pct_x + pct_w + gap;
            push_rounded_rect(
                rects,
                sw,
                sh,
                plus_x,
                y0,
                btn,
                btn,
                6.0 * scale,
                1.0 * scale,
                Theme::BG_PILL,
                Theme::BORDER_PILL,
            );
            SDFTextRenderer::layout_text_styled(
                metrics,
                face,
                "+",
                plus_x + btn * 0.5 - cw * 0.5,
                y0 + (btn - font * 1.25) * 0.5,
                cw,
                font * 1.25,
                font,
                sw,
                sh,
                Theme::FG_BRIGHT.to_linear_f32(),
                0.0,
                false,
                texts,
            );

            if let Some(r) = intersect_rect(Rect::new(x0, y0, btn, btn), pane) {
                hitboxes.push(UiHitbox {
                    rect: r,
                    action: HitAction::SettingsZoomStep(-1),
                });
            }
            if let Some(r) = intersect_rect(Rect::new(pct_x, y0, pct_w, btn), pane) {
                hitboxes.push(UiHitbox {
                    rect: r,
                    action: HitAction::SettingsZoomReset,
                });
            }
            if let Some(r) = intersect_rect(Rect::new(plus_x, y0, btn, btn), pane) {
                hitboxes.push(UiHitbox {
                    rect: r,
                    action: HitAction::SettingsZoomStep(1),
                });
            }
        }
    }
}

fn truncate_to_width(text: &str, max_w: f32, char_w: f32) -> String {
    if char_w <= 0.0 {
        return text.to_string();
    }
    let max_chars = ((max_w / char_w).floor() as usize).max(0);
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars <= 1 {
        return String::new();
    }
    let mut s: String = text.chars().take(max_chars - 1).collect();
    s.push('…');
    s
}

fn nearest_index(levels: &[f32], value: f32) -> usize {
    let mut best = 0;
    let mut best_dist = f32::INFINITY;
    for (i, &level) in levels.iter().enumerate() {
        let d = (level - value).abs();
        if d < best_dist {
            best_dist = d;
            best = i;
        }
    }
    best
}

fn intersect_rect(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.w).min(b.x + b.w);
    let bottom = (a.y + a.h).min(b.y + b.h);
    if right > x && bottom > y {
        Some(Rect::new(x, y, right - x, bottom - y))
    } else {
        None
    }
}

fn push_toggle(
    rects: &mut Vec<UiRectVertex>,
    sw: f32,
    sh: f32,
    right_x: f32,
    center_y: f32,
    scale: f32,
    on: bool,
) -> Rect {
    let tw = 34.0 * scale;
    let th = 19.0 * scale;
    let x = right_x - tw;
    let y = center_y - th * 0.5;
    push_rounded_rect(
        rects,
        sw,
        sh,
        x,
        y,
        tw,
        th,
        th * 0.5,
        if on { 0.0 } else { 1.0 * scale },
        if on {
            Theme::ACCENT_CYAN
        } else {
            Theme::BG_PILL_ACTIVE
        },
        if on {
            Rgba::TRANSPARENT
        } else {
            Theme::BORDER_PILL
        },
    );
    let d = 13.0 * scale;
    let kx = if on {
        x + tw - d - 3.0 * scale
    } else {
        x + 3.0 * scale
    };
    let ky = y + (th - d) * 0.5;
    push_rounded_rect(
        rects,
        sw,
        sh,
        kx,
        ky,
        d,
        d,
        d * 0.5,
        0.0,
        Rgba::WHITE,
        Rgba::TRANSPARENT,
    );
    Rect::new(x, y, tw, th)
}

#[allow(clippy::too_many_arguments)]
fn push_segmented(
    rects: &mut Vec<UiRectVertex>,
    texts: &mut Vec<TextVertex>,
    metrics: &crate::text::FontMetrics,
    face: &ttf_parser::Face,
    sw: f32,
    sh: f32,
    right_x: f32,
    center_y: f32,
    scale: f32,
    labels: &[&str],
    active: usize,
) -> Vec<Rect> {
    let seg_h = 24.0 * scale;
    let font = 11.0 * scale;
    let cw = SDFTextRenderer::char_advance(metrics, font);
    let widths: Vec<f32> = labels
        .iter()
        .map(|l| SDFTextRenderer::text_width(l, cw) + 14.0 * scale)
        .collect();
    let total: f32 =
        widths.iter().sum::<f32>() + 4.0 * scale * (labels.len().saturating_sub(1) as f32);
    let x0 = right_x - total;
    let y0 = center_y - seg_h * 0.5;
    push_rounded_rect(
        rects,
        sw,
        sh,
        x0,
        y0,
        total,
        seg_h,
        7.0 * scale,
        1.0 * scale,
        Theme::BG_PILL,
        Theme::BORDER_PILL,
    );
    let mut segs = Vec::with_capacity(labels.len());
    let mut x = x0 + 2.0 * scale;
    for (i, seg_label) in labels.iter().enumerate() {
        let w = widths[i];
        let is_active = i == active;
        if is_active {
            push_rounded_rect(
                rects,
                sw,
                sh,
                x,
                y0 + 2.0 * scale,
                w,
                seg_h - 4.0 * scale,
                5.5 * scale,
                0.0,
                Theme::BG_PILL_ACTIVE,
                Rgba::TRANSPARENT,
            );
        }
        let text_w = SDFTextRenderer::text_width(seg_label, cw);
        SDFTextRenderer::layout_text_styled(
            metrics,
            face,
            seg_label,
            x + (w - text_w) * 0.5,
            y0 + (seg_h - font * 1.25) * 0.5,
            cw,
            font * 1.25,
            font,
            sw,
            sh,
            if is_active {
                Theme::FG_BRIGHT.to_linear_f32()
            } else {
                Theme::FG_MUTED.to_linear_f32()
            },
            if is_active { 0.4 } else { 0.0 },
            false,
            texts,
        );
        segs.push(Rect::new(x, y0, w, seg_h));
        x += w + 4.0 * scale;
    }
    segs
}

fn measure_block_body(
    block: &TerminalBlock,
    content_w: f32,
    font_size: f32,
    cell_height: f32,
    scale: f32,
    sw: f32,
    sh: f32,
    metrics: &crate::text::FontMetrics,
    face: &ttf_parser::Face,
) -> f32 {
    if let Some(md) = &block.markdown
        && block.view_mode == BlockViewMode::Native
    {
        let mut dummy_r = Vec::new();
        let mut dummy_t = Vec::new();
        return layout_markdown(
            md,
            0.0,
            0.0,
            content_w,
            font_size,
            scale,
            sw,
            sh,
            metrics,
            face,
            &mut dummy_r,
            &mut dummy_t,
            false,
        );
    }

    if block.raw_lines.is_empty() {
        0.0
    } else {
        block.raw_lines.len() as f32 * cell_height
    }
}

fn render_block(
    block: &TerminalBlock,
    x: f32,
    y: f32,
    content_w: f32,
    font_size: f32,
    cell_width: f32,
    cell_height: f32,
    scale: f32,
    sw: f32,
    sh: f32,
    metrics: &crate::text::FontMetrics,
    face: &ttf_parser::Face,
    rects: &mut Vec<UiRectVertex>,
    texts: &mut Vec<TextVertex>,
    hitboxes: &mut Vec<UiHitbox>,
) {
    // 1. Command Header Row (`dir branch > command` + right-aligned pill toolbar)
    let dir_label = short_dir_name(&block.cwd);
    let mut hx = x;
    SDFTextRenderer::layout_text_styled(
        metrics,
        face,
        &dir_label,
        hx,
        y,
        cell_width,
        cell_height,
        font_size,
        sw,
        sh,
        Theme::ACCENT_CYAN.to_linear_f32(),
        0.5,
        false,
        texts,
    );
    hx += SDFTextRenderer::text_width(&dir_label, cell_width);

    if let Some(branch) = &block.git_branch {
        hx += cell_width;
        SDFTextRenderer::layout_text_styled(
            metrics,
            face,
            branch,
            hx,
            y,
            cell_width,
            cell_height,
            font_size,
            sw,
            sh,
            Theme::FG_MUTED.to_linear_f32(),
            0.0,
            true,
            texts,
        );
        hx += SDFTextRenderer::text_width(branch, cell_width);
    }

    let arrow = " > ";
    SDFTextRenderer::layout_text_styled(
        metrics,
        face,
        arrow,
        hx,
        y,
        cell_width,
        cell_height,
        font_size,
        sw,
        sh,
        Theme::FG_DIM.to_linear_f32(),
        0.0,
        false,
        texts,
    );
    hx += SDFTextRenderer::text_width(arrow, cell_width);

    // Reserve space on the right for the pill toolbar so command text doesn't collide
    let pill_reserved = if block.markdown.is_some() {
        220.0 * scale
    } else if !block.raw_text.trim().is_empty() {
        110.0 * scale
    } else {
        0.0
    };
    let max_cmd_w = (x + content_w - pill_reserved - hx).max(cell_width * 8.0);
    let max_cmd_chars = (max_cmd_w / cell_width).floor() as usize;
    let cmd_display: String = if block.command.chars().count() > max_cmd_chars {
        let mut s: String = block
            .command
            .chars()
            .take(max_cmd_chars.saturating_sub(1))
            .collect();
        s.push('…');
        s
    } else {
        block.command.clone()
    };

    SDFTextRenderer::layout_text_styled(
        metrics,
        face,
        &cmd_display,
        hx,
        y,
        cell_width,
        cell_height,
        font_size,
        sw,
        sh,
        Theme::FG_BRIGHT.to_linear_f32(),
        0.0,
        false,
        texts,
    );
    hx += SDFTextRenderer::text_width(&cmd_display, cell_width);

    if let Some(code) = block.exit_code
        && code != 0
    {
        let badge = format!(" [{code}]");
        SDFTextRenderer::layout_text_styled(
            metrics,
            face,
            &badge,
            hx,
            y,
            cell_width,
            cell_height,
            font_size * 0.9,
            sw,
            sh,
            Theme::ACCENT_RED.to_linear_f32(),
            0.5,
            false,
            texts,
        );
    }

    // Floating pill toolbar on the right (matching Tern screenshot)
    if block.markdown.is_some() || !block.raw_text.trim().is_empty() {
        let p_font = 11.0 * scale;
        let p_cw = SDFTextRenderer::char_advance(metrics, p_font);
        let pill_h = 23.0 * scale;
        let pill_y = y + (cell_height - pill_h) * 0.5;
        let cmd_name = if block.command_name.is_empty() {
            "out"
        } else {
            &block.command_name
        };
        let cmd_w = SDFTextRenderer::text_width(cmd_name, p_cw);
        let copy_w = 22.0 * scale;

        if block.markdown.is_some() {
            let native_w = SDFTextRenderer::text_width("Native", p_cw) + 12.0 * scale;
            let raw_w = SDFTextRenderer::text_width("Raw", p_cw) + 12.0 * scale;
            let left_part_w = 22.0 * scale + cmd_w + 10.0 * scale;
            let pill_w = left_part_w + native_w + raw_w + 6.0 * scale + copy_w + 4.0 * scale;
            let pill_x = x + content_w - pill_w;

            push_rounded_rect(
                rects,
                sw,
                sh,
                pill_x,
                pill_y,
                pill_w,
                pill_h,
                6.5 * scale,
                1.0 * scale,
                Theme::BG_PILL,
                Theme::BORDER_PILL,
            );
            draw_icon_file(
                rects,
                sw,
                sh,
                pill_x + 12.0 * scale,
                pill_y + pill_h * 0.5,
                9.5 * scale,
                Theme::FG_MUTED,
            );
            SDFTextRenderer::layout_text_styled(
                metrics,
                face,
                cmd_name,
                pill_x + 21.0 * scale,
                pill_y + (pill_h - p_font * 1.25) * 0.5,
                p_cw,
                p_font * 1.25,
                p_font,
                sw,
                sh,
                Theme::FG_MUTED.to_linear_f32(),
                0.0,
                false,
                texts,
            );

            let seg_y = pill_y + 2.5 * scale;
            let seg_h = pill_h - 5.0 * scale;
            let native_x = pill_x + left_part_w;
            let raw_x = native_x + native_w + 2.0 * scale;

            if block.view_mode == BlockViewMode::Native {
                push_rounded_rect(
                    rects,
                    sw,
                    sh,
                    native_x,
                    seg_y,
                    native_w,
                    seg_h,
                    4.5 * scale,
                    0.0,
                    Theme::BG_PILL_ACTIVE,
                    Rgba::TRANSPARENT,
                );
            } else {
                push_rounded_rect(
                    rects,
                    sw,
                    sh,
                    raw_x,
                    seg_y,
                    raw_w,
                    seg_h,
                    4.5 * scale,
                    0.0,
                    Theme::BG_PILL_ACTIVE,
                    Rgba::TRANSPARENT,
                );
            }

            SDFTextRenderer::layout_text_styled(
                metrics,
                face,
                "Native",
                native_x + 6.0 * scale,
                pill_y + (pill_h - p_font * 1.25) * 0.5,
                p_cw,
                p_font * 1.25,
                p_font,
                sw,
                sh,
                if block.view_mode == BlockViewMode::Native {
                    Theme::FG_BRIGHT.to_linear_f32()
                } else {
                    Theme::FG_MUTED.to_linear_f32()
                },
                if block.view_mode == BlockViewMode::Native {
                    0.5
                } else {
                    0.0
                },
                false,
                texts,
            );
            SDFTextRenderer::layout_text_styled(
                metrics,
                face,
                "Raw",
                raw_x + 6.0 * scale,
                pill_y + (pill_h - p_font * 1.25) * 0.5,
                p_cw,
                p_font * 1.25,
                p_font,
                sw,
                sh,
                if block.view_mode == BlockViewMode::Raw {
                    Theme::FG_BRIGHT.to_linear_f32()
                } else {
                    Theme::FG_MUTED.to_linear_f32()
                },
                if block.view_mode == BlockViewMode::Raw {
                    0.5
                } else {
                    0.0
                },
                false,
                texts,
            );

            let copy_x = raw_x + raw_w + 4.0 * scale;
            draw_icon_copy(
                rects,
                sw,
                sh,
                copy_x + copy_w * 0.5,
                pill_y + pill_h * 0.5,
                10.0 * scale,
                Theme::FG_MUTED,
            );

            hitboxes.push(UiHitbox {
                rect: Rect::new(native_x, pill_y, native_w, pill_h),
                action: HitAction::BlockSetMode {
                    block_id: block.id,
                    mode: BlockViewMode::Native,
                },
            });
            hitboxes.push(UiHitbox {
                rect: Rect::new(raw_x, pill_y, raw_w, pill_h),
                action: HitAction::BlockSetMode {
                    block_id: block.id,
                    mode: BlockViewMode::Raw,
                },
            });
            hitboxes.push(UiHitbox {
                rect: Rect::new(copy_x, pill_y, copy_w, pill_h),
                action: HitAction::BlockCopy { block_id: block.id },
            });
        } else {
            let pill_w = 10.0 * scale + cmd_w + 8.0 * scale + copy_w;
            let pill_x = x + content_w - pill_w;
            push_rounded_rect(
                rects,
                sw,
                sh,
                pill_x,
                pill_y,
                pill_w,
                pill_h,
                6.5 * scale,
                1.0 * scale,
                Theme::BG_PILL,
                Theme::BORDER_PILL,
            );
            SDFTextRenderer::layout_text_styled(
                metrics,
                face,
                cmd_name,
                pill_x + 9.0 * scale,
                pill_y + (pill_h - p_font * 1.25) * 0.5,
                p_cw,
                p_font * 1.25,
                p_font,
                sw,
                sh,
                Theme::FG_MUTED.to_linear_f32(),
                0.0,
                false,
                texts,
            );
            let copy_x = pill_x + 10.0 * scale + cmd_w + 4.0 * scale;
            draw_icon_copy(
                rects,
                sw,
                sh,
                copy_x + copy_w * 0.5,
                pill_y + pill_h * 0.5,
                10.0 * scale,
                Theme::FG_MUTED,
            );
            hitboxes.push(UiHitbox {
                rect: Rect::new(copy_x, pill_y, copy_w, pill_h),
                action: HitAction::BlockCopy { block_id: block.id },
            });
        }
    }

    // 2. Block Body
    let body_y = y + cell_height + 14.0 * scale;
    if let Some(md) = &block.markdown
        && block.view_mode == BlockViewMode::Native
    {
        layout_markdown(
            md, x, body_y, content_w, font_size, scale, sw, sh, metrics, face, rects, texts, true,
        );
    } else if !block.raw_lines.is_empty() {
        render_raw_lines(
            &block.raw_lines,
            x,
            body_y,
            cell_width,
            cell_height,
            font_size,
            sw,
            sh,
            metrics,
            face,
            rects,
            texts,
        );
    }
}

fn render_raw_lines(
    lines: &[StyledLine],
    origin_x: f32,
    origin_y: f32,
    cell_width: f32,
    cell_height: f32,
    font_size: f32,
    sw: f32,
    sh: f32,
    metrics: &crate::text::FontMetrics,
    face: &ttf_parser::Face,
    rects: &mut Vec<UiRectVertex>,
    texts: &mut Vec<TextVertex>,
) {
    for (row_idx, line) in lines.iter().enumerate() {
        let py = origin_y + row_idx as f32 * cell_height;
        if py + cell_height < 0.0 || py > sh {
            continue;
        }
        for (col_idx, cell) in line.cells.iter().enumerate() {
            let px = origin_x + col_idx as f32 * cell_width;
            if let Some(bg) = cell.style.bg {
                push_rect(rects, sw, sh, px, py, cell_width, cell_height, bg);
            }
            let mut ch = cell.ch;
            if is_custom_block(ch)
                && append_custom_block(
                    rects,
                    sw,
                    sh,
                    px,
                    py,
                    cell_width,
                    cell_height,
                    ch,
                    cell.style.fg,
                )
            {
                ch = ' ';
            }
            if ch != ' ' {
                let weight = if cell.style.bold { 0.9 } else { 0.0 };
                SDFTextRenderer::layout_char_styled(
                    metrics,
                    face,
                    ch,
                    px,
                    py,
                    cell_width,
                    cell_height,
                    font_size,
                    sw,
                    sh,
                    cell.style.fg.to_linear_f32(),
                    weight,
                    cell.style.italic,
                    texts,
                );
            }
        }
    }
}

struct App {
    state: Option<WindowState>,
    proxy: EventLoopProxy,
    redraw_pending: Arc<AtomicBool>,
}

impl ApplicationHandler for App {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }

        let attributes = WindowAttributes::default()
            .with_title("milkshake-terminal")
            .with_surface_size(LogicalSize::new(1240.0, 760.0))
            .with_transparent(true);
        let window = Arc::from(event_loop.create_window(attributes).expect("create window"));

        match pollster::block_on(WindowState::new(
            window,
            self.proxy.clone(),
            self.redraw_pending.clone(),
        )) {
            Ok(mut state) => {
                let size = state.window.surface_size();
                state.resize(size.width, size.height);
                self.state = Some(state);
            }
            Err(err) => {
                eprintln!("failed to initialize terminal: {err}");
                event_loop.exit();
            }
        }
    }

    fn proxy_wake_up(&mut self, _event_loop: &dyn ActiveEventLoop) {
        if let Some(state) = &self.state {
            state.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, _event_loop: &dyn ActiveEventLoop) {}

    fn window_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(state) = &mut self.state else {
            return;
        };

        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }
            WindowEvent::SurfaceResized(size) => {
                state.resize(size.width, size.height);
                state.window.request_redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                state.handle_mouse_wheel(delta);
                state.window.request_redraw();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                state.handle_keyboard(&event, event_loop);
                state.window.request_redraw();
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                state.modifiers = modifiers.state();
            }
            WindowEvent::Focused(focused) => {
                state.handle_focus(focused);
            }
            WindowEvent::PointerMoved { position, .. } => {
                state.handle_cursor_moved(position);
                state.window.request_redraw();
            }
            WindowEvent::PointerButton {
                state: btn_state,
                button: winit::event::ButtonSource::Mouse(mouse_btn),
                position,
                ..
            } => {
                state.handle_mouse_input(btn_state, mouse_btn, position, event_loop);
                state.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                self.redraw_pending.store(false, Ordering::Release);
                state.redraw();
            }
            _ => {}
        }
    }
}

pub fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let event_loop = EventLoop::new().expect("create event loop");
    let proxy = event_loop.create_proxy();
    let app = App {
        state: None,
        proxy,
        redraw_pending: Arc::new(AtomicBool::new(false)),
    };
    event_loop.run_app(app).expect("run app");
}

fn grid_from_surface(width: u32, height: u32, scale_factor: f64) -> GridSize {
    let scale = scale_factor.max(1.0) as f32;
    let (cell_width, cell_height, _) = scaled_metrics(scale_factor);
    let usable_w = (width as f32 - PADDING_X_LOGICAL * 2.0 * scale).max(cell_width);
    let usable_h = (height as f32 - TOP_BAR_HEIGHT_LOGICAL * scale - PADDING_Y_LOGICAL * scale)
        .max(cell_height);
    GridSize {
        cols: ((usable_w / cell_width).floor() as u32).max(1),
        rows: ((usable_h / cell_height).floor() as u32).max(1),
        width: usable_w.round() as u32,
        height: usable_h.round() as u32,
    }
}

pub fn is_custom_block(ch: char) -> bool {
    let u = ch as u32;
    if (0x2800..=0x28FF).contains(&u) {
        return true;
    }
    matches!(
        ch,
        '▀' | '▄'
            | '█'
            | '▌'
            | '▐'
            | '│'
            | '─'
            | '┌'
            | '┐'
            | '└'
            | '┘'
            | '├'
            | '┤'
            | '┬'
            | '┴'
            | '┼'
    )
}

fn append_custom_block(
    out: &mut Vec<UiRectVertex>,
    width: f32,
    height: f32,
    x: f32,
    y: f32,
    cell_width: f32,
    cell_height: f32,
    ch: char,
    color: Rgba,
) -> bool {
    let u = ch as u32;
    if (0x2800..=0x28FF).contains(&u) {
        let offset = u - 0x2800;
        let dot_w = cell_width / 2.0;
        let dot_h = cell_height / 4.0;
        let margin_x = dot_w * 0.15;
        let margin_y = dot_h * 0.15;

        let mut add_dot = |dx: f32, dy: f32| {
            push_rect(
                out,
                width,
                height,
                x + dx * dot_w + margin_x,
                y + dy * dot_h + margin_y,
                dot_w - margin_x * 2.0,
                dot_h - margin_y * 2.0,
                color,
            );
        };

        if (offset & 0x1) != 0 {
            add_dot(0.0, 0.0);
        }
        if (offset & 0x2) != 0 {
            add_dot(0.0, 1.0);
        }
        if (offset & 0x4) != 0 {
            add_dot(0.0, 2.0);
        }
        if (offset & 0x8) != 0 {
            add_dot(1.0, 0.0);
        }
        if (offset & 0x10) != 0 {
            add_dot(1.0, 1.0);
        }
        if (offset & 0x20) != 0 {
            add_dot(1.0, 2.0);
        }
        if (offset & 0x40) != 0 {
            add_dot(0.0, 3.0);
        }
        if (offset & 0x80) != 0 {
            add_dot(1.0, 3.0);
        }
        return true;
    }

    let mut draw = |x_px: f32, y_px: f32, w_px: f32, h_px: f32| {
        push_rect(out, width, height, x + x_px, y + y_px, w_px, h_px, color);
    };

    match ch {
        '▀' => draw(0.0, 0.0, cell_width, cell_height / 2.0),
        '▄' => draw(0.0, cell_height / 2.0, cell_width, cell_height / 2.0),
        '█' => draw(0.0, 0.0, cell_width, cell_height),
        '▌' => draw(0.0, 0.0, cell_width / 2.0, cell_height),
        '▐' => draw(cell_width / 2.0, 0.0, cell_width / 2.0, cell_height),

        '│' => draw(cell_width / 2.0 - 0.5, 0.0, 1.0, cell_height),
        '─' => draw(0.0, cell_height / 2.0 - 0.5, cell_width, 1.0),
        '┌' => {
            draw(
                cell_width / 2.0 - 0.5,
                cell_height / 2.0 - 0.5,
                1.0,
                cell_height / 2.0 + 0.5,
            );
            draw(
                cell_width / 2.0 - 0.5,
                cell_height / 2.0 - 0.5,
                cell_width / 2.0 + 0.5,
                1.0,
            );
        }
        '┐' => {
            draw(
                cell_width / 2.0 - 0.5,
                cell_height / 2.0 - 0.5,
                1.0,
                cell_height / 2.0 + 0.5,
            );
            draw(0.0, cell_height / 2.0 - 0.5, cell_width / 2.0 + 0.5, 1.0);
        }
        '└' => {
            draw(cell_width / 2.0 - 0.5, 0.0, 1.0, cell_height / 2.0 + 0.5);
            draw(
                cell_width / 2.0 - 0.5,
                cell_height / 2.0 - 0.5,
                cell_width / 2.0 + 0.5,
                1.0,
            );
        }
        '┘' => {
            draw(cell_width / 2.0 - 0.5, 0.0, 1.0, cell_height / 2.0 + 0.5);
            draw(0.0, cell_height / 2.0 - 0.5, cell_width / 2.0 + 0.5, 1.0);
        }
        '├' => {
            draw(cell_width / 2.0 - 0.5, 0.0, 1.0, cell_height);
            draw(
                cell_width / 2.0 - 0.5,
                cell_height / 2.0 - 0.5,
                cell_width / 2.0 + 0.5,
                1.0,
            );
        }
        '┤' => {
            draw(cell_width / 2.0 - 0.5, 0.0, 1.0, cell_height);
            draw(0.0, cell_height / 2.0 - 0.5, cell_width / 2.0 + 0.5, 1.0);
        }
        '┬' => {
            draw(
                cell_width / 2.0 - 0.5,
                cell_height / 2.0 - 0.5,
                1.0,
                cell_height / 2.0 + 0.5,
            );
            draw(0.0, cell_height / 2.0 - 0.5, cell_width, 1.0);
        }
        '┴' => {
            draw(cell_width / 2.0 - 0.5, 0.0, 1.0, cell_height / 2.0 + 0.5);
            draw(0.0, cell_height / 2.0 - 0.5, cell_width, 1.0);
        }
        '┼' => {
            draw(cell_width / 2.0 - 0.5, 0.0, 1.0, cell_height);
            draw(0.0, cell_height / 2.0 - 0.5, cell_width, 1.0);
        }
        _ => return false,
    }
    true
}
