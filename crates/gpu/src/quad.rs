//! Pipeline'lar, shader yükleme, instance yapıları ve dinamik tamponlar.

pub(crate) const RECT_STRIDE: usize = 48;
pub(crate) const IMAGE_STRIDE: usize = 36;
pub(crate) const GLYPH_STRIDE: usize = 48;

#[derive(Debug, Clone, Copy)]
pub(crate) struct RectInstance {
    pub(crate) pos: [f32; 2],
    pub(crate) size: [f32; 2],
    pub(crate) color: [f32; 4],
    /// `0.0` = düz dikdörtgen, `1.0` = undercurl dalgası.
    pub(crate) kind: f32,
    pub(crate) thickness: f32,
    pub(crate) phase_origin: f32,
    pub(crate) period: f32,
}

impl RectInstance {
    pub(crate) fn solid(x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) -> Self {
        Self {
            pos: [x, y],
            size: [w, h],
            color,
            kind: 0.0,
            thickness: 0.0,
            phase_origin: 0.0,
            period: 1.0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn undercurl(
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: [f32; 4],
        thickness: f32,
        phase_origin: f32,
        period: f32,
    ) -> Self {
        Self {
            pos: [x, y],
            size: [w, h],
            color,
            kind: 1.0,
            thickness,
            phase_origin,
            period,
        }
    }

    pub(crate) fn with_offset(mut self, dx: f32, dy: f32) -> Self {
        self.pos[0] += dx;
        self.pos[1] += dy;
        self.phase_origin += dx;
        self
    }

    pub(crate) fn write_bytes(&self, out: &mut Vec<u8>) {
        for v in [
            self.pos[0],
            self.pos[1],
            self.size[0],
            self.size[1],
            self.color[0],
            self.color[1],
            self.color[2],
            self.color[3],
            self.kind,
            self.thickness,
            self.phase_origin,
            self.period,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ImageInstance {
    pub(crate) pos: [f32; 2],
    pub(crate) size: [f32; 2],
    pub(crate) uv_min: [f32; 2],
    pub(crate) uv_max: [f32; 2],
    /// `0.0` = Opaque, `1.0` = Straight, `2.0` = Premultiplied.
    pub(crate) mode: f32,
}

impl ImageInstance {
    pub(crate) fn write_bytes(&self, out: &mut Vec<u8>) {
        for v in [
            self.pos[0],
            self.pos[1],
            self.size[0],
            self.size[1],
            self.uv_min[0],
            self.uv_min[1],
            self.uv_max[0],
            self.uv_max[1],
            self.mode,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct GlyphInstance {
    pub(crate) pos: [f32; 2],
    pub(crate) size: [f32; 2],
    pub(crate) uv_px_min: [f32; 2],
    pub(crate) uv_px_max: [f32; 2],
    pub(crate) color: [f32; 4],
}

impl GlyphInstance {
    pub(crate) fn with_offset(mut self, dx: f32, dy: f32) -> Self {
        self.pos[0] += dx;
        self.pos[1] += dy;
        self
    }

    pub(crate) fn write_bytes(&self, out: &mut Vec<u8>) {
        for v in [
            self.pos[0],
            self.pos[1],
            self.size[0],
            self.size[1],
            self.uv_px_min[0],
            self.uv_px_min[1],
            self.uv_px_max[0],
            self.uv_px_max[1],
            self.color[0],
            self.color[1],
            self.color[2],
            self.color[3],
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
}

pub(crate) struct GrowableBuffer {
    pub(crate) buffer: wgpu::Buffer,
    capacity: usize,
    label: &'static str,
}

impl GrowableBuffer {
    pub(crate) fn new(device: &wgpu::Device, label: &'static str, initial_bytes: usize) -> Self {
        let cap = initial_bytes.max(64).next_multiple_of(4);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: cap as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            capacity: cap,
            label,
        }
    }

    pub(crate) fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if bytes.len() > self.capacity {
            let next_cap = bytes.len().max(self.capacity * 2).next_multiple_of(256);
            self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size: next_cap as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.capacity = next_cap;
        }
        queue.write_buffer(&self.buffer, 0, bytes);
    }
}

pub(crate) struct GpuPipelines {
    globals_buf: wgpu::Buffer,
    pub(crate) globals_bg: wgpu::BindGroup,
    pub(crate) tex_bgl: wgpu::BindGroupLayout,
    pub(crate) image_sampler: wgpu::Sampler,
    pub(crate) glyph_sampler: wgpu::Sampler,
    pub(crate) rect_pipeline: wgpu::RenderPipeline,
    pub(crate) image_pipeline: wgpu::RenderPipeline,
    pub(crate) glyph_mask_pipeline: wgpu::RenderPipeline,
    pub(crate) glyph_color_pipeline: wgpu::RenderPipeline,
}

impl GpuPipelines {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nvgui shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nvgui globals"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let globals_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nvgui globals bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let globals_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nvgui globals bg"),
            layout: &globals_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals_buf.as_entire_binding(),
            }],
        });

        let tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nvgui tex bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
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

        let image_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("nvgui image sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let glyph_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("nvgui glyph sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let rect_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nvgui rect layout"),
            bind_group_layouts: &[Some(&globals_bgl)],
            immediate_size: 0,
        });
        let tex_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nvgui tex layout"),
            bind_group_layouts: &[Some(&globals_bgl), Some(&tex_bgl)],
            immediate_size: 0,
        });

