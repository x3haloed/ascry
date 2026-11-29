//! GPU-backed frame presentation, lens projection (zoom + pan), and egui overlay pass.

use std::error::Error;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt as _;
use winit::window::Window;

const STATUS_PIXEL: [u32; 1] = [0x0010_1018];
pub(super) const MIN_ZOOM: f64 = 1.0;
pub(super) const MAX_ZOOM: f64 = 4.0;
const EDGE_PUSH_MARGIN_LOGICAL: f64 = 48.0;
const EDGE_PUSH_MAX_SPEED_PER_SEC: f64 = 0.55;

const SHADER_SOURCE: &str = r"
struct QuadUniform {
    /// [left, bottom, right, top] in normalized device coordinates ([-1, 1]).
    bounds: vec4<f32>,
    /// [u0, v0, u1, v1] in normalized texture coordinates ([0, 1], top-left origin).
    uv: vec4<f32>,
};

@group(0) @binding(0) var frame_texture: texture_2d<f32>;
@group(0) @binding(1) var frame_sampler: sampler;
@group(0) @binding(2) var<uniform> quad: QuadUniform;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    let left = quad.bounds.x;
    let bottom = quad.bounds.y;
    let right = quad.bounds.z;
    let top = quad.bounds.w;

    var positions = array<vec2<f32>, 4>(
        vec2<f32>(left, top),
        vec2<f32>(left, bottom),
        vec2<f32>(right, top),
        vec2<f32>(right, bottom),
    );
    var uvs = array<vec2<f32>, 4>(
        vec2<f32>(quad.uv.x, quad.uv.y),
        vec2<f32>(quad.uv.x, quad.uv.w),
        vec2<f32>(quad.uv.z, quad.uv.y),
        vec2<f32>(quad.uv.z, quad.uv.w),
    );

    var out: VertexOut;
    out.position = vec4<f32>(positions[index], 0.0, 1.0);
    out.uv = uvs[index];
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let color = textureSample(frame_texture, frame_sampler, in.uv);
    return vec4<f32>(color.rgb, 1.0);
}
";

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct QuadUniform {
    bounds: [f32; 4],
    uv: [f32; 4],
}

/// Physical pixel rectangle inside the viewer window surface (top-left origin).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PixelRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl PixelRect {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "normalized NDC viewport bounds are in [-1, 1]"
    )]
    fn to_ndc(self, surface_width: u32, surface_height: u32) -> [f32; 4] {
        if surface_width == 0 || surface_height == 0 {
            return [-1.0, -1.0, 1.0, 1.0];
        }
        let sw = f64::from(surface_width);
        let sh = f64::from(surface_height);
        let left = ((self.x / sw) * 2.0 - 1.0) as f32;
        let right = (((self.x + self.width) / sw) * 2.0 - 1.0) as f32;
        let top = (1.0 - (self.y / sh) * 2.0) as f32;
        let bottom = (1.0 - ((self.y + self.height) / sh) * 2.0) as f32;
        [left, bottom, right, top]
    }
}

/// Normalized rectangle inside the remote frame (`[0, 1] × [0, 1]`, top-left origin).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct UvRect {
    pub u0: f64,
    pub v0: f64,
    pub u1: f64,
    pub v1: f64,
}

impl UvRect {
    pub const FULL: Self = Self {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
    };

    #[must_use]
    pub fn width(self) -> f64 {
        (self.u1 - self.u0).clamp(0.0, 1.0)
    }

    #[must_use]
    pub fn height(self) -> f64 {
        (self.v1 - self.v0).clamp(0.0, 1.0)
    }

    #[must_use]
    pub fn contains(self, u: f64, v: f64) -> bool {
        u >= self.u0 && u <= self.u1 && v >= self.v0 && v <= self.v1
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "normalized UV coordinates are in [0, 1]"
    )]
    fn to_array(self) -> [f32; 4] {
        [
            self.u0 as f32,
            self.v0 as f32,
            self.u1 as f32,
            self.v1 as f32,
        ]
    }
}

