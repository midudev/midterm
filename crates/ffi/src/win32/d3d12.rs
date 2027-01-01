//! Presentación Direct3D 12. Dos buffers por ventana, una cola directa compartida.
//! Cada frame retiene sus texturas, descriptores y memoria de subida hasta su señal.
mod memory;
mod pipeline;

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::{Interface, Result};
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, HANDLE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{Common::*, *};
use windows::Win32::Graphics::Gdi::InvalidateRect;

pub use memory::Image;
use memory::{check_size, transition, Buffer, Layout, Texture};
use pipeline::Shared;

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;
const SAMPLE: DXGI_SAMPLE_DESC = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
const COUNT: u32 = 2;

pub struct Batch<'a> {
    pub bytes: &'a [u8],
    pub glyphs: bool,
}

impl Batch<'_> {
    fn stride(&self) -> usize {
        if self.glyphs {
            56
        } else {
            36
        }
    }
}

struct Slot {
    allocator: ID3D12CommandAllocator,
    upload: Option<Buffer>,
    heap: ID3D12DescriptorHeap,
    live: [Option<ID3D12Resource>; 3],
    submitted: u64,
}

impl Slot {
    fn new(device: &ID3D12Device) -> Result<Self> {
        // SAFETY: un asignador y descriptores exclusivos del backbuffer.
        unsafe {
            let allocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let heap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 3,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                ..Default::default()
            })?;
            Ok(Self { allocator, heap, upload: None, live: Default::default(), submitted: 0 })
        }
    }
}

/// Lo que se dibuja en una ventana. Al perderse el dispositivo lo sueltan todas a la vez (`lose`):
/// mientras quede una que lo sujete, Direct3D no da otro para el mismo adaptador.
pub struct Surface {
    live: Rc<RefCell<Option<Live>>>,
    name: String,
}

type Slots = RefCell<Vec<Weak<RefCell<Option<Live>>>>>;

/// Suelta todas las superficies de un dispositivo perdido y pide que se repinten sus ventanas.
fn lose(shared: &Shared) {
    for live in shared.surfaces.take().iter().filter_map(Weak::upgrade) {
        let Some(live) = live.take() else { continue };
        // SAFETY: la ventana sigue viva (`_window`); solo se marca para repintar.
        let _ = unsafe { InvalidateRect(Some(live.hwnd), None, false) };
    }
}

impl Surface {
    pub fn new(window: Arc<dyn HasWindowHandle>, software: bool) -> Result<Self> {
        let live = Live::new(window, software)?;
        let shared = live.shared.clone();
        let live = Rc::new(RefCell::new(Some(live)));
        let mut surfaces = shared.surfaces.borrow_mut();
        surfaces.retain(|s| s.strong_count() > 0);
        surfaces.push(Rc::downgrade(&live));
        Ok(Self { live, name: shared.name.clone() })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Falla si la superficie ya no vale: hay que soltarla y abrir otra.
    pub fn draw(
        &mut self,
        size: (u32, u32),
        clear: [f32; 4],
        images: [Image<'_>; 3],
        batches: &[Batch<'_>],
        capture: Option<&mut Vec<u8>>,
    ) -> Result<()> {
        let mut slot = self.live.borrow_mut();
        let live = slot.as_mut().ok_or(DXGI_ERROR_DEVICE_REMOVED)?;
        let result = live.draw(size, clear, images, batches, capture);
        if result.is_err() && live.shared.lost() {
            let shared = live.shared.clone();
            drop(slot);
            lose(&shared);
        }
        result
    }

    /// Retira el dispositivo, como al actualizar el controlador. Para las pruebas: antes espera a que
    /// acabe lo que haya en vuelo, porque el emulado (WARP) lo sigue haciendo después de retirarlo y se
    /// cae al soltar sus recursos.
    #[doc(hidden)]
    pub fn remove_device(&self) -> Result<()> {
        let mut slot = self.live.borrow_mut();
        let live = slot.as_mut().ok_or(DXGI_ERROR_DEVICE_REMOVED)?;
        live.finish()?;
        // SAFETY: dispositivo vivo y sin trabajo; sus señales pasan a UINT64_MAX.
        unsafe { live.shared.device.cast::<ID3D12Device5>()?.RemoveDevice() };
        Ok(())
    }
}

struct Live {
    shared: Rc<Shared>,
    hwnd: HWND,
    swap: IDXGISwapChain3,
    size: (u32, u32),
    slots: [Slot; COUNT as usize],
    textures: [Option<Texture>; 3],
    rtv: ID3D12DescriptorHeap,
    cmd: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    last: u64,
    // El HWND debe sobrevivir a DXGI.
    _window: Arc<dyn HasWindowHandle>,
}

impl Live {
    fn new(window: Arc<dyn HasWindowHandle>, software: bool) -> Result<Self> {
        let RawWindowHandle::Win32(raw) = window.window_handle().map_err(|_| E_INVALIDARG)?.as_raw() else {
            return Err(E_INVALIDARG.into());
        };
        let hwnd = HWND(raw.hwnd.get() as _);
        let shared = Shared::get(software)?;
        let device = &shared.device;
        let slots = [Slot::new(device)?, Slot::new(device)?];
        // SAFETY: ventana viva, cola de este dispositivo y listas sin trabajo en vuelo.
        unsafe {
            let cmd: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &slots[0].allocator, None)?;
            cmd.Close()?;
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let rtv = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: COUNT,
                ..Default::default()
            })?;
            let swap: IDXGISwapChain3 = shared
                .factory
                .CreateSwapChainForHwnd(
                    &shared.queue,
                    hwnd,
                    &DXGI_SWAP_CHAIN_DESC1 {
                        Format: FORMAT,
                        SampleDesc: SAMPLE,
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: COUNT,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                        ..Default::default()
                    },
                    None,
                    None,
                )?
                .cast()?;
            shared.factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?;
            let desc = swap.GetDesc1()?;
            Ok(Self {
                shared,
                hwnd,
                swap,
                size: (desc.Width, desc.Height),
                slots,
                textures: Default::default(),
                rtv,
                cmd,
                fence,
                last: 0,
                _window: window,
            })
        }
    }

