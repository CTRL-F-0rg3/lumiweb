//! The wgpu side: device, textures, pipelines and per-window frames.
//!
//! Binding convention shared by every pipeline (documented for shader authors in
//! `next/ui/lib/gfx/README.md`):
//!
//! ```wgsl
//! struct Globals { viewport : vec4<f32> }   // width px, height px, scale factor, time s
//! @group(0) @binding(0) var<uniform> globals : Globals;
//! @group(1) @binding(0) var tex : texture_2d<f32>;
//! @group(1) @binding(1) var samp : sampler;
//! ```
//!
//! Entry points are always `vs_main` and `fs_main`. Fragment output is expected to be
//! **premultiplied** alpha.

use std::sync::Arc;

use winit::window::Window;

use crate::slab::Slab;

/// Texture formats of `lg_texture_create`. Part of the C ABI.
pub mod format {
    /// 4 bytes per pixel, RGBA, premultiplied alpha.
    pub const RGBA8: u32 = 1;
    /// 1 byte per pixel (glyph coverage). Sampled as `.r`.
    pub const R8: u32 = 2;
}

pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// Format of every window surface (and target format of every pipeline).
    pub surface_format: wgpu::TextureFormat,
    pub globals_layout: wgpu::BindGroupLayout,
    pub texture_layout: wgpu::BindGroupLayout,
    pub pipeline_layout: wgpu::PipelineLayout,
    pub sampler: wgpu::Sampler,
    pub textures: Slab<TextureSlot>,
    pub pipelines: Slab<PipelineSlot>,
}

pub struct TextureSlot {
    pub texture: wgpu::Texture,
    pub bind_group: wgpu::BindGroup,
    pub width: u32,
    pub height: u32,
    pub bytes_per_pixel: u32,
}

pub struct PipelineSlot {
    pub pipeline: wgpu::RenderPipeline,
}

/// Everything a window needs to be drawn into.
pub struct WindowTarget {
    pub surface: wgpu::Surface<'static>,
    pub config: wgpu::SurfaceConfiguration,
    pub globals: wgpu::Buffer,
    pub globals_bind_group: wgpu::BindGroup,
    pub vertex_buffer: Option<wgpu::Buffer>,
    pub frame: Option<Frame>,
    /// Save the next finished frame as a PNG here (`lg_window_capture`).
    pub capture: Option<String>,
}

/// A frame being recorded between `lg_frame_begin` and `lg_frame_end`.
pub struct Frame {
    pub texture: wgpu::SurfaceTexture,
    pub clear: wgpu::Color,
    pub vertices: Vec<u8>,
    pub draws: Vec<DrawCommand>,
    pub scissor: Option<[u32; 4]>,
}

pub struct Readback {
    buffer: wgpu::Buffer,
    width: u32,
    height: u32,
    row: u32,
    format: wgpu::TextureFormat,
}

pub struct DrawCommand {
    pub pipeline: u32,
    pub texture: u32,
    pub byte_offset: u64,
    pub byte_len: u64,
    pub vertex_count: u32,
    pub scissor: Option<[u32; 4]>,
}

