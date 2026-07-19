#![cfg(windows)]
//! D3D11 device + swapchain plumbing shared by the native video renderer.

use windows::core::PCSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_WRITE,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_WRITE_DISCARD,
    D3D11_SAMPLER_DESC, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_TEXTURE_ADDRESS_CLAMP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Media::MediaFoundation::{IMFDXGIDeviceManager, MFCreateDXGIDeviceManager};
use windows::core::Interface;

pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub dxgi_manager: IMFDXGIDeviceManager,
    pub reset_token: u32,
}

pub fn create_device() -> anyhow::Result<Gpu> {
    unsafe {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let device = device.ok_or_else(|| anyhow::anyhow!("no d3d11 device"))?;
        let context = context.ok_or_else(|| anyhow::anyhow!("no d3d11 context"))?;
        // Media Foundation decodes on its own threads; the device must be re-entrant.
        let mt: ID3D11Multithread = device.cast()?;
        let _ = mt.SetMultithreadProtected(true);

        let mut reset_token = 0u32;
        let mut dxgi_manager: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_manager)?;
        let dxgi_manager = dxgi_manager.ok_or_else(|| anyhow::anyhow!("no dxgi manager"))?;
        dxgi_manager.ResetDevice(&device, reset_token)?;

        Ok(Gpu { device, context, dxgi_manager, reset_token })
    }
}

/// GPU objects for the crossfade blend pass (fullscreen triangle, two textures).
pub struct Quad {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    cbuf: ID3D11Buffer,
}

#[repr(C)]
struct QuadConstants {
    mixv: f32,
    _pad: [f32; 3],
    uvrect: [f32; 4],
}

fn compile(src: &str, entry: PCSTR, target: PCSTR) -> anyhow::Result<ID3DBlob> {
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        let res = D3DCompile(
            src.as_ptr() as *const _,
            src.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut blob,
            Some(&mut errors),
        );
        if res.is_err() {
            let msg = errors
                .map(|e| {
                    let p = e.GetBufferPointer() as *const u8;
                    let n = e.GetBufferSize();
                    String::from_utf8_lossy(std::slice::from_raw_parts(p, n)).into_owned()
                })
                .unwrap_or_else(|| "unknown shader error".into());
            anyhow::bail!("shader compile failed: {msg}");
        }
        blob.ok_or_else(|| anyhow::anyhow!("no shader blob"))
    }
}

impl Quad {
    pub fn new(device: &ID3D11Device) -> anyhow::Result<Quad> {
        const SRC: &str = include_str!("blend.hlsl");
        unsafe {
            let vs_blob = compile(SRC, windows::core::s!("vs"), windows::core::s!("vs_5_0"))?;
            let ps_blob = compile(SRC, windows::core::s!("ps"), windows::core::s!("ps_5_0"))?;
            let vs_bytes = std::slice::from_raw_parts(
                vs_blob.GetBufferPointer() as *const u8,
                vs_blob.GetBufferSize(),
            );
            let ps_bytes = std::slice::from_raw_parts(
                ps_blob.GetBufferPointer() as *const u8,
                ps_blob.GetBufferSize(),
            );
            let mut vs = None;
            device.CreateVertexShader(vs_bytes, None, Some(&mut vs))?;
            let mut ps = None;
            device.CreatePixelShader(ps_bytes, None, Some(&mut ps))?;
            let sdesc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&sdesc, Some(&mut sampler))?;
            let bdesc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<QuadConstants>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cbuf = None;
            device.CreateBuffer(&bdesc, None, Some(&mut cbuf))?;
            Ok(Quad {
                vs: vs.unwrap(),
                ps: ps.unwrap(),
                sampler: sampler.unwrap(),
                cbuf: cbuf.unwrap(),
            })
        }
    }

    /// Draw texA/texB blended by `mixv` into `rtv`, sampling the uv subrect.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        srv_a: &ID3D11ShaderResourceView,
        srv_b: &ID3D11ShaderResourceView,
        mixv: f32,
        uvrect: [f32; 4],
        w: u32,
        h: u32,
    ) -> anyhow::Result<()> {
        unsafe {
            let mapped = {
                let mut m = Default::default();
                ctx.Map(&self.cbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
                m
            };
            let c = QuadConstants { mixv, _pad: [0.0; 3], uvrect };
            std::ptr::copy_nonoverlapping(
                &c as *const _ as *const u8,
                mapped.pData as *mut u8,
                std::mem::size_of::<QuadConstants>(),
            );
            ctx.Unmap(&self.cbuf, 0);

            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            let vp = D3D11_VIEWPORT {
                Width: w as f32,
                Height: h as f32,
                MaxDepth: 1.0,
                ..Default::default()
            };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.IASetInputLayout(None);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(srv_a.clone()), Some(srv_b.clone())]));
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            ctx.Draw(3, 0);
            // Unbind SRVs so TransferVideoFrame can write these textures next frame.
            ctx.PSSetShaderResources(0, Some(&[None, None]));
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }
}

/// BGRA texture a media engine can TransferVideoFrame into, plus its SRV.
pub fn create_video_texture(
    device: &ID3D11Device,
    w: u32,
    h: u32,
) -> anyhow::Result<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w.max(2),
            Height: h.max(2),
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let mut tex = None;
        device.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex = tex.unwrap();
        let mut srv = None;
        device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
        Ok((tex, srv.unwrap()))
    }
}

pub fn create_swapchain(device: &ID3D11Device, hwnd: HWND, w: u32, h: u32) -> anyhow::Result<IDXGISwapChain1> {
    unsafe {
        let dxgi_dev: IDXGIDevice = device.cast()?;
        let adapter = dxgi_dev.GetAdapter()?;
        let factory: IDXGIFactory2 = adapter.GetParent()?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w.max(8),
            Height: h.max(8),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            ..Default::default()
        };
        let sc = factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, None)?;
        Ok(sc)
    }
}