    /// Espera a que acabe todo, también de presentarse: la señal de cada frame va antes de
    /// `Present`, que sigue usando la cola y los buffers de la ventana.
    fn finish(&mut self) -> Result<()> {
        // SAFETY: cola y señal de este dispositivo.
        unsafe { self.shared.queue.Signal(&self.fence, self.last + 1)? };
        self.last += 1;
        self.wait(self.last)
    }

    fn wait(&self, value: u64) -> Result<()> {
        // SAFETY: sin evento, SetEventOnCompletion espera de forma síncrona. Un
        // dispositivo retirado señala UINT64_MAX y se descarta la superficie.
        unsafe {
            let done = self.fence.GetCompletedValue();
            if done == u64::MAX {
                return Err(E_FAIL.into());
            }
            if done < value {
                self.fence.SetEventOnCompletion(value, HANDLE::default())?;
                if self.fence.GetCompletedValue() == u64::MAX {
                    return Err(E_FAIL.into());
                }
            }
        }
        Ok(())
    }

    fn draw(
        &mut self,
        size: (u32, u32),
        clear: [f32; 4],
        images: [Image<'_>; 3],
        batches: &[Batch<'_>],
        capture: Option<&mut Vec<u8>>,
    ) -> Result<()> {
        let (width, height) = size;
        check_size(width as usize, height as usize)?;
        // SAFETY: los buffers de presentación solo se toman prestados en draw. Antes
        // de redimensionar ya no queda ninguna referencia de frames anteriores.
        let (index, back) = unsafe {
            if self.size != size {
                self.finish()?;
                self.swap.ResizeBuffers(COUNT, width, height, FORMAT, DXGI_SWAP_CHAIN_FLAG(0))?;
                self.size = size;
            }
            let index = self.swap.GetCurrentBackBufferIndex();
            (index as usize, self.swap.GetBuffer::<ID3D12Resource>(index)?)
        };
        let mut size = 0usize;
        for batch in batches {
            if !batch.bytes.len().is_multiple_of(batch.stride()) {
                return Err(E_INVALIDARG.into());
            }
            size = size.checked_add(batch.bytes.len()).ok_or(E_INVALIDARG)?;
        }
        let device = &self.shared.device;
        let mut regions = Vec::new();
        for (i, image) in images.iter().enumerate() {
            Texture::prepare(device, &mut self.textures[i], i, image, &mut size, &mut regions)?;
        }
        self.wait(self.slots[index].submitted)?;
        let slot = &mut self.slots[index];
        if slot.upload.as_ref().is_none_or(|b| b.size < size) {
            let capacity = size.max(4096).checked_next_power_of_two().ok_or(E_INVALIDARG)?;
            slot.upload = Some(Buffer::new(device, capacity, true)?);
        }
        let upload = slot.upload.as_mut().ok_or(E_FAIL)?;
        upload.upload(batches, &regions)?;
        let readback = if capture.is_some() {
            let layout = Layout::new(0, width as usize, height as usize, 4)?;
            Some((Buffer::new(device, layout.end(), false)?, layout))
        } else {
            None
        };

        let cmd = &self.cmd;
        // SAFETY: esta ranura acaba de completar su señal. Los recursos se retienen en
        // la ranura aunque otra ventana o el siguiente frame reemplacen las texturas.
        unsafe {
            slot.allocator.Reset()?;
            cmd.Reset(&slot.allocator, None)?;
            let mut srv = slot.heap.GetCPUDescriptorHandleForHeapStart();
            let stride = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            for (i, texture) in self.textures.iter().enumerate() {
                let res = &texture.as_ref().ok_or(E_FAIL)?.resource;
                slot.live[i] = Some(res.clone());
                device.CreateShaderResourceView(res, None, srv);
                srv.ptr += stride as usize;
                let mut writes = regions.iter().filter(|r| r.slot == i).peekable();
                if writes.peek().is_some() {
                    transition(cmd, res, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
                    for r in writes {
                        r.layout.copy(cmd, res, upload, Some((r.x, r.y)));
                    }
                    transition(cmd, res, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
                }
            }
            let viewport = [width as f32, height as f32];
            cmd.SetDescriptorHeaps(&[Some(slot.heap.clone())]);
            cmd.SetGraphicsRootSignature(&self.shared.root);
            cmd.SetGraphicsRoot32BitConstants(0, 2, viewport.as_ptr().cast(), 0);
            cmd.SetGraphicsRootDescriptorTable(1, slot.heap.GetGPUDescriptorHandleForHeapStart());
            cmd.RSSetViewports(&[D3D12_VIEWPORT {
                Width: viewport[0],
                Height: viewport[1],
                MaxDepth: 1.,
                ..Default::default()
            }]);
            cmd.RSSetScissorRects(&[RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 }]);
            cmd.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            transition(cmd, &back, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET);
            let mut target = self.rtv.GetCPUDescriptorHandleForHeapStart();
            target.ptr += index * device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            device.CreateRenderTargetView(&back, None, target);
            cmd.OMSetRenderTargets(1, Some(&target), false, None);
            cmd.ClearRenderTargetView(target, &clear, None);
            let mut address = upload.resource.GetGPUVirtualAddress();
            let mut iter = batches.iter().peekable();
            while let Some(batch) = iter.next() {
                let mut len = batch.bytes.len();
                while let Some(next) = iter.next_if(|next| next.glyphs == batch.glyphs) {
                    len += next.bytes.len();
                }
                if len == 0 {
                    continue;
                }
                cmd.SetPipelineState(if batch.glyphs { &self.shared.glyphs } else { &self.shared.rects });
                cmd.IASetVertexBuffers(
                    0,
                    Some(&[D3D12_VERTEX_BUFFER_VIEW {
                        BufferLocation: address,
                        SizeInBytes: len as u32,
                        StrideInBytes: batch.stride() as u32,
                    }]),
                );
                cmd.DrawInstanced(4, (len / batch.stride()) as u32, 0, 0);
                address += len as u64;
            }
            if let Some((buf, layout)) = &readback {
                transition(cmd, &back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
                layout.copy(cmd, &back, buf, None);
                transition(cmd, &back, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_PRESENT);
            } else {
                transition(cmd, &back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT);
            }
            cmd.Close()?;
            self.shared.queue.ExecuteCommandLists(&[Some(cmd.cast()?)]);
            let signal = self.last + 1;
            self.shared.queue.Signal(&self.fence, signal)?;
            slot.submitted = signal;
            self.last = signal;
            if let (Some((buf, layout)), Some(pixels)) = (readback, capture) {
                self.wait(signal)?;
                buf.screenshot(&layout, pixels)?;
            }
            self.swap.Present(1, DXGI_PRESENT(0)).ok()
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}
