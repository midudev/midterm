//! Vulkan mediante wgpu. Dispositivo y pipelines compartidos entre ventanas; las texturas
//! y el buffer de instancias pertenecen a cada ventana. Solo las capturas esperan a la GPU.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use wgpu::{BufferUsages, TextureFormat, TextureUsages};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::renderer::{Atlas, Frame, Glyphs, Sprites, GLYPH_STRIDE, L_CURSOR, RECT_STRIDE};

type Surface = wgpu::Surface<'static>;

struct Shared {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    failed: Arc<AtomicBool>,
    format: TextureFormat,
    rect: wgpu::RenderPipeline,
    glyph: wgpu::RenderPipeline,
    nearest: wgpu::Sampler,
    linear: wgpu::Sampler,
}

thread_local! {
    static SHARED: RefCell<Weak<Shared>> = const { RefCell::new(Weak::new()) };
}

impl Shared {
    fn open(window: &Arc<Window>, force: bool) -> Option<(Rc<Self>, Surface)> {
        if let Some(shared) = SHARED.with_borrow(Weak::upgrade) {
            let surface = shared.instance.create_surface(window.clone()).ok()?;
            return (!shared.failed() && shared.adapter.is_surface_supported(&surface)).then_some((shared, surface));
        }

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance.create_surface(window.clone()).ok()?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            power_preference: wgpu::PowerPreference::LowPower,
            ..Default::default()
        }))
        .ok()?;
        let info = adapter.get_info();
        // En una VM, pasar por Vulkan emulado cuesta más que pintar las baldosas directamente.
        if !force && info.device_type == wgpu::DeviceType::Cpu {
            return None;
        }
        let format = surface
            .get_capabilities(&adapter)
            .formats
            .into_iter()
            .find(|f| matches!(f, TextureFormat::Bgra8Unorm | TextureFormat::Rgba8Unorm))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .ok()?;
        let failed = Arc::new(AtomicBool::new(false));
        let lost = failed.clone();
        device.set_device_lost_callback(move |_, _| lost.store(true, Ordering::Relaxed));
        let error = failed.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            if !error.swap(true, Ordering::Relaxed) {
                elog!("midterm: wgpu: {e}");
            }
        }));
        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let pipeline = |vs, fs, stride: usize, attributes: &[wgpu::VertexAttribute]| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(vs),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: (stride * 4) as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let rect = pipeline(
            "rect_vs",
            "rect_fs",
            RECT_STRIDE,
            &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32],
        );
        let glyph = pipeline(
            "glyph_vs",
            "glyph_fs",
            GLYPH_STRIDE,
            &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x2],
        );
        let nearest = device.create_sampler(&Default::default());
        let linear = device.create_sampler(&wgpu::SamplerDescriptor {
            min_filter: wgpu::FilterMode::Linear,
            mag_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shared = Rc::new(Self { instance, adapter, device, queue, failed, format, rect, glyph, nearest, linear });
        if shared.failed() {
            return None;
        }
        if force {
            elog!("midterm: wgpu Vulkan ({})", info.name);
        }
        SHARED.with_borrow_mut(|s| *s = Rc::downgrade(&shared));
        Some((shared, surface))
    }

    fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    fn texture(&self, width: u32, height: u32, format: TextureFormat) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent(width, height),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }

    // Los glifos nuevos se añaden por filas. Agrupar las altas de una fila ahorra una
    // asignación de staging y una copia de GPU por carácter, incluso al cambiar de fuente.
    fn atlas(&self, src: &mut Atlas, dst: &mut Option<wgpu::Texture>) -> bool {
        let new = dst.is_none() || src.dirty.is_none();
        let size = src.size as u32;
        let bpp = src.bpp();
        let stride = src.size as usize * bpp;
        if new {
            let format = if src.rgba { TextureFormat::Rgba8Unorm } else { TextureFormat::R8Unorm };
            *dst = Some(self.texture(size, size, format));
            src.dirty = Some(vec![[0, 0, size as usize, src.used_rows()]]);
        }
        let tex = dst.as_ref().unwrap();
        let dirty = src.dirty.as_mut().unwrap();
        let mut rows = dirty.drain(..).peekable();
        while let Some([x, y, mut w, mut h]) = rows.next() {
            while let Some(&[next, top, width, height]) = rows.peek() {
                if top != y {
                    break;
                }
                w = next + width - x;
                h = h.max(height);
                rows.next();
            }
            let offset = y * stride + x * bpp;
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d { x: x as u32, y: y as u32, z: 0 },
                    ..tex.as_image_copy()
                },
                &src.px[offset..offset + (h - 1) * stride + w * bpp],
                layout(stride as u32),
                extent(w as u32, h as u32),
            );
        }
        new
    }
}

