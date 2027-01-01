//! Estado inmutable compartido por las ventanas del mismo hilo.
use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::rc::{Rc, Weak};

use windows::core::{s, Error, Result, PCSTR};
use windows::Win32::Foundation::{E_FAIL, E_NOINTERFACE};
use windows::Win32::Graphics::Direct3D::{Fxc::*, ID3DBlob, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{Common::*, *};

use super::{FORMAT, SAMPLE};

const SHADER: &[u8] = include_bytes!("../shader.hlsl");

fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: el bytecode de D3DCompile/Serialize no cambia y vive tanto como el blob.
    unsafe {
        let len = blob.GetBufferSize();
        let ptr = blob.GetBufferPointer().cast::<u8>();
        if len == 0 || ptr.is_null() {
            return &[];
        }
        std::slice::from_raw_parts(ptr, len)
    }
}

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let (mut code, mut diagnostic) = (None, None);
    // SAFETY: el código procede del binario y ambos nombres son literales terminados en NUL.
    let result = unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            None,
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut diagnostic),
        )
    };
    if let Some(message) = diagnostic {
        let _ = std::io::Write::write_fmt(
            &mut std::io::stderr(),
            format_args!("midterm: HLSL: {}\n", String::from_utf8_lossy(bytes(&message))),
        );
    }
    result?;
    code.ok_or_else(|| E_FAIL.into())
}

fn signature(device: &ID3D12Device) -> Result<ID3D12RootSignature> {
    let textures =
        D3D12_DESCRIPTOR_RANGE { RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV, NumDescriptors: 3, ..Default::default() };
    let params = [
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS { Num32BitValues: 2, ..Default::default() },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_VERTEX,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &textures },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        },
    ];
    let sampler = |slot, filter| D3D12_STATIC_SAMPLER_DESC {
        Filter: filter,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        ComparisonFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        MaxAnisotropy: 1,
        MaxLOD: f32::MAX,
        ShaderRegister: slot,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        ..Default::default()
    };
    let samplers = [sampler(0, D3D12_FILTER_MIN_MAG_MIP_POINT), sampler(1, D3D12_FILTER_MIN_MAG_MIP_LINEAR)];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: samplers.len() as u32,
        pStaticSamplers: samplers.as_ptr(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    };
    // SAFETY: rangos, tablas y muestreadores siguen vivos hasta serializar la firma.
    unsafe {
        let mut blob = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
        device.CreateRootSignature(0, bytes(&blob.ok_or(Error::from(E_FAIL))?))
    }
}

fn pipeline(device: &ID3D12Device, root: &ID3D12RootSignature, glyphs: bool) -> Result<ID3D12PipelineState> {
    let vs = compile(if glyphs { s!("glyphVS") } else { s!("rectVS") }, s!("vs_5_0"))?;
    let ps = compile(if glyphs { s!("glyphPS") } else { s!("rectPS") }, s!("ps_5_0"))?;
    let shader = |blob: &ID3DBlob| D3D12_SHADER_BYTECODE {
        pShaderBytecode: bytes(blob).as_ptr().cast(),
        BytecodeLength: bytes(blob).len(),
    };
    let attr = |index: u32, format| D3D12_INPUT_ELEMENT_DESC {
        SemanticName: s!("TEXCOORD"),
        SemanticIndex: index,
        Format: format,
        AlignedByteOffset: index * 16,
        InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA,
        InstanceDataStepRate: 1,
        ..Default::default()
    };
    let f4 = DXGI_FORMAT_R32G32B32A32_FLOAT;
    let input = [
        attr(0, f4),
        attr(1, f4),
        attr(2, if glyphs { f4 } else { DXGI_FORMAT_R32_FLOAT }),
        attr(3, DXGI_FORMAT_R32G32_FLOAT),
    ];
    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        pRootSignature: ManuallyDrop::new(Some(root.clone())),
        VS: shader(&vs),
        PS: shader(&ps),
        RasterizerState: D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        },
        SampleMask: u32::MAX,
        InputLayout: D3D12_INPUT_LAYOUT_DESC {
            pInputElementDescs: input.as_ptr(),
            NumElements: if glyphs { 4 } else { 3 },
        },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        SampleDesc: SAMPLE,
        ..Default::default()
    };
    desc.RTVFormats[0] = FORMAT;
    desc.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
        BlendEnable: true.into(),
        SrcBlend: D3D12_BLEND_ONE,
        DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
        BlendOp: D3D12_BLEND_OP_ADD,
        SrcBlendAlpha: D3D12_BLEND_ONE,
        DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
        BlendOpAlpha: D3D12_BLEND_OP_ADD,
        LogicOp: D3D12_LOGIC_OP_NOOP,
        RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
        ..Default::default()
    };
    // SAFETY: se conservan ambos blobs y los atributos durante la llamada. Windows
    // copia la firma; soltamos la referencia temporal incluso si falla la creación.
    unsafe {
        let state = device.CreateGraphicsPipelineState(&desc);
        ManuallyDrop::drop(&mut desc.pRootSignature);
        state
    }
}

