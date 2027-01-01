//! Memoria de Direct3D. Las copias de textura empiezan en múltiplos de 512 bytes,
//! con filas de 256. Las instancias, en el mismo buffer, son contiguas.
use std::mem::ManuallyDrop;
use std::ptr;

use windows::core::Result;
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::{FORMAT, SAMPLE};

const MAX_BYTES: usize = 512 * 1024 * 1024;
const MAX_SIDE: usize = 16384;

pub(super) fn check_size(width: usize, height: usize) -> Result<()> {
    if width == 0 || height == 0 || width.max(height) > MAX_SIDE {
        return Err(E_INVALIDARG.into());
    }
    Ok(())
}

pub(super) fn transition(
    cmd: &ID3D12GraphicsCommandList,
    res: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) {
    let mut barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(res.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    };
    // SAFETY: el miembro activo es Transition. La referencia de este descriptor se
    // libera al grabar la orden; el dueño conserva el recurso hasta completar el frame.
    unsafe {
        cmd.ResourceBarrier(std::slice::from_ref(&barrier));
        ManuallyDrop::drop(&mut (*barrier.Anonymous.Transition).pResource);
    }
}

fn allocate(
    device: &ID3D12Device,
    heap: D3D12_HEAP_TYPE,
    desc: D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource> {
    let props = D3D12_HEAP_PROPERTIES { Type: heap, CreationNodeMask: 1, VisibleNodeMask: 1, ..Default::default() };
    let mut resource = None;
    // SAFETY: ambos descriptores son locales, el recurso devuelto tiene referencia propia.
    unsafe {
        device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut resource)?;
    }
    resource.ok_or_else(|| E_FAIL.into())
}

pub(super) struct Buffer {
    pub resource: ID3D12Resource,
    pub size: usize,
}

impl Buffer {
    pub fn new(device: &ID3D12Device, size: usize, upload: bool) -> Result<Self> {
        if size == 0 || size > MAX_BYTES {
            return Err(E_INVALIDARG.into());
        }
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: SAMPLE,
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let resource = if upload {
            allocate(device, D3D12_HEAP_TYPE_UPLOAD, desc, D3D12_RESOURCE_STATE_GENERIC_READ)?
        } else {
            allocate(device, D3D12_HEAP_TYPE_READBACK, desc, D3D12_RESOURCE_STATE_COPY_DEST)?
        };
        Ok(Self { resource, size })
    }

    pub fn upload(&mut self, batches: &[super::Batch<'_>], regions: &[Copy<'_>]) -> Result<()> {
        let mut dest = ptr::null_mut();
        // SAFETY: solo se mapea tras la señal de la GPU. El buffer no se lee desde
        // la CPU. La comprobación de cada tramo precede a la copia, sin solapes.
        unsafe {
            self.resource.Map(0, Some(&D3D12_RANGE::default()), Some(&mut dest))?;
            if dest.is_null() {
                return Err(E_FAIL.into());
            }
            let copy = |offset: usize, bytes: &[u8]| -> Result<()> {
                if bytes.len() > self.size.saturating_sub(offset) || offset > self.size {
                    return Err(E_INVALIDARG.into());
                }
                ptr::copy_nonoverlapping(bytes.as_ptr(), dest.cast::<u8>().add(offset), bytes.len());
                Ok(())
            };
            let write = || -> Result<()> {
                let mut offset = 0;
                for batch in batches {
                    let bytes = batch.bytes;
                    copy(offset, bytes)?;
                    offset += bytes.len();
                }
                for c in regions {
                    for row in 0..c.layout.rows {
                        let start = row * c.stride;
                        copy(c.layout.offset + row * c.layout.pitch, &c.src[start..start + c.len])?;
                    }
                }
                Ok(())
            };
            let result = write();
            self.resource.Unmap(0, None);
            result
        }
    }

    pub fn screenshot(&self, layout: &Layout, pixels: &mut Vec<u8>) -> Result<()> {
        let mut data = ptr::null_mut();
        if self.size < layout.end() {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: se llama solo para un READBACK ya terminado; se copian las filas
        // a memoria propia antes de desmapear, sin el relleno de cada una.
        unsafe {
            self.resource.Map(0, None, Some(&mut data))?;
            if data.is_null() {
                return Err(E_FAIL.into());
            }
            let bytes = std::slice::from_raw_parts(data.cast::<u8>(), self.size);
            pixels.clear();
            for row in bytes[layout.offset..layout.end()].chunks_exact(layout.pitch) {
                pixels.extend_from_slice(&row[..layout.width * 4]);
            }
            self.resource.Unmap(0, Some(&D3D12_RANGE::default()));
        }
        Ok(())
    }
}

pub(super) struct Texture {
    pub resource: ID3D12Resource,
    pub size: (usize, usize),
}

pub struct Image<'a> {
    pub width: usize,
    pub height: usize,
    pub bytes: &'a [u8],
    pub dirty: &'a [[usize; 4]],
}

