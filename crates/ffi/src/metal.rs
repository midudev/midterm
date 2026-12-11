//! Metal: lo que pasa memoria entre la CPU y la GPU, comprobado antes de mandarlo.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLBuffer, MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder,
    MTLRenderPassColorAttachmentDescriptor, MTLRenderPassDescriptor, MTLRenderPipelineColorAttachmentDescriptor,
    MTLRenderPipelineDescriptor, MTLSize, MTLTexture, MTLTextureDescriptor,
};

type Texture = ProtocolObject<dyn MTLTexture>;
type Buffer = ProtocolObject<dyn MTLBuffer>;
type Encoder = ProtocolObject<dyn MTLRenderCommandEncoder>;

/// Bytes por píxel de los formatos que se pasan por la CPU.
fn bytes_per_pixel(format: MTLPixelFormat) -> usize {
    match format {
        MTLPixelFormat::R8Unorm => 1,
        MTLPixelFormat::RGBA8Unorm | MTLPixelFormat::BGRA8Unorm => 4,
        f => panic!("formato de textura sin tamaño conocido: {f:?}"),
    }
}

/// La zona `x, y, w, h` de la textura; comprueba que cabe y que `len` bytes la cubren.
fn region(tex: &Texture, [x, y, w, h]: [usize; 4], len: usize) -> (MTLRegion, usize) {
    // Con `checked_*`: en release no hay comprobación de desbordamiento, y una cuenta que diera
    // la vuelta pasaría los `assert` y Metal leería o escribiría fuera.
    let fits = |a: usize, b: usize, max: usize| a.checked_add(b).is_some_and(|end| end <= max);
    assert!(fits(x, w, tex.width()) && fits(y, h, tex.height()), "zona fuera de la textura");
    let row = w.checked_mul(bytes_per_pixel(tex.pixelFormat())).expect("zona demasiado grande");
    assert!(row.checked_mul(h).is_some_and(|need| len >= need), "faltan bytes para la zona");
    (MTLRegion { origin: MTLOrigin { x, y, z: 0 }, size: MTLSize { width: w, height: h, depth: 1 } }, row)
}

/// Copia `data` (filas seguidas, de arriba abajo) a la zona `x, y, w, h` de la textura.
pub fn write_texture(tex: &Texture, zone: [usize; 4], data: &[u8]) {
    let (region, row) = region(tex, zone, data.len());
    if row == 0 || zone[3] == 0 {
        return;
    }
    let bytes = NonNull::from(data).cast::<c_void>();
    // SAFETY: `region` comprueba que la zona cabe en la textura y que `data` la cubre entera.
    unsafe { tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, bytes, row) };
}

/// Copia la zona `x, y, w, h` de la textura a `out` (filas seguidas, de arriba abajo).
pub fn read_texture(tex: &Texture, zone: [usize; 4], out: &mut [u8]) {
    let (region, row) = region(tex, zone, out.len());
    if row == 0 || zone[3] == 0 {
        return;
    }
    let bytes = NonNull::from(out).cast::<c_void>();
    // SAFETY: como en `write_texture`: la zona cabe y `out` tiene sitio para ella.
    unsafe { tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(bytes, row, region, 0) };
}

/// Descriptor de una textura 2D sin mipmaps.
pub fn texture_descriptor(format: MTLPixelFormat, w: usize, h: usize) -> Retained<MTLTextureDescriptor> {
    // SAFETY: un constructor sin punteros; Metal valida el formato y el tamaño al crear la textura.
    unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, w, h, false) }
}

/// El primer destino de color de un pipeline (el único que se usa).
pub fn pipeline_color(desc: &MTLRenderPipelineDescriptor) -> Retained<MTLRenderPipelineColorAttachmentDescriptor> {
    // SAFETY: el índice 0 siempre existe (hay 8).
    unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) }
}

/// El primer destino de color de una pasada (el único que se usa).
pub fn pass_color(pass: &MTLRenderPassDescriptor) -> Retained<MTLRenderPassColorAttachmentDescriptor> {
    // SAFETY: el índice 0 siempre existe (hay 8).
    unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) }
}

/// Índices de los argumentos que tiene un shader (`[[buffer(n)]]`, `[[texture(n)]]`).
const MAX_INDEX: usize = 31;

/// Copia `data` a los argumentos del shader de vértices (`[[buffer(index)]]`).
pub fn set_vertex_bytes(enc: &Encoder, data: &[f32], index: usize) {
    assert!(index <= MAX_INDEX && !data.is_empty() && data.len() * 4 <= 4096, "argumentos fuera de rango");
    let bytes = NonNull::from(data).cast::<c_void>();
    // SAFETY: Metal copia `len` bytes de `data` ahora mismo; el índice es válido.
    unsafe { enc.setVertexBytes_length_atIndex(bytes, std::mem::size_of_val(data), index) };
}

/// Enlaza una textura al shader de fragmentos (`[[texture(index)]]`).
pub fn set_fragment_texture(enc: &Encoder, tex: &Texture, index: usize) {
    assert!(index <= MAX_INDEX, "textura fuera de rango");
    // SAFETY: el índice es válido.
    unsafe { enc.setFragmentTexture_atIndex(Some(tex), index) };
}

/// Dibuja `n` instancias (tiras de 4 vértices) cuyos datos, `stride` bytes cada una, lee el
/// shader de vértices del buffer desde el byte `offset` (`[[buffer(index)]]`).
pub fn draw_instances(enc: &Encoder, buf: &Buffer, offset: usize, stride: usize, n: usize, index: usize) {
    let end = stride.checked_mul(n).and_then(|len| len.checked_add(offset));
    assert!(index <= MAX_INDEX && end.is_some_and(|end| end <= buf.length()), "instancias fuera del buffer");
    // SAFETY: el índice es válido y las `n` instancias que lee el shader caben en el buffer.
    unsafe {
        enc.setVertexBuffer_offset_atIndex(Some(buf), offset, index);
        enc.drawPrimitives_vertexStart_vertexCount_instanceCount(MTLPrimitiveType::TriangleStrip, 0, 4, n);
    }
}

/// Copia `data` al buffer a partir del byte `offset`.
pub fn write_buffer_f32(buf: &Buffer, offset: usize, data: &[f32]) {
    let len = std::mem::size_of_val(data);
    assert!(offset.checked_add(len).is_some_and(|end| end <= buf.length()), "fuera del buffer");
    let base = buf.contents().cast::<u8>();
    // SAFETY: el buffer tiene `length` bytes accesibles desde la CPU y la copia cabe en él.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), base.as_ptr().add(offset), len) };
}