pub(super) struct Shared {
    pub device: ID3D12Device,
    pub factory: IDXGIFactory4,
    pub queue: ID3D12CommandQueue,
    pub root: ID3D12RootSignature,
    pub rects: ID3D12PipelineState,
    pub glyphs: ID3D12PipelineState,
    pub name: String,
    /// Las superficies que lo usan.
    pub surfaces: super::Slots,
}

thread_local! {
    static HARDWARE: RefCell<Weak<Shared>> = const { RefCell::new(Weak::new()) };
    static WARP: RefCell<Weak<Shared>> = const { RefCell::new(Weak::new()) };
}

impl Shared {
    /// Se ha retirado el dispositivo (controlador actualizado, GPU reiniciada): no vuelve.
    pub fn lost(&self) -> bool {
        // SAFETY: dispositivo vivo; solo consulta su estado.
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }

    pub fn get(software: bool) -> Result<Rc<Self>> {
        let slot = if software { &WARP } else { &HARDWARE };
        if let Some(shared) = slot.with_borrow(Weak::upgrade) {
            if !shared.lost() {
                return Ok(shared);
            }
            // Nadie ha dibujado desde que se perdió.
            super::lose(&shared);
        }
        // SAFETY: interfaces devueltas por DXGI. En modo normal no se elige un
        // adaptador emulado; WARP sirve para las pruebas sin una GPU física.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let mut index = 0;
            let (device, name) = loop {
                let adapter: IDXGIAdapter1 = if software {
                    if index != 0 {
                        return Err(E_NOINTERFACE.into());
                    }
                    factory.EnumWarpAdapter()?
                } else {
                    factory.EnumAdapters1(index)?
                };
                index += 1;
                let desc = adapter.GetDesc1()?;
                if !software && desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    continue;
                }
                let mut device: Option<ID3D12Device> = None;
                if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).is_err() {
                    continue;
                }
                let n = desc.Description.iter().position(|&n| n == 0).unwrap_or(desc.Description.len());
                break (device.ok_or(Error::from(E_FAIL))?, String::from_utf16_lossy(&desc.Description[..n]));
            };
            let root = signature(&device)?;
            let rects = pipeline(&device, &root, false)?;
            let glyphs = pipeline(&device, &root, true)?;
            let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })?;
            let surfaces = Default::default();
            let shared = Rc::new(Self { device, factory, queue, root, rects, glyphs, name, surfaces });
            slot.with_borrow_mut(|s| *s = Rc::downgrade(&shared));
            Ok(shared)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn warp_compiles_both_pipelines() {
        let gpu = Shared::get(true).unwrap();
        assert!(!gpu.name.is_empty());
        assert!(Rc::ptr_eq(&gpu, &Shared::get(true).unwrap()));
    }
}