/// User-controlled zoom and pan state for the viewer lens.
#[derive(Clone, Copy, Debug)]
pub(super) struct LensState {
    /// Zoom factor relative to Fit (`1.0` = entire remote frame visible).
    pub zoom: f64,
    /// Desired center of the view box in normalized remote coordinates (`[0, 1]`).
    pub center_x: f64,
    pub center_y: f64,
    /// Optional edge-push panning while zoomed in and pointer rests near a canvas edge.
    pub edge_push: bool,
}

impl Default for LensState {
    fn default() -> Self {
        Self {
            zoom: MIN_ZOOM,
            center_x: 0.5,
            center_y: 0.5,
            edge_push: false,
        }
    }
}

impl LensState {
    pub fn set_zoom(&mut self, zoom: f64) {
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
    }

    pub fn set_center_clamped(&mut self, center_x: f64, center_y: f64, uv: UvRect) {
        let half_w = uv.width() * 0.5;
        let half_h = uv.height() * 0.5;
        self.center_x = center_x.clamp(half_w, 1.0 - half_w);
        self.center_y = center_y.clamp(half_h, 1.0 - half_h);
    }

    /// Computes normalized pan velocity `(du/sec, dv/sec)` when edge-push is active,
    /// returning `(0.0, 0.0)` when disabled, inside the center dead-zone, outside the canvas,
    /// or already clamped against the edge being pushed.
    #[must_use]
    pub fn edge_push_velocity(
        self,
        cursor_px: (f64, f64),
        projection: LensProjection,
        scale_factor: f64,
    ) -> (f64, f64) {
        if !self.edge_push
            || projection.canvas_width_px == 0
            || projection.canvas_height_px == 0
            || projection.draw_rect_px.width <= 1.0
            || projection.draw_rect_px.height <= 1.0
        {
            return (0.0, 0.0);
        }
        let (px, py) = cursor_px;
        if px < 0.0
            || px >= f64::from(projection.canvas_width_px)
            || py < 0.0
            || py >= f64::from(projection.canvas_height_px)
        {
            return (0.0, 0.0);
        }

        let rect = projection.draw_rect_px;
        let base_margin = EDGE_PUSH_MARGIN_LOGICAL * scale_factor.max(1.0);
        let margin_x = base_margin.min(rect.width * 0.2);
        let margin_y = base_margin.min(rect.height * 0.2);

        let vx = edge_axis_velocity(
            px,
            rect.x,
            rect.x + rect.width,
            margin_x,
            projection.uv.u0 > 1e-6,
            projection.uv.u1 < 1.0 - 1e-6,
        );
        let vy = edge_axis_velocity(
            py,
            rect.y,
            rect.y + rect.height,
            margin_y,
            projection.uv.v0 > 1e-6,
            projection.uv.v1 < 1.0 - 1e-6,
        );
        (vx, vy)
    }

    /// Advances the lens center by `dt_secs` at the given edge-push velocity.
    /// Returns `true` if the clamped center actually moved.
    pub fn step_edge_push(&mut self, velocity: (f64, f64), dt_secs: f64, uv: UvRect) -> bool {
        if (velocity.0 == 0.0 && velocity.1 == 0.0) || dt_secs <= 0.0 {
            return false;
        }
        let dt = dt_secs.min(0.1);
        let before = (self.center_x, self.center_y);
        self.set_center_clamped(
            self.center_x + velocity.0 * dt,
            self.center_y + velocity.1 * dt,
            uv,
        );
        (self.center_x - before.0).abs() > 1e-7 || (self.center_y - before.1).abs() > 1e-7
    }

