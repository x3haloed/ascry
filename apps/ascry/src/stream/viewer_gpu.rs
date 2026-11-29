//! GPU-backed frame presentation and shared viewport coordinate transform.

use std::error::Error;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt as _;
use winit::window::Window;

const STATUS_PIXEL: [u32; 1] = [0x0010_1018];

const SHADER_SOURCE: &str = r"
struct ViewportUniform {
    bounds: vec4<f32>,
};

@group(0) @binding(0) var frame_texture: texture_2d<f32>;
@group(0) @binding(1) var frame_sampler: sampler;
@group(0) @binding(2) var<uniform> viewport: ViewportUniform;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    let left = viewport.bounds.x;
    let bottom = viewport.bounds.y;
    let right = viewport.bounds.z;
    let top = viewport.bounds.w;

    var positions = array<vec2<f32>, 4>(
        vec2<f32>(left, top),
        vec2<f32>(left, bottom),
        vec2<f32>(right, top),
        vec2<f32>(right, bottom),
    );
    var uvs = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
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
struct ViewportUniform {
    /// `[left, bottom, right, top]` in normalized device coordinates (`[-1, 1]`).
    bounds: [f32; 4],
}

/// Aspect-preserving rectangle inside the viewer surface, shared by drawing and pointer input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ViewportRect {
    /// Origin and size in normalized `[0, 1]` surface coordinates (top-left origin).
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ViewportRect {
    pub const FULL: Self = Self {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };

    /// Computes the centered largest aspect-preserving Fit rectangle for `frame` inside `surface`.
    #[must_use]
    pub fn fit(
        surface_width: u32,
        surface_height: u32,
        frame_width: u16,
        frame_height: u16,
    ) -> Self {
        if surface_width == 0 || surface_height == 0 || frame_width == 0 || frame_height == 0 {
            return Self::FULL;
        }
        let surface_aspect = f64::from(surface_width) / f64::from(surface_height);
        let frame_aspect = f64::from(frame_width) / f64::from(frame_height);
        if surface_aspect > frame_aspect {
            let width = (frame_aspect / surface_aspect).clamp(0.0, 1.0);
            Self {
                x: (1.0 - width) * 0.5,
                y: 0.0,
                width,
                height: 1.0,
            }
        } else {
            let height = (surface_aspect / frame_aspect).clamp(0.0, 1.0);
            Self {
                x: 0.0,
                y: (1.0 - height) * 0.5,
                width: 1.0,
                height,
            }
        }
    }

    /// Maps a window physical pixel position into normalized remote desktop coordinates.
    /// Positions over letterbox/pillarbox margins clamp to the remote frame edge.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "normalized clamped finite coordinates fit inside u16"
    )]
    pub fn map_pointer(
        self,
        pixel_x: f64,
        pixel_y: f64,
        surface_width: u32,
        surface_height: u32,
    ) -> (u16, u16) {
        if surface_width == 0 || surface_height == 0 || self.width <= 0.0 || self.height <= 0.0 {
            return (0, 0);
        }
        let rect_x = self.x * f64::from(surface_width);
        let rect_y = self.y * f64::from(surface_height);
        let rect_w = self.width * f64::from(surface_width);
        let rect_h = self.height * f64::from(surface_height);
        let norm_x = ((pixel_x - rect_x) / rect_w).clamp(0.0, 1.0);
        let norm_y = ((pixel_y - rect_y) / rect_h).clamp(0.0, 1.0);
        (
            (norm_x * f64::from(u16::MAX)).round() as u16,
            (norm_y * f64::from(u16::MAX)).round() as u16,
        )
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "normalized NDC viewport bounds are in [-1, 1]"
    )]
    fn to_uniform(self) -> ViewportUniform {
        let left = (self.x * 2.0 - 1.0) as f32;
        let right = ((self.x + self.width) * 2.0 - 1.0) as f32;
        let top = (1.0 - self.y * 2.0) as f32;
        let bottom = (1.0 - (self.y + self.height) * 2.0) as f32;
        ViewportUniform {
            bounds: [left, bottom, right, top],
        }
    }
}