fn extent(width: u32, height: u32) -> wgpu::Extent3d {
    wgpu::Extent3d { width, height, depth_or_array_layers: 1 }
}

fn layout(stride: u32) -> wgpu::TexelCopyBufferLayout {
    wgpu::TexelCopyBufferLayout { bytes_per_row: Some(stride), ..Default::default() }
}

pub(super) struct Gpu {
    /// Solo en Wayland: ver `new`.
    paced: Option<Arc<Window>>,
    surface: Surface,
    shared: Rc<Shared>,
    config: wgpu::SurfaceConfiguration,
    viewport: wgpu::Buffer,
    rect_group: wgpu::BindGroup,
    glyph_group: Option<wgpu::BindGroup>,
    mask: Option<wgpu::Texture>,
    color: Option<wgpu::Texture>,
    image: Option<(u64, wgpu::Texture)>,
    instances: Option<wgpu::Buffer>,
}

impl Gpu {
    /// Tras un fallo se sigue por CPU: softbuffer vale en la misma ventana.
    pub const KEEPS_WINDOW: bool = false;

    pub fn recover(_window: &Arc<Window>, _failures: u32) -> Option<Self> {
        None
    }

    pub fn new(window: &Arc<Window>, force: bool) -> Option<Self> {
        let (shared, surface) = Shared::open(window, force)?;
        let caps = surface.get_capabilities(&shared.adapter);
        if !caps.formats.contains(&shared.format) {
            return None;
        }
        let mut config = surface.get_default_config(&shared.adapter, 0, 0)?;
        config.format = shared.format;
        config.present_mode = wgpu::PresentMode::Fifo;
        // En Wayland, una ventana que no se ve (minimizada, en otro escritorio) no recibe avisos del
        // compositor, y con `Fifo` el segundo frame los espera sin plazo: se pararía la app entera,
        // con sus sesiones. Con `Mailbox` no se espera, y el ritmo lo pone winit con esos mismos
        // avisos (`pre_present_notify`). Todos los Vulkan de Wayland lo tienen.
        let wayland = window.window_handle().is_ok_and(|h| matches!(h.as_raw(), RawWindowHandle::Wayland(_)));
        if wayland && caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            config.present_mode = wgpu::PresentMode::Mailbox;
        }
        config.usage |= caps.usages & TextureUsages::COPY_SRC;
        let viewport = shared.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 8,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let rect_group = shared.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &shared.rect.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: viewport.as_entire_binding() }],
        });
        Some(Self {
            paced: wayland.then(|| window.clone()),
            surface,
            shared,
            config,
            viewport,
            rect_group,
            glyph_group: None,
            mask: None,
            color: None,
            image: None,
            instances: None,
        })
    }

    fn textures(&mut self, glyphs: &mut Glyphs, image: Option<&super::Image>) -> Option<()> {
        let gpu = &self.shared;
        let mask_changed = gpu.atlas(&mut glyphs.mask, &mut self.mask);
        let color_changed = gpu.atlas(&mut glyphs.color, &mut self.color);
        if let Some((key, w, h, px)) = image.filter(|(key, ..)| self.image.as_ref().is_none_or(|(k, _)| k != key)) {
            if *w.max(h) > gpu.device.limits().max_texture_dimension_2d as usize {
                return None;
            }
            let tex = gpu.texture(*w as u32, *h as u32, TextureFormat::Rgba8Unorm);
            gpu.queue.write_texture(tex.as_image_copy(), px, layout(*w as u32 * 4), tex.size());
            self.image = Some((*key, tex));
            self.glyph_group = None;
        }
        if mask_changed || color_changed || self.glyph_group.is_none() {
            use wgpu::BindingResource::{Sampler, TextureView};
            let mask = self.mask.as_ref()?.create_view(&Default::default());
            let color = self.color.as_ref()?.create_view(&Default::default());
            let image = self.image.as_ref().map(|(_, t)| t.create_view(&Default::default()));
            let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
            self.glyph_group = Some(gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &gpu.glyph.get_bind_group_layout(0),
                entries: &[
                    entry(0, self.viewport.as_entire_binding()),
                    entry(1, TextureView(&mask)),
                    entry(2, TextureView(&color)),
                    entry(3, TextureView(image.as_ref().unwrap_or(&color))),
                    entry(4, Sampler(&gpu.nearest)),
                    entry(5, Sampler(&gpu.linear)),
                ],
            }));
        }
        Some(())
    }

    // Un envío por frame. Copiamos los floats de Frame directamente al staging de wgpu.
    fn upload(&mut self, frame: &Frame, cursor: bool) -> Option<Counts> {
        let counts = counts(frame, cursor);
        let size = counts.iter().map(|(r, g)| (r * RECT_STRIDE + g * GLYPH_STRIDE) * 4).sum::<usize>() as u64;
        let Some(len) = wgpu::BufferSize::new(size) else { return Some(counts) };
        let gpu = &self.shared;
        if self.instances.as_ref().is_none_or(|b| b.size() < size) {
            let capacity = size.next_power_of_two();
            if capacity > gpu.device.limits().max_buffer_size {
                return None;
            }
            self.instances = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: capacity,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let mut staging = gpu.queue.write_buffer_with(self.instances.as_ref()?, 0, len)?;
        let mut offset = 0;
        let mut append = |data: &[f32]| {
            let bytes = bytemuck::cast_slice(data);
            staging.slice(offset..offset + bytes.len()).copy_from_slice(bytes);
            offset += bytes.len();
        };
        for (i, layer) in frame.layers.iter().enumerate() {
            if counts[i] == (0, 0) {
                continue;
            }
            append(&layer.rects);
            for r in frame.sprite_rects_in(i, Sprites::Now) {
                append(r);
            }
            append(&layer.glyphs);
        }
        debug_assert_eq!(offset as u64, size);
        Some(counts)
    }

    /// Some(false) pide reintentar el frame. None abandona Vulkan y repite por CPU.
    pub fn draw(
        &mut self,
        frame: &Frame,
        glyphs: &mut Glyphs,
        image: Option<&super::Image>,
        target: Target,
        capture: Option<&mut Vec<u8>>,
    ) -> Option<bool> {
        use wgpu::CurrentSurfaceTexture as Current;
        let Target { width, height, clear: [r, g, b, a], cursor } = target;
        let gpu = &self.shared;
        if gpu.failed() || width.max(height) > gpu.device.limits().max_texture_dimension_2d {
            return None;
        }
        if (width, height) != (self.config.width, self.config.height) {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&gpu.device, &self.config);
            if gpu.failed() {
                return None;
            }
            gpu.queue.write_buffer(&self.viewport, 0, bytemuck::cast_slice(&[width as f32, height as f32]));
        }
        let output = match self.surface.get_current_texture() {
            Current::Success(out) => out,
            Current::Suboptimal(out) => {
                self.config.width = 0;
                out
            },
            Current::Outdated => {
                self.config.width = 0;
                return Some(false);
            },
            Current::Timeout => return Some(false),
            Current::Occluded => return Some(true),
            Current::Lost | Current::Validation => return None,
        };

        self.textures(glyphs, image)?;
        let counts = self.upload(frame, cursor)?;
        let gpu = &self.shared;
        if gpu.failed() {
            return None;
        }
        let view = output.texture.create_view(&Default::default());
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: r.into(), g: g.into(), b: b.into(), a: a.into() }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            let mut offset = 0;
            for (rects, glyphs) in counts {
                for (n, stride, pipeline, group) in [
                    (rects, RECT_STRIDE, &gpu.rect, &self.rect_group),
                    (glyphs, GLYPH_STRIDE, &gpu.glyph, self.glyph_group.as_ref()?),
                ] {
                    if n == 0 {
                        continue;
                    }
                    let end = offset + (n * stride * 4) as u64;
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, group, &[]);
                    pass.set_vertex_buffer(0, self.instances.as_ref()?.slice(offset..end));
                    pass.draw(0..4, 0..n as u32);
                    offset = end;
                }
            }
        }

        let stride = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let readback = if capture.is_some() {
            if !self.config.usage.contains(TextureUsages::COPY_SRC) {
                return None;
            }
            let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(stride) * u64::from(height),
                usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                output.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo { buffer: &buf, layout: layout(stride) },
                extent(width, height),
            );
            Some(buf)
        } else {
            None
        };
        gpu.queue.submit([encoder.finish()]);
        if gpu.failed() {
            return None;
        }
        if let Some(window) = &self.paced {
            window.pre_present_notify();
        }
        gpu.queue.present(output);
        if let (Some(buf), Some(px)) = (readback, capture) {
            buf.map_async(wgpu::MapMode::Read, .., |_| {});
            gpu.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
            let data = buf.get_mapped_range(..).ok()?;
            px.clear();
            for row in data.chunks_exact(stride as usize) {
                px.extend_from_slice(&row[..width as usize * 4]);
            }
            if gpu.format == TextureFormat::Bgra8Unorm {
                for p in px.as_chunks_mut::<4>().0 {
                    p.swap(0, 2);
                }
            }
        }
        (!gpu.failed()).then_some(true)
    }
}