    /// Computes the exact GPU destination rect, remote UV crop (minimap view box),
    /// crisp-filtering flag, and logical 1:1 zoom target for the current canvas & frame.
    #[must_use]
    pub fn project(
        self,
        canvas_width_px: u32,
        canvas_height_px: u32,
        frame_width: u16,
        frame_height: u16,
        scale_factor: f64,
    ) -> LensProjection {
        if canvas_width_px == 0 || canvas_height_px == 0 || frame_width == 0 || frame_height == 0 {
            return LensProjection {
                canvas_width_px,
                canvas_height_px,
                draw_rect_px: PixelRect {
                    x: 0.0,
                    y: 0.0,
                    width: f64::from(canvas_width_px),
                    height: f64::from(canvas_height_px),
                },
                uv: UvRect::FULL,
                effective_scale: 1.0,
                logical_one_to_one_zoom: MIN_ZOOM,
                use_nearest: false,
            };
        }

        let cw = f64::from(canvas_width_px);
        let ch = f64::from(canvas_height_px);
        let fw = f64::from(frame_width);
        let fh = f64::from(frame_height);
        let fit_scale = (cw / fw).min(ch / fh);
        let zoom = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let effective_scale = fit_scale * zoom;

        let visible_frame_w = (cw / effective_scale).min(fw);
        let visible_frame_h = (ch / effective_scale).min(fh);
        let uv_w = (visible_frame_w / fw).clamp(0.0, 1.0);
        let uv_h = (visible_frame_h / fh).clamp(0.0, 1.0);

        let cx = self.center_x.clamp(uv_w * 0.5, 1.0 - uv_w * 0.5);
        let cy = self.center_y.clamp(uv_h * 0.5, 1.0 - uv_h * 0.5);
        let uv = UvRect {
            u0: (cx - uv_w * 0.5).clamp(0.0, 1.0),
            v0: (cy - uv_h * 0.5).clamp(0.0, 1.0),
            u1: (cx + uv_w * 0.5).clamp(0.0, 1.0),
            v1: (cy + uv_h * 0.5).clamp(0.0, 1.0),
        };

        let draw_w = (visible_frame_w * effective_scale).min(cw);
        let draw_h = (visible_frame_h * effective_scale).min(ch);
        let draw_rect_px = PixelRect {
            x: (cw - draw_w) * 0.5,
            y: (ch - draw_h) * 0.5,
            width: draw_w,
            height: draw_h,
        };

        let logical_one_to_one_zoom = (scale_factor.max(1.0) / fit_scale).clamp(MIN_ZOOM, MAX_ZOOM);
        // Exact integer upscales (>= 2x physical, such as 1:1 logical on a 2x Retina display)
        // stay razor-sharp with nearest sampling instead of bilinear blur.
        let use_nearest =
            effective_scale >= 1.95 && (effective_scale - effective_scale.round()).abs() < 0.03;

        LensProjection {
            canvas_width_px,
            canvas_height_px,
            draw_rect_px,
            uv,
            effective_scale,
            logical_one_to_one_zoom,
            use_nearest,
        }
    }
}

/// Shared projection used by both GPU rendering, pointer mapping, and the RTS minimap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LensProjection {
    pub canvas_width_px: u32,
    pub canvas_height_px: u32,
    pub draw_rect_px: PixelRect,
    pub uv: UvRect,
    pub effective_scale: f64,
    pub logical_one_to_one_zoom: f64,
    pub use_nearest: bool,
}

impl LensProjection {
    /// Maps a window physical pixel position inside the left canvas to normalized remote coords.
    /// Returns `None` if the pointer lies outside the left canvas (e.g. inside the sidebar).
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "normalized clamped finite coordinates fit inside u16"
    )]
    pub fn map_pointer(self, pixel_x: f64, pixel_y: f64) -> Option<(u16, u16)> {
        if self.canvas_width_px == 0
            || self.canvas_height_px == 0
            || self.draw_rect_px.width <= 0.0
            || self.draw_rect_px.height <= 0.0
        {
            return None;
        }
        if pixel_x < 0.0
            || pixel_x >= f64::from(self.canvas_width_px)
            || pixel_y < 0.0
            || pixel_y >= f64::from(self.canvas_height_px)
        {
            return None;
        }
        let local_u = ((pixel_x - self.draw_rect_px.x) / self.draw_rect_px.width).clamp(0.0, 1.0);
        let local_v = ((pixel_y - self.draw_rect_px.y) / self.draw_rect_px.height).clamp(0.0, 1.0);
        let remote_u = (self.uv.u0 + local_u * self.uv.width()).clamp(0.0, 1.0);
        let remote_v = (self.uv.v0 + local_v * self.uv.height()).clamp(0.0, 1.0);
        Some((
            (remote_u * f64::from(u16::MAX)).round() as u16,
            (remote_v * f64::from(u16::MAX)).round() as u16,
        ))
    }
}

pub(super) struct EguiOverlay<'a> {
    pub textures_delta: &'a egui::TexturesDelta,
    pub paint_jobs: &'a [egui::ClippedPrimitive],
    pub screen_descriptor: &'a egui_wgpu::ScreenDescriptor,
    pub minimap_rect_px: Option<PixelRect>,
}