        let rect_attrs = [
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 8,
                shader_location: 1,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 16,
                shader_location: 2,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32,
                offset: 32,
                shader_location: 3,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32,
                offset: 36,
                shader_location: 4,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32,
                offset: 40,
                shader_location: 5,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32,
                offset: 44,
                shader_location: 6,
            },
        ];

        let image_attrs = [
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 8,
                shader_location: 1,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 16,
                shader_location: 2,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 24,
                shader_location: 3,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32,
                offset: 32,
                shader_location: 4,
            },
        ];

        let glyph_attrs = [
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 8,
                shader_location: 1,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 16,
                shader_location: 2,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 24,
                shader_location: 3,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 32,
                shader_location: 4,
            },
        ];

        let rect_pipeline = make_pipeline(
            device,
            "nvgui rect pipeline",
            &rect_layout,
            &shader,
            "vs_rect",
            "fs_rect",
            RECT_STRIDE as u64,
            &rect_attrs,
            format,
        );
        let image_pipeline = make_pipeline(
            device,
            "nvgui image pipeline",
            &tex_layout,
            &shader,
            "vs_image",
            "fs_image",
            IMAGE_STRIDE as u64,
            &image_attrs,
            format,
        );
        let glyph_mask_pipeline = make_pipeline(
            device,
            "nvgui glyph mask pipeline",
            &tex_layout,
            &shader,
            "vs_glyph_mask",
            "fs_glyph_mask",
            GLYPH_STRIDE as u64,
            &glyph_attrs,
            format,
        );
        let glyph_color_pipeline = make_pipeline(
            device,
            "nvgui glyph color pipeline",
            &tex_layout,
            &shader,
            "vs_glyph_color",
            "fs_glyph_color",
            GLYPH_STRIDE as u64,
            &glyph_attrs,
            format,
        );

        Self {
            globals_buf,
            globals_bg,
            tex_bgl,
            image_sampler,
            glyph_sampler,
            rect_pipeline,
            image_pipeline,
            glyph_mask_pipeline,
            glyph_color_pipeline,
        }
    }

    pub(crate) fn update_globals(
        &self,
        queue: &wgpu::Queue,
        viewport: [f32; 2],
        mask_atlas: [f32; 2],
        color_atlas: [f32; 2],
    ) {
        let mut bytes = [0u8; 32];
        let vals = [
            viewport[0],
            viewport[1],
            mask_atlas[0],
            mask_atlas[1],
            color_atlas[0],
            color_atlas[1],
            0.0,
            0.0,
        ];
        for (i, v) in vals.into_iter().enumerate() {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        queue.write_buffer(&self.globals_buf, 0, &bytes);
    }
}

#[allow(clippy::too_many_arguments)]
fn make_pipeline(
    device: &wgpu::Device,
    label: &'static str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    vs_entry: &'static str,
    fs_entry: &'static str,
    array_stride: u64,
    attributes: &[wgpu::VertexAttribute],
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vs_entry),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fs_entry),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}