pub(super) struct Target {
    pub width: u32,
    pub height: u32,
    pub clear: [f32; 4],
    pub cursor: bool,
}

type Counts = [(usize, usize); crate::renderer::LAYERS];

fn counts(frame: &Frame, cursor: bool) -> Counts {
    std::array::from_fn(|i| {
        if i == L_CURSOR && !cursor {
            return (0, 0);
        }
        let layer = &frame.layers[i];
        let sprites = frame.sprite_rects_in(i, Sprites::Now).count();
        (layer.rects.len() / RECT_STRIDE + sprites, layer.glyphs.len() / GLYPH_STRIDE)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Color, renderer::L_UI};

    #[test]
    fn instances_include_only_current_sprite_and_visible_cursor() {
        let mut frame = Frame::new();
        let ink = Color::rgb(10, 20, 30);
        frame.rect(L_CURSOR, 0., 0., 2., 12., ink);
        frame.image(L_UI, 4., 4., 16., 16., 1.);
        frame.begin_sprite(L_UI, [0., 0., 20., 20.], 80, 1);
        for n in 1..=2 {
            frame.sprite_step();
            for x in 0..n {
                frame.sprite_rounded(x as f32, 0., 8., 8., 2., ink);
            }
        }
        assert_eq!(counts(&frame, true)[L_CURSOR], (1, 0));
        assert_eq!(counts(&frame, false)[L_CURSOR], (0, 0));
        assert_eq!(counts(&frame, false)[L_UI], (2, 1));
    }
}