pub(super) struct Copy<'a> {
    pub slot: usize,
    pub x: u32,
    pub y: u32,
    pub layout: Layout,
    len: usize,
    stride: usize,
    src: &'a [u8],
}

impl Texture {
    pub fn prepare<'a>(
        device: &ID3D12Device,
        storage: &mut Option<Self>,
        slot: usize,
        image: &Image<'a>,
        offset: &mut usize,
        regions: &mut Vec<Copy<'a>>,
    ) -> Result<()> {
        let Image { width, height, bytes, dirty } = *image;
        check_size(width, height)?;
        let bpp = if slot == 0 { 1 } else { 4 };
        let stride = width * bpp;
        if bytes.len() < stride * height {
            return Err(E_INVALIDARG.into());
        }
        if storage.as_ref().is_none_or(|t| t.size != (width, height)) {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: width as u64,
                Height: height as u32,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format(bpp),
                SampleDesc: SAMPLE,
                ..Default::default()
            };
            let resource = allocate(device, D3D12_HEAP_TYPE_DEFAULT, desc, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE)?;
            *storage = Some(Self { resource, size: (width, height) });
        }
        for &[x, y, w, h] in dirty {
            if w == 0 || h == 0 {
                continue;
            }
            if x > width || y > height || w > width - x || h > height - y {
                return Err(E_INVALIDARG.into());
            }
            let layout = Layout::new(*offset, w, h, bpp)?;
            *offset = layout.end();
            let src = &bytes[y * stride + x * bpp..];
            regions.push(Copy { slot, x: x as u32, y: y as u32, layout, len: w * bpp, stride, src });
        }
        Ok(())
    }
}

fn format(bpp: usize) -> DXGI_FORMAT {
    if bpp == 1 {
        DXGI_FORMAT_R8_UNORM
    } else {
        FORMAT
    }
}

pub(super) struct Layout {
    offset: usize,
    width: usize,
    pitch: usize,
    rows: usize,
    bpp: usize,
}

impl Layout {
    pub fn new(offset: usize, width: usize, rows: usize, bpp: usize) -> Result<Self> {
        check_size(width, rows)?;
        if offset > MAX_BYTES || !matches!(bpp, 1 | 4) {
            return Err(E_INVALIDARG.into());
        }
        let result =
            Self { offset: offset.next_multiple_of(512), width, rows, pitch: (width * bpp).next_multiple_of(256), bpp };
        if result.end() > MAX_BYTES {
            return Err(E_INVALIDARG.into());
        }
        Ok(result)
    }

    pub fn end(&self) -> usize {
        self.offset + self.rows * self.pitch
    }

    pub fn copy(
        &self,
        cmd: &ID3D12GraphicsCommandList,
        tex: &ID3D12Resource,
        buf: &Buffer,
        upload: Option<(u32, u32)>,
    ) {
        let mut image = D3D12_TEXTURE_COPY_LOCATION {
            pResource: ManuallyDrop::new(Some(tex.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let footprint = D3D12_SUBRESOURCE_FOOTPRINT {
            Format: format(self.bpp),
            Width: self.width as u32,
            Height: self.rows as u32,
            Depth: 1,
            RowPitch: self.pitch as u32,
        };
        let mut linear = D3D12_TEXTURE_COPY_LOCATION {
            pResource: ManuallyDrop::new(Some(buf.resource.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: self.offset as u64,
                    Footprint: footprint,
                },
            },
        };
        // SAFETY: las regiones se validan en prepare o cubren la captura entera.
        // Ambas referencias temporales se liberan inmediatamente tras grabar la copia.
        unsafe {
            match upload {
                Some((x, y)) => cmd.CopyTextureRegion(&image, x, y, 0, &linear, None),
                None => cmd.CopyTextureRegion(&linear, 0, 0, 0, &image, None),
            }
            ManuallyDrop::drop(&mut image.pResource);
            ManuallyDrop::drop(&mut linear.pResource);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aligns_subregions_and_rejects_bad_dimensions() {
        let l = Layout::new(37, 71, 3, 4).unwrap();
        assert_eq!((l.offset, l.pitch, l.end()), (512, 512, 2048));
        assert!(Layout::new(usize::MAX, 1, 1, 1).is_err());
        assert!(Layout::new(0, 16385, 1, 4).is_err());
    }
}