pub(super) struct GpuPresenter {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    texture_format: wgpu::TextureFormat,
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    uniform_buffer: wgpu::Buffer,
    frame_texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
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

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ascry-viewer-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let uniform = ViewportRect::FULL.to_uniform();
        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ascry-viewer-viewport-uniform"),
            contents: bytemuck::bytes_of(&uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let (frame_texture, bind_group) = create_frame_resources(
            &device,
            &bind_group_layout,
            &sampler,
            &uniform_buffer,
            texture_format,
            1,
            1,
        );
        let mut presenter = Self {
            surface,
            device,
            queue,
            config,
            texture_format,
            bind_group_layout,
            pipeline,
            sampler,
            uniform_buffer,
            frame_texture,
            bind_group,
            frame_size: (1, 1),
            has_frame: false,
        };
        presenter.clear_to_status();
        Ok(presenter)
    }

    pub fn surface_size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn viewport(&self) -> ViewportRect {
        if !self.has_frame {
            return ViewportRect::FULL;
        }
        ViewportRect::fit(
            self.config.width,
            self.config.height,
            self.frame_size.0,
            self.frame_size.1,
        )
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
        self.update_viewport_uniform();
    }

    pub fn clear_to_status(&mut self) {
        self.has_frame = false;
        self.ensure_texture(1, 1);
        self.write_pixels(1, 1, &STATUS_PIXEL);
        self.update_viewport_uniform();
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
        self.update_viewport_uniform();
        Ok(())
    }

    pub fn render(&mut self) -> Result<(), Box<dyn Error>> {
        if self.config.width == 0 || self.config.height == 0 {
            return Ok(());
        }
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
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..4, 0..1);
        }
        self.queue.submit(std::iter::once(encoder.finish()));
        output.present();
        Ok(())
    }

    fn ensure_texture(&mut self, width: u16, height: u16) {
        if self.frame_size == (width, height) {
            return;
        }
        let (texture, bind_group) = create_frame_resources(
            &self.device,
            &self.bind_group_layout,
            &self.sampler,
            &self.uniform_buffer,
            self.texture_format,
            u32::from(width),
            u32::from(height),
        );
        self.frame_texture = texture;
        self.bind_group = bind_group;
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

    fn update_viewport_uniform(&self) {
        let uniform = self.viewport().to_uniform();
        self.queue
            .write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniform));
    }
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

fn create_frame_resources(
    device: &wgpu::Device,
    bind_group_layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    uniform_buffer: &wgpu::Buffer,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::BindGroup) {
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
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ascry-viewer-bind-group"),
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
                resource: uniform_buffer.as_entire_binding(),
            },
        ],
    });
    (texture, bind_group)
}

#[cfg(test)]
mod tests {
    use super::ViewportRect;

    #[test]
    fn fit_preserves_aspect_with_centered_letterbox_and_pillarbox() {
        // 16:9 frame inside 4:3 window => vertical letterbox.
        let letterbox = ViewportRect::fit(1600, 1200, 1920, 1080);
        assert!((letterbox.x - 0.0).abs() < 1e-6);
        assert!((letterbox.width - 1.0).abs() < 1e-6);
        assert!((letterbox.height - 0.75).abs() < 1e-6);
        assert!((letterbox.y - 0.125).abs() < 1e-6);

        // 4:3 frame inside 16:9 window => horizontal pillarbox.
        let pillarbox = ViewportRect::fit(1920, 1080, 1600, 1200);
        assert!((pillarbox.y - 0.0).abs() < 1e-6);
        assert!((pillarbox.height - 1.0).abs() < 1e-6);
        assert!((pillarbox.width - 0.75).abs() < 1e-6);
        assert!((pillarbox.x - 0.125).abs() < 1e-6);
    }

    #[test]
    fn pointer_mapping_uses_fitted_rect_and_clamps_margins() {
        // 16:9 frame inside 1600x1200 window => active Y spans [150, 1050].
        let rect = ViewportRect::fit(1600, 1200, 1920, 1080);
        assert_eq!(rect.map_pointer(0.0, 0.0, 1600, 1200), (0, 0));
        assert_eq!(rect.map_pointer(0.0, 150.0, 1600, 1200), (0, 0));
        assert_eq!(rect.map_pointer(800.0, 600.0, 1600, 1200), (32_768, 32_768));
        assert_eq!(
            rect.map_pointer(1600.0, 1050.0, 1600, 1200),
            (u16::MAX, u16::MAX)
        );
        assert_eq!(
            rect.map_pointer(1600.0, 1200.0, 1600, 1200),
            (u16::MAX, u16::MAX)
        );
    }
}