pub(super) struct GpuPresenter {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    texture_format: wgpu::TextureFormat,
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    linear_sampler: wgpu::Sampler,
    nearest_sampler: wgpu::Sampler,
    canvas_uniform: wgpu::Buffer,
    minimap_uniform: wgpu::Buffer,
    frame_texture: wgpu::Texture,
    canvas_linear_group: wgpu::BindGroup,
    canvas_nearest_group: wgpu::BindGroup,
    minimap_group: wgpu::BindGroup,
    egui_renderer: egui_wgpu::Renderer,
    frame_size: (u16, u16),
    has_frame: bool,
}

impl GpuPresenter {
    pub fn new(window: Arc<Window>) -> Result<Self, Box<dyn Error>> {
        let size = window.inner_size();
        let instance = wgpu::Instance::default();
        let surface = instance.create_surface(window)?;
        let (adapter, device, queue) = request_adapter_and_device(&instance, &surface)?;

        let capabilities = surface.get_capabilities(&adapter);
        let surface_format = capabilities
            .formats
            .iter()
            .copied()
            .find(|format| *format == wgpu::TextureFormat::Bgra8UnormSrgb)
            .or_else(|| {
                capabilities
                    .formats
                    .iter()
                    .copied()
                    .find(wgpu::TextureFormat::is_srgb)
            })
            .or_else(|| capabilities.formats.first().copied())
            .ok_or("viewer graphics surface reported no supported texture formats")?;

        let texture_format = if surface_format.is_srgb() {
            wgpu::TextureFormat::Bgra8UnormSrgb
        } else {
            wgpu::TextureFormat::Bgra8Unorm
        };

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 1,
            alpha_mode: capabilities
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats: Vec::new(),
        };
        if size.width > 0 && size.height > 0 {
            surface.configure(&device, &config);
        }

        let (bind_group_layout, pipeline) = create_render_pipeline(&device, surface_format);
        let linear_sampler = create_sampler(&device, "ascry-linear", wgpu::FilterMode::Linear);
        let nearest_sampler = create_sampler(&device, "ascry-nearest", wgpu::FilterMode::Nearest);

        let initial_quad = QuadUniform {
            bounds: [-1.0, -1.0, 1.0, 1.0],
            uv: UvRect::FULL.to_array(),
        };
        let canvas_uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ascry-canvas-quad"),
            contents: bytemuck::bytes_of(&initial_quad),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let minimap_uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ascry-minimap-quad"),
            contents: bytemuck::bytes_of(&initial_quad),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let (frame_texture, canvas_linear_group, canvas_nearest_group, minimap_group) =
            create_frame_resources(
                &device,
                &bind_group_layout,
                &linear_sampler,
                &nearest_sampler,
                &canvas_uniform,
                &minimap_uniform,
                texture_format,
                1,
                1,
            );
        let egui_renderer = egui_wgpu::Renderer::new(&device, surface_format, None, 1, false);

