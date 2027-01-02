//! Metal: bounds-checked helpers for transferring memory between CPU and GPU.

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

/// Bytes per pixel for formats transferred through the CPU.
fn bytes_per_pixel(format: MTLPixelFormat) -> usize {
    match format {
        MTLPixelFormat::R8Unorm => 1,
        MTLPixelFormat::RGBA8Unorm | MTLPixelFormat::BGRA8Unorm => 4,
        f => panic!("formato de textura sin tamaño conocido: {f:?}"),
    }
}

/// Region `x, y, w, h` of the texture; verifies it fits and that `len` bytes cover it.
fn region(tex: &Texture, [x, y, w, h]: [usize; 4], len: usize) -> (MTLRegion, usize) {
    // Use `checked_*`: release builds don't check overflow, and a wrapping calculation could pass
    // the asserts and let Metal read or write out of bounds.
    let fits = |a: usize, b: usize, max: usize| a.checked_add(b).is_some_and(|end| end <= max);
    assert!(fits(x, w, tex.width()) && fits(y, h, tex.height()), "zona fuera de la textura");
    let row = w.checked_mul(bytes_per_pixel(tex.pixelFormat())).expect("zona demasiado grande");
    assert!(row.checked_mul(h).is_some_and(|need| len >= need), "faltan bytes para la zona");
    (MTLRegion { origin: MTLOrigin { x, y, z: 0 }, size: MTLSize { width: w, height: h, depth: 1 } }, row)
}

/// Copies `data` (contiguous rows, top to bottom) into region `x, y, w, h` of the texture.
pub fn write_texture(tex: &Texture, zone: [usize; 4], data: &[u8]) {
    let (region, row) = region(tex, zone, data.len());
    if row == 0 || zone[3] == 0 {
        return;
    }
    let bytes = NonNull::from(data).cast::<c_void>();
    // SAFETY: `region` verifies the area fits inside the texture and `data` covers it completely.
    unsafe { tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, bytes, row) };
}

/// Copies region `x, y, w, h` of the texture into `out` (contiguous rows, top to bottom).
pub fn read_texture(tex: &Texture, zone: [usize; 4], out: &mut [u8]) {
    let (region, row) = region(tex, zone, out.len());
    if row == 0 || zone[3] == 0 {
        return;
    }
    let bytes = NonNull::from(out).cast::<c_void>();
    // SAFETY: same as `write_texture`: the region fits and `out` has enough space for it.
    unsafe { tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(bytes, row, region, 0) };
}

/// Descriptor for a 2D texture without mipmaps.
pub fn texture_descriptor(format: MTLPixelFormat, w: usize, h: usize) -> Retained<MTLTextureDescriptor> {
    // SAFETY: pointer-free constructor; Metal validates format and size when creating the texture.
    unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, w, h, false) }
}

/// First color attachment of a render pipeline (the only one used).
pub fn pipeline_color(desc: &MTLRenderPipelineDescriptor) -> Retained<MTLRenderPipelineColorAttachmentDescriptor> {
    // SAFETY: index 0 always exists (there are 8).
    unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) }
}

/// First color attachment of a render pass (the only one used).
pub fn pass_color(pass: &MTLRenderPassDescriptor) -> Retained<MTLRenderPassColorAttachmentDescriptor> {
    // SAFETY: index 0 always exists (there are 8).
    unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) }
}

/// Maximum argument index available to a shader (`[[buffer(n)]]`, `[[texture(n)]]`).
const MAX_INDEX: usize = 31;

/// Copies `data` into the vertex shader's arguments (`[[buffer(index)]]`).
pub fn set_vertex_bytes(enc: &Encoder, data: &[f32], index: usize) {
    assert!(index <= MAX_INDEX && !data.is_empty() && data.len() * 4 <= 4096, "argumentos fuera de rango");
    let bytes = NonNull::from(data).cast::<c_void>();
    // SAFETY: Metal copies `len` bytes from `data` immediately; `index` is in range.
    unsafe { enc.setVertexBytes_length_atIndex(bytes, std::mem::size_of_val(data), index) };
}

/// Binds a texture to the fragment shader (`[[texture(index)]]`).
pub fn set_fragment_texture(enc: &Encoder, tex: &Texture, index: usize) {
    assert!(index <= MAX_INDEX, "textura fuera de rango");
    // SAFETY: `index` is in range.
    unsafe { enc.setFragmentTexture_atIndex(Some(tex), index) };
}

/// Draws `n` instances (4-vertex triangle strips) whose per-instance data (`stride` bytes each)
/// is read by the vertex shader from `buf` starting at byte `offset` (`[[buffer(index)]]`).
pub fn draw_instances(enc: &Encoder, buf: &Buffer, offset: usize, stride: usize, n: usize, index: usize) {
    let end = stride.checked_mul(n).and_then(|len| len.checked_add(offset));
    assert!(index <= MAX_INDEX && end.is_some_and(|end| end <= buf.length()), "instancias fuera del buffer");
    // SAFETY: `index` is valid and all `n` instances read by the shader fit within `buf`.
    unsafe {
        enc.setVertexBuffer_offset_atIndex(Some(buf), offset, index);
        enc.drawPrimitives_vertexStart_vertexCount_instanceCount(MTLPrimitiveType::TriangleStrip, 0, 4, n);
    }
}

/// Copies `data` into the buffer starting at byte `offset`.
pub fn write_buffer_f32(buf: &Buffer, offset: usize, data: &[f32]) {
    let len = std::mem::size_of_val(data);
    assert!(offset.checked_add(len).is_some_and(|end| end <= buf.length()), "fuera del buffer");
    let base = buf.contents().cast::<u8>();
    // SAFETY: the buffer has `length` CPU-accessible bytes and the copy fits within it.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), base.as_ptr().add(offset), len) };
}