impl Gpu {
    /// Creates the device. Called when the first window exists, because the adapter
    /// must be able to present to that window's surface.
    pub fn new(instance: wgpu::Instance, surface: &wgpu::Surface<'_>) -> Result<Self, String> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|e| format!("no GPU adapter: {e}"))?;

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("lumigfx"),
            ..Default::default()
        }))
        .map_err(|e| format!("cannot open GPU device: {e}"))?;

        // A non-sRGB format keeps colours exactly as written (like CSS); the xore side
        // works with plain 0..1 sRGB values.
        let caps = surface.get_capabilities(&adapter);
        // Prefer plain 8-bit formats: predictable everywhere (captures, blending).
        let preferred = [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm];
        let surface_format = preferred
            .into_iter()
            .find(|f| caps.formats.contains(f))
            .or_else(|| caps.formats.iter().copied().find(|f| !f.is_srgb()))
            .unwrap_or(caps.formats[0]);

        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lumigfx globals"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lumigfx texture"),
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
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("lumigfx"),
            bind_group_layouts: &[Some(&globals_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("lumigfx linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            surface_format,
            globals_layout,
            texture_layout,
            pipeline_layout,
            sampler,
            textures: Slab::default(),
            pipelines: Slab::default(),
        })
    }

    pub fn create_target(&self, window: Arc<Window>) -> Result<WindowTarget, String> {
        let surface = self
            .instance
            .create_surface(window.clone())
            .map_err(|e| format!("cannot create surface: {e}"))?;
        self.create_target_for_surface(surface, &window)
    }

    pub fn create_target_for_surface(
        &self,
        surface: wgpu::Surface<'static>,
        window: &Window,
    ) -> Result<WindowTarget, String> {
        let size = window.inner_size();
        let caps = surface.get_capabilities(&self.adapter);
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else {
            caps.alpha_modes[0]
        };
        // COPY_SRC lets `lg_window_capture` read frames back, where the platform allows it.
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | (caps.usages & wgpu::TextureUsages::COPY_SRC);
        // Mailbox: a finished frame replaces the waiting one, so presenting never blocks
        // the UI thread (which also drives the web engine) and input shows up on the
        // next refresh. The caller paces frames itself (lg_window_refresh_hz). Fifo
        // (classic vsync) where Mailbox is missing.
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::AutoVsync
        };
        let config = wgpu::SurfaceConfiguration {
            usage,
            format: self.surface_format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            // One frame in flight: less queued work between input and screen.
            desired_maximum_frame_latency: 1,
            alpha_mode,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&self.device, &config);

        let globals = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lumigfx globals"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lumigfx globals"),
            layout: &self.globals_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }],
        });
        Ok(WindowTarget {
            surface,
            config,
            globals,
            globals_bind_group,
            vertex_buffer: None,
            frame: None,
            capture: None,
        })
    }

    pub fn resize_target(&self, target: &mut WindowTarget, width: u32, height: u32) {
        target.config.width = width.max(1);
        target.config.height = height.max(1);
        target.surface.configure(&self.device, &target.config);
    }

    pub fn create_texture(&mut self, width: u32, height: u32, fmt: u32) -> Result<u32, String> {
        let (format, bytes_per_pixel) = match fmt {
            format::RGBA8 => (wgpu::TextureFormat::Rgba8Unorm, 4),
            format::R8 => (wgpu::TextureFormat::R8Unorm, 1),
            other => return Err(format!("unknown texture format {other}")),
        };
        let max = self.device.limits().max_texture_dimension_2d;
        if width == 0 || height == 0 || width > max || height > max {
            return Err(format!("texture size {width}x{height} is out of range (max {max})"));
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lumigfx texture"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lumigfx texture"),
            layout: &self.texture_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        Ok(self.textures.insert(TextureSlot { texture, bind_group, width, height, bytes_per_pixel }))
    }

    /// Uploads a rectangle of pixels. `data` must hold `bytes_per_row * height` bytes.
    pub fn write_texture(
        &self,
        id: u32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        data: &[u8],
        bytes_per_row: u32,
    ) -> Result<(), String> {
        let slot = self.textures.get(id).ok_or("unknown texture")?;
        if x + width > slot.width || y + height > slot.height {
            return Err("texture write outside the texture".into());
        }
        if bytes_per_row < width * slot.bytes_per_pixel {
            return Err("bytes_per_row is smaller than one row of pixels".into());
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &slot.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        Ok(())
    }

    /// `layout` lists vertex attributes in order, separated by spaces or commas:
    /// `f32`, `f32x2`, `f32x3`, `f32x4`, `u32`, `unorm8x4`. Locations are 0, 1, 2…
    pub fn create_pipeline(&mut self, wgsl: &str, layout: &str) -> Result<u32, String> {
        let mut attributes = Vec::new();
        let mut offset = 0u64;
        for (location, token) in layout
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|t| !t.is_empty())
            .enumerate()
        {
            let format = match token {
                "f32" => wgpu::VertexFormat::Float32,
                "f32x2" => wgpu::VertexFormat::Float32x2,
                "f32x3" => wgpu::VertexFormat::Float32x3,
                "f32x4" => wgpu::VertexFormat::Float32x4,
                "u32" => wgpu::VertexFormat::Uint32,
                "unorm8x4" => wgpu::VertexFormat::Unorm8x4,
                other => return Err(format!("unknown vertex attribute `{other}`")),
            };
            attributes.push(wgpu::VertexAttribute { format, offset, shader_location: location as u32 });
            offset += format.size();
        }
        if attributes.is_empty() {
            return Err("vertex layout is empty".into());
        }

        let error_scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lumigfx shader"),
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });
        let pipeline = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("lumigfx pipeline"),
            layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: offset,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: self.surface_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        if let Some(error) = pollster::block_on(error_scope.pop()) {
            return Err(format!("shader error: {error}"));
        }
        Ok(self.pipelines.insert(PipelineSlot { pipeline }))
    }

    /// Returns false when there is nothing to draw into right now (minimised window,
    /// surface being recreated); the caller simply skips the frame.
    pub fn begin_frame(&self, target: &mut WindowTarget, clear: wgpu::Color, time: f32, scale: f32) -> bool {
        if target.frame.is_some() {
            return true;
        }
        let texture = match target.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                target.surface.configure(&self.device, &target.config);
                return false;
            }
            _ => return false,
        };
        let globals = [target.config.width as f32, target.config.height as f32, scale, time];
        let bytes: Vec<u8> = globals.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.queue.write_buffer(&target.globals, 0, &bytes);
        target.frame = Some(Frame { texture, clear, vertices: Vec::new(), draws: Vec::new(), scissor: None });
        true
    }

    pub fn end_frame(&self, target: &mut WindowTarget, window: &Window) {
        let Some(frame) = target.frame.take() else { return };

        let needed = frame.vertices.len() as u64;
        if needed > 0 {
            let too_small = target.vertex_buffer.as_ref().map_or(true, |b| b.size() < needed);
            if too_small {
                target.vertex_buffer = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("lumigfx vertices"),
                    size: needed.next_power_of_two().max(64 * 1024),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            self.queue.write_buffer(target.vertex_buffer.as_ref().unwrap(), 0, &frame.vertices);
        }

        let view = frame.texture.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("lumigfx frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(frame.clear), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_bind_group(0, &target.globals_bind_group, &[]);
            let (width, height) = (target.config.width, target.config.height);
            for draw in &frame.draws {
                let (Some(pipeline), Some(texture)) = (self.pipelines.get(draw.pipeline), self.textures.get(draw.texture))
                else {
                    continue; // resource destroyed mid-frame: skip instead of crashing
                };
                let [x, y, w, h] = clamp_scissor(draw.scissor, width, height);
                if w == 0 || h == 0 {
                    continue;
                }
                pass.set_scissor_rect(x, y, w, h);
                pass.set_pipeline(&pipeline.pipeline);
                pass.set_bind_group(1, &texture.bind_group, &[]);
                let buffer = target.vertex_buffer.as_ref().unwrap();
                pass.set_vertex_buffer(0, buffer.slice(draw.byte_offset..draw.byte_offset + draw.byte_len));
                pass.draw(0..draw.vertex_count, 0..1);
            }
        }
        let capture = target.capture.take().map(|path| (path, self.copy_out(&mut encoder, &frame.texture.texture)));
        self.queue.submit([encoder.finish()]);
        if let Some((path, readback)) = capture {
            if let Err(e) = self.save_png(readback, &path) {
                eprintln!("lumigfx: capture failed: {e}");
            }
        }
        window.pre_present_notify();
        self.queue.present(frame.texture);
    }

    /// Records a copy of `texture` into a mappable buffer.
    fn copy_out(&self, encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture) -> Readback {
        let (width, height) = (texture.width(), texture.height());
        // Rows in a texture→buffer copy must be aligned to 256 bytes.
        let row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lumigfx capture"),
            size: (row * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(height) },
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        Readback { buffer, width, height, row, format: texture.format() }
    }

    fn save_png(&self, readback: Readback, path: &str) -> Result<(), String> {
        let slice = readback.buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.device
            .poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(std::time::Duration::from_secs(5)) })
            .map_err(|e| e.to_string())?;
        let data = slice.get_mapped_range().map_err(|e| format!("{e:?}"))?;
        let bgra = matches!(readback.format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb);
        let mut pixels = Vec::with_capacity((readback.width * readback.height * 4) as usize);
        for y in 0..readback.height {
            let start = (y * readback.row) as usize;
            for px in data[start..start + (readback.width * 4) as usize].chunks_exact(4) {
                let (r, g, b, a) = if bgra { (px[2], px[1], px[0], px[3]) } else { (px[0], px[1], px[2], px[3]) };
                // The frame is premultiplied (transparent windows); PNG wants straight alpha.
                let straight = |c: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
                pixels.extend_from_slice(&[straight(r), straight(g), straight(b), a]);
            }
        }
        drop(data);
        readback.buffer.unmap();
        image::save_buffer(path, &pixels, readback.width, readback.height, image::ExtendedColorType::Rgba8)
            .map_err(|e| e.to_string())
    }
}

fn clamp_scissor(scissor: Option<[u32; 4]>, width: u32, height: u32) -> [u32; 4] {
    match scissor {
        None => [0, 0, width, height],
        Some([x, y, w, h]) => {
            let x0 = x.min(width);
            let y0 = y.min(height);
            let x1 = x.saturating_add(w).min(width);
            let y1 = y.saturating_add(h).min(height);
            [x0, y0, x1 - x0, y1 - y0]
        }
    }
}