        let mut presenter = Self {
            surface,
            device,
            queue,
            config,
            texture_format,
            bind_group_layout,
            pipeline,
            linear_sampler,
            nearest_sampler,
            canvas_uniform,
            minimap_uniform,
            frame_texture,
            canvas_linear_group,
            canvas_nearest_group,
            minimap_group,
            egui_renderer,
            frame_size: (1, 1),
            has_frame: false,
        };
        presenter.clear_to_status();
        Ok(presenter)
    }

    pub fn surface_size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn frame_size(&self) -> Option<(u16, u16)> {
        self.has_frame.then_some(self.frame_size)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if self.config.width == width && self.config.height == height {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn clear_to_status(&mut self) {
        self.has_frame = false;
        self.ensure_texture(1, 1);
        self.write_pixels(1, 1, &STATUS_PIXEL);
    }

    pub fn upload_frame(
        &mut self,
        width: u16,
        height: u16,
        pixels: &[u32],
    ) -> Result<(), Box<dyn Error>> {
        if width == 0 || height == 0 || pixels.len() != usize::from(width) * usize::from(height) {
            return Err("frame dimensions do not match pixel buffer".into());
        }
        self.has_frame = true;
        self.ensure_texture(width, height);
        self.write_pixels(width, height, pixels);
        Ok(())
    }

    pub fn render(
        &mut self,
        projection: LensProjection,
        overlay: Option<&EguiOverlay<'_>>,
    ) -> Result<(), Box<dyn Error>> {
        if self.config.width == 0 || self.config.height == 0 {
            return Ok(());
        }
        let draw_minimap = self.write_quad_uniforms(projection, overlay);

        let output = match self.surface.get_current_texture() {
            Ok(output) => output,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                self.surface.get_current_texture()?
            }
            Err(wgpu::SurfaceError::Timeout) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ascry-viewer-render-encoder"),
            });

        let mut extra_commands = Vec::new();
        if let Some(overlay) = overlay {
            for (id, delta) in &overlay.textures_delta.set {
                self.egui_renderer
                    .update_texture(&self.device, &self.queue, *id, delta);
            }
            extra_commands = self.egui_renderer.update_buffers(
                &self.device,
                &self.queue,
                &mut encoder,
                overlay.paint_jobs,
                overlay.screen_descriptor,
            );
        }

        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ascry-viewer-render-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                })
                .forget_lifetime();

            pass.set_pipeline(&self.pipeline);
            let canvas_group = if self.has_frame && projection.use_nearest {
                &self.canvas_nearest_group
            } else {
                &self.canvas_linear_group
            };
            pass.set_bind_group(0, canvas_group, &[]);
            pass.draw(0..4, 0..1);

            if draw_minimap {
                pass.set_bind_group(0, &self.minimap_group, &[]);
                pass.draw(0..4, 0..1);
            }

            if let Some(overlay) = overlay {
                self.egui_renderer
                    .render(&mut pass, overlay.paint_jobs, overlay.screen_descriptor);
            }
        }

        self.queue.submit(
            extra_commands
                .into_iter()
                .chain(std::iter::once(encoder.finish())),
        );
        output.present();

        if let Some(overlay) = overlay {
            for id in &overlay.textures_delta.free {
                self.egui_renderer.free_texture(id);
            }
        }
        Ok(())
    }

    fn write_quad_uniforms(
        &self,
        projection: LensProjection,
        overlay: Option<&EguiOverlay<'_>>,
    ) -> bool {
        let sw = self.config.width;
        let sh = self.config.height;
        let canvas_quad = if self.has_frame {
            QuadUniform {
                bounds: projection.draw_rect_px.to_ndc(sw, sh),
                uv: projection.uv.to_array(),
            }
        } else {
            QuadUniform {
                bounds: PixelRect {
                    x: 0.0,
                    y: 0.0,
                    width: f64::from(projection.canvas_width_px),
                    height: f64::from(projection.canvas_height_px),
                }
                .to_ndc(sw, sh),
                uv: UvRect::FULL.to_array(),
            }
        };
        self.queue
            .write_buffer(&self.canvas_uniform, 0, bytemuck::bytes_of(&canvas_quad));

        if let Some(minimap_rect) = overlay
            .and_then(|o| o.minimap_rect_px)
            .filter(|_| self.has_frame)
        {
            let minimap_quad = QuadUniform {
                bounds: minimap_rect.to_ndc(sw, sh),
                uv: UvRect::FULL.to_array(),
            };
            self.queue
                .write_buffer(&self.minimap_uniform, 0, bytemuck::bytes_of(&minimap_quad));
            true
        } else {
            false
        }
    }

    fn ensure_texture(&mut self, width: u16, height: u16) {
        if self.frame_size == (width, height) {
            return;
        }
        let (texture, canvas_linear, canvas_nearest, minimap) = create_frame_resources(
            &self.device,
            &self.bind_group_layout,
            &self.linear_sampler,
            &self.nearest_sampler,
            &self.canvas_uniform,
            &self.minimap_uniform,
            self.texture_format,
            u32::from(width),
            u32::from(height),
        );
        self.frame_texture = texture;
        self.canvas_linear_group = canvas_linear;
        self.canvas_nearest_group = canvas_nearest;
        self.minimap_group = minimap;
        self.frame_size = (width, height);
    }

    fn write_pixels(&self, width: u16, height: u16, pixels: &[u32]) {
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.frame_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(pixels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(u32::from(width) * 4),
                rows_per_image: Some(u32::from(height)),
            },
            wgpu::Extent3d {
                width: u32::from(width),
                height: u32::from(height),
                depth_or_array_layers: 1,
            },
        );
    }
}

