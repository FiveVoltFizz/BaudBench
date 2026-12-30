//! All traces are one kind of primitive: a line segment with round caps, drawn as
//! an instanced quad whose fragment shader computes the distance to the segment.
//! That gives exact anti-aliasing at any zoom and phosphor glow for free.

use egui::{Color32, Pos2, Rect};
use egui_wgpu::{CallbackResources, CallbackTrait, ScreenDescriptor, wgpu};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Segment {
    ends: [f32; 4],
    /// Half width in points, glow strength.
    shape: [f32; 2],
    color: [u8; 4],
}

const SHADER: &str = r#"
struct Globals { size: vec2f, pixels_per_point: f32, pad: f32 }
@group(0) @binding(0) var<uniform> g: Globals;

struct Out {
    @builtin(position) clip: vec4f,
    @location(0) p: vec2f,
    @location(1) @interpolate(flat) ends: vec4f,
    @location(2) @interpolate(flat) shape: vec2f,
    @location(3) @interpolate(flat) color: vec4f,
}

@vertex fn vs(@builtin(vertex_index) i: u32, @location(0) ends: vec4f, @location(1) shape: vec2f, @location(2) color: vec4f) -> Out {
    let a = ends.xy;
    let b = ends.zw;
    let d = b - a;
    let l = length(d);
    let u = select(vec2f(1.0, 0.0), d / max(l, 1e-6), l > 1e-6);
    let n = vec2f(-u.y, u.x);
    let r = shape.x + select(1.0, 7.0, shape.y > 0.0);
    let c = vec2f(f32(i & 1u), f32(i >> 1u));
    let p = mix(a - u * r, b + u * r, c.x) + n * r * (c.y * 2.0 - 1.0);
    var o: Out;
    o.clip = vec4f(p.x / g.size.x * 2.0 - 1.0, 1.0 - p.y / g.size.y * 2.0, 0.0, 1.0);
    o.p = p; o.ends = ends; o.shape = shape; o.color = color;
    return o;
}

@fragment fn fs(v: Out) -> @location(0) vec4f {
    let a = v.ends.xy;
    let ba = v.ends.zw - a;
    let pa = v.p - a;
    let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-9), 0.0, 1.0);
    let d = length(pa - ba * h) - v.shape.x;
    let core = clamp(0.5 - d * g.pixels_per_point, 0.0, 1.0);
    let glow = v.shape.y * exp(-max(d, 0.0) * 0.55) * smoothstep(7.0, 3.0, d);
    let k = max(core, glow) * v.color.a;
    return vec4f(v.color.rgb * k, k);
}
"#;

/// One frame's worth of traces.
#[derive(Default)]
pub struct Traces {
    segments: Vec<Segment>,
    origin: Pos2,
}

impl Traces {
    pub fn new(origin: Pos2) -> Self {
        Self { segments: vec![], origin }
    }
    pub fn line(&mut self, a: Pos2, b: Pos2, width: f32, color: Color32, glow: f32) {
        let (a, b) = (a - self.origin, b - self.origin);
        self.segments.push(Segment { ends: [a.x, a.y, b.x, b.y], shape: [width / 2.0, glow], color: color.to_srgba_unmultiplied() });
    }
    pub fn len(&self) -> usize {
        self.segments.len()
    }
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }
    /// Add to the paint list, using the GPU pipeline if [`install`] has run.
    pub fn paint(self, painter: &egui::Painter, rect: Rect, gpu: bool) {
        if gpu {
            painter.add(egui_wgpu::Callback::new_paint_callback(rect, Frame { segments: self.segments, size: rect.size() }));
            return;
        }
        let o = self.origin.to_vec2();
        painter.extend(self.segments.iter().map(|s| {
            let [r, g, b, a] = s.color;
            let stroke = egui::Stroke::new(s.shape[0] * 2.0, Color32::from_rgba_unmultiplied(r, g, b, a));
            egui::Shape::line_segment([Pos2::new(s.ends[0], s.ends[1]) + o, Pos2::new(s.ends[2], s.ends[3]) + o], stroke)
        }));
    }
}

struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
    globals: wgpu::Buffer,
    instances: wgpu::Buffer,
}

fn instance_buffer(device: &wgpu::Device, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("bbench traces"),
        size: bytes,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Create the pipeline once at start-up.
pub fn install(state: &egui_wgpu::RenderState) {
    let device = &state.device;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("bbench traces"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        }],
    });
    let globals = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 16,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &layout,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("bbench traces"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<Segment>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x2, 2 => Unorm8x4],
            })],
        },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: state.target_format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let instances = instance_buffer(device, 1 << 16);
    state.renderer.write().callback_resources.insert(Pipeline { pipeline, bind, globals, instances });
}

struct Frame {
    segments: Vec<Segment>,
    size: egui::Vec2,
}

impl CallbackTrait for Frame {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        res: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(p) = res.get_mut::<Pipeline>() {
            let bytes: &[u8] = bytemuck::cast_slice(&self.segments);
            if p.instances.size() < bytes.len() as u64 {
                p.instances = instance_buffer(device, (bytes.len() as u64).next_power_of_two());
            }
            queue.write_buffer(&p.instances, 0, bytes);
            queue.write_buffer(&p.globals, 0, bytemuck::cast_slice(&[self.size.x, self.size.y, screen.pixels_per_point, 0.0]));
        }
        vec![]
    }

    fn paint(&self, _: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, res: &CallbackResources) {
        if let Some(p) = res.get::<Pipeline>().filter(|_| !self.segments.is_empty()) {
            pass.set_pipeline(&p.pipeline);
            pass.set_bind_group(0, &p.bind, &[]);
            pass.set_vertex_buffer(0, p.instances.slice(..));
            pass.draw(0..4, 0..self.segments.len() as u32);
        }
    }
}