fn edge_axis_velocity(
    pos: f64,
    min_edge: f64,
    max_edge: f64,
    margin: f64,
    can_pan_negative: bool,
    can_pan_positive: bool,
) -> f64 {
    if margin <= 0.0 {
        return 0.0;
    }
    if can_pan_negative && pos < min_edge + margin {
        let depth = ((min_edge + margin - pos) / margin).clamp(0.0, 1.0);
        -EDGE_PUSH_MAX_SPEED_PER_SEC * depth.powf(1.5)
    } else if can_pan_positive && pos > max_edge - margin {
        let depth = ((pos - (max_edge - margin)) / margin).clamp(0.0, 1.0);
        EDGE_PUSH_MAX_SPEED_PER_SEC * depth.powf(1.5)
    } else {
        0.0
    }
}

fn create_sampler(device: &wgpu::Device, label: &str, filter: wgpu::FilterMode) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(label),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: filter,
        min_filter: filter,
        mipmap_filter: wgpu::FilterMode::Nearest,
        ..Default::default()
    })
}

fn request_adapter_and_device(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'_>,
) -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue), Box<dyn Error>> {
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: Some(surface),
        force_fallback_adapter: false,
    }))
    .or_else(|| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::None,
            compatible_surface: Some(surface),
            force_fallback_adapter: true,
        }))
    })
    .ok_or("no compatible wgpu graphics adapter found for viewer window")?;

    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("ascry-viewer-device"),
            required_features: wgpu::Features::empty(),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
        },
        None,
    ))?;
    Ok((adapter, device, queue))
}

fn create_render_pipeline(
    device: &wgpu::Device,
    surface_format: wgpu::TextureFormat,
) -> (wgpu::BindGroupLayout, wgpu::RenderPipeline) {
    let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ascry-viewer-bind-group-layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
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
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ascry-viewer-shader"),
        source: wgpu::ShaderSource::Wgsl(SHADER_SOURCE.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ascry-viewer-pipeline-layout"),
        bind_group_layouts: &[&bind_group_layout],
        push_constant_ranges: &[],
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ascry-viewer-pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: surface_format,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    });
    (bind_group_layout, pipeline)
}

#[allow(
    clippy::too_many_arguments,
    reason = "creates frame texture and its three matching bind groups together"
)]
fn create_frame_resources(
    device: &wgpu::Device,
    bind_group_layout: &wgpu::BindGroupLayout,
    linear_sampler: &wgpu::Sampler,
    nearest_sampler: &wgpu::Sampler,
    canvas_uniform: &wgpu::Buffer,
    minimap_uniform: &wgpu::Buffer,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> (
    wgpu::Texture,
    wgpu::BindGroup,
    wgpu::BindGroup,
    wgpu::BindGroup,
) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ascry-viewer-frame-texture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let make_group = |label: &str, sampler: &wgpu::Sampler, uniform: &wgpu::Buffer| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniform.as_entire_binding(),
                },
            ],
        })
    };
    let canvas_linear = make_group("ascry-canvas-linear", linear_sampler, canvas_uniform);
    let canvas_nearest = make_group("ascry-canvas-nearest", nearest_sampler, canvas_uniform);
    let minimap = make_group("ascry-minimap-linear", linear_sampler, minimap_uniform);
    (texture, canvas_linear, canvas_nearest, minimap)
}

#[cfg(test)]
mod tests {
    use super::{LensState, UvRect};

    #[test]
    fn fit_preserves_aspect_with_centered_letterbox_and_pillarbox() {
        let lens = LensState::default();
        // 16:9 frame inside 4:3 canvas => vertical letterbox (active Y spans [150, 1050]).
        let letterbox = lens.project(1600, 1200, 1920, 1080, 1.0);
        assert_eq!(letterbox.uv, UvRect::FULL);
        assert!((letterbox.draw_rect_px.x - 0.0).abs() < 1e-6);
        assert!((letterbox.draw_rect_px.width - 1600.0).abs() < 1e-6);
        assert!((letterbox.draw_rect_px.height - 900.0).abs() < 1e-6);
        assert!((letterbox.draw_rect_px.y - 150.0).abs() < 1e-6);

        // 4:3 frame inside 16:9 canvas => horizontal pillarbox (active X spans [240, 1680]).
        let pillarbox = lens.project(1920, 1080, 1600, 1200, 1.0);
        assert_eq!(pillarbox.uv, UvRect::FULL);
        assert!((pillarbox.draw_rect_px.y - 0.0).abs() < 1e-6);
        assert!((pillarbox.draw_rect_px.height - 1080.0).abs() < 1e-6);
        assert!((pillarbox.draw_rect_px.width - 1440.0).abs() < 1e-6);
        assert!((pillarbox.draw_rect_px.x - 240.0).abs() < 1e-6);
    }

    #[test]
    fn pointer_mapping_uses_zoomed_crop_and_ignores_sidebar() {
        let mut lens = LensState::default();
        // 2x Retina MacBook canvas (2280x1720 physical) viewing 2560x1440 host at 1:1 logical.
        let base = lens.project(2280, 1720, 2560, 1440, 2.0);
        lens.set_zoom(base.logical_one_to_one_zoom);
        lens.center_x = 0.0; // clamps to top-left corner of host
        lens.center_y = 0.0;
        let zoomed = lens.project(2280, 1720, 2560, 1440, 2.0);
        assert!(zoomed.use_nearest);
        assert!((zoomed.uv.u0 - 0.0).abs() < 1e-6);
        assert!((zoomed.uv.v0 - 0.0).abs() < 1e-6);
        assert!((zoomed.uv.u1 - (1140.0 / 2560.0)).abs() < 1e-6);
        assert!((zoomed.uv.v1 - (860.0 / 1440.0)).abs() < 1e-6);
        assert_eq!(zoomed.map_pointer(0.0, 0.0), Some((0, 0)));
        // Bottom-right corner of left canvas maps to (1140/2560, 860/1440) of host.
        let (rx, ry) = zoomed.map_pointer(2279.999, 1719.999).unwrap();
        assert!((f64::from(rx) / f64::from(u16::MAX) - 1140.0 / 2560.0).abs() < 1e-3);
        assert!((f64::from(ry) / f64::from(u16::MAX) - 860.0 / 1440.0).abs() < 1e-3);
        // Pointer inside right sidebar (x >= 2280) is not mapped to remote host.
        assert_eq!(zoomed.map_pointer(2300.0, 500.0), None);
    }

    #[test]
    fn edge_push_stays_quiet_in_center_at_clamped_edges_and_in_sidebar() {
        let mut lens = LensState {
            zoom: 2.0,
            center_x: 0.5,
            center_y: 0.5,
            edge_push: true,
        };
        let proj = lens.project(2000, 1400, 2560, 1440, 2.0);
        // Center dead-zone produces zero velocity.
        assert_eq!(
            lens.edge_push_velocity((1000.0, 700.0), proj, 2.0),
            (0.0, 0.0)
        );
        // Inside right sidebar produces zero velocity.
        assert_eq!(
            lens.edge_push_velocity((2050.0, 700.0), proj, 2.0),
            (0.0, 0.0)
        );
        // Near left edge pans left (negative X); near right edge pans right (positive X).
        let (left_vx, _) = lens.edge_push_velocity((10.0, 700.0), proj, 2.0);
        let (right_vx, _) = lens.edge_push_velocity((1990.0, 700.0), proj, 2.0);
        assert!(left_vx < 0.0);
        assert!(right_vx > 0.0);
        // When already pinned to left edge, pushing left produces zero velocity.
        lens.center_x = 0.0;
        let pinned_left = lens.project(2000, 1400, 2560, 1440, 2.0);
        assert_eq!(
            lens.edge_push_velocity((10.0, 700.0), pinned_left, 2.0),
            (0.0, 0.0)
        );
        // When disabled, velocity is always zero.
        lens.edge_push = false;
        assert_eq!(
            lens.edge_push_velocity((1990.0, 700.0), pinned_left, 2.0),
            (0.0, 0.0)
        );
    }
}
