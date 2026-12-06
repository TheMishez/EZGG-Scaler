//! D3D11 device + the two-pass scaling pipeline:
//!   pass 1: game frame  -> `mid` texture at output size, using the chosen scaler
//!   pass 2: `mid`       -> overlay back buffer (letterboxed), FSR RCAS sharpen or plain copy

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::Result;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN,
    D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};

use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
};

use crate::settings::{FitMode, ScaleMode, ScalerKind, Settings};
use crate::shaders::{self, Source, PIXEL_SHADERS};
use crate::win::Rect;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Params {
    src_size: [f32; 2],
    dst_size: [f32; 2],
    dst_offset: [f32; 2],
    rcas_stops: f32,
    _pad: f32,
}

struct Target {
    tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    rtv: Option<ID3D11RenderTargetView>,
    w: u32,
    h: u32,
}

/// A graphics card the scaler can run on.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GpuInfo {
    pub index: i32,
    pub name: String,
}

fn hardware_adapters() -> Vec<(IDXGIAdapter1, String)> {
    let mut out = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return out;
    };
    let mut i = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(i) } {
        i += 1;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(128);
        out.push((adapter, String::from_utf16_lossy(&desc.Description[..len])));
    }
    out
}

/// Hardware GPUs (software renderers excluded), in Windows' preference order.
pub fn list_gpus() -> Vec<GpuInfo> {
    hardware_adapters()
        .into_iter()
        .enumerate()
        .map(|(i, (_, name))| GpuInfo {
            index: i as i32,
            name,
        })
        .collect()
}

/// Create the D3D11 device on the chosen GPU (-1 = Windows default). Returns the GPU name.
pub fn create_device(gpu: i32) -> Result<(ID3D11Device, ID3D11DeviceContext, String)> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut adapters = hardware_adapters();
    let chosen = if gpu >= 0 && (gpu as usize) < adapters.len() {
        Some(adapters.swap_remove(gpu as usize))
    } else {
        None
    };
    let default_name = adapters.first().map(|(_, n)| n.clone()).unwrap_or_default();

    let mut device = None;
    let mut ctx = None;
    let name = unsafe {
        match &chosen {
            Some((adapter, name)) => {
                D3D11CreateDevice(
                    adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut ctx),
                )?;
                name.clone()
            }
            None => {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut ctx),
                )?;
                default_name
            }
        }
    };
    Ok((device.unwrap(), ctx.unwrap(), name))
}

pub struct Renderer {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: HashMap<&'static str, ID3D11PixelShader>,
    point: ID3D11SamplerState,
    linear: ID3D11SamplerState,
    cbuf: ID3D11Buffer,
    blend: ID3D11BlendState,
    src: Option<Target>,
    mid: Option<Target>,
}

impl Renderer {
    pub fn new(device: &ID3D11Device, ctx: &ID3D11DeviceContext) -> Result<Self> {
        let vs_bytes = shaders::compile(Source::Scalers, "VSMain", "vs_5_0")?;
        let mut vs = None;
        unsafe { device.CreateVertexShader(&vs_bytes, None, Some(&mut vs))? };

        let mut ps = HashMap::new();
        for (src, entry) in PIXEL_SHADERS {
            let bytes = shaders::compile(*src, entry, "ps_5_0")?;
            let mut shader = None;
            unsafe { device.CreatePixelShader(&bytes, None, Some(&mut shader))? };
            ps.insert(*entry, shader.unwrap());
        }

        let point = sampler(device, D3D11_FILTER_MIN_MAG_MIP_POINT)?;
        let linear = sampler(device, D3D11_FILTER_MIN_MAG_MIP_LINEAR)?;

        let desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<Params>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let mut cbuf = None;
        unsafe { device.CreateBuffer(&desc, None, Some(&mut cbuf))? };

        let mut bdesc = D3D11_BLEND_DESC::default();
        bdesc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_SRC_ALPHA,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_ZERO,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let mut blend = None;
        unsafe { device.CreateBlendState(&bdesc, Some(&mut blend))? };

        Ok(Self {
            device: device.clone(),
            ctx: ctx.clone(),
            vs: vs.unwrap(),
            ps,
            point,
            linear,
            cbuf: cbuf.unwrap(),
            blend: blend.unwrap(),
            src: None,
            mid: None,
        })
    }

    /// Where the scaled image lands on the monitor (relative to the monitor's top-left).
    pub fn dest_rect(settings: &Settings, src_w: u32, src_h: u32, mon_w: u32, mon_h: u32) -> Rect {
        let (sw, sh, mw, mh) = (src_w as f64, src_h as f64, mon_w as f64, mon_h as f64);
        let fit = (mw / sw).min(mh / sh);
        let (w, h) = if settings.scaler == ScalerKind::Off {
            let k = fit.min(1.0); // only shrink if it can't fit
            (sw * k, sh * k)
        } else if settings.scaler == ScalerKind::Integer {
            let k = match settings.scale_mode {
                ScaleMode::Custom => (settings.custom_factor as f64).round().max(1.0),
                ScaleMode::Auto => fit.floor().max(1.0),
            };
            (sw * k, sh * k)
        } else if settings.scale_mode == ScaleMode::Custom {
            let k = (settings.custom_factor as f64).clamp(0.25, 10.0).min(fit);
            (sw * k, sh * k)
        } else {
            match settings.fit {
                FitMode::Stretch => (mw, mh),
                FitMode::AspectRatio => (sw * fit, sh * fit),
            }
        };
        let w = (w.round() as i32).clamp(1, mon_w as i32);
        let h = (h.round() as i32).clamp(1, mon_h as i32);
        Rect {
            x: (mon_w as i32 - w) / 2,
            y: (mon_h as i32 - h) / 2,
            w,
            h,
        }
    }

    /// Copy the game's client area out of the captured frame into our own texture.
    pub fn upload(&mut self, frame: &ID3D11Texture2D, crop: Rect) -> Result<()> {
        let (w, h) = (crop.w.max(1) as u32, crop.h.max(1) as u32);
        if self.src.as_ref().map(|t| (t.w, t.h)) != Some((w, h)) {
            self.src = Some(make_target(
                &self.device,
                w,
                h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                false,
            )?);
        }
        let src = self.src.as_ref().unwrap();
        let bx = D3D11_BOX {
            left: crop.x as u32,
            top: crop.y as u32,
            front: 0,
            right: (crop.x + crop.w) as u32,
            bottom: (crop.y + crop.h) as u32,
            back: 1,
        };
        unsafe {
            self.ctx
                .CopySubresourceRegion(&src.tex, 0, 0, 0, 0, frame, 0, Some(&bx));
        }
        Ok(())
    }

    /// Run both passes into `backbuffer`. Returns the destination rectangle used.
    pub fn render(
        &mut self,
        backbuffer: &ID3D11RenderTargetView,
        mon_w: u32,
        mon_h: u32,
        settings: &Settings,
    ) -> Result<Rect> {
        let Some(src) = self.src.as_ref() else {
            return Ok(Rect::default());
        };
        let (src_w, src_h) = (src.w, src.h);
        let src_srv = src.srv.clone();
        let dst = Self::dest_rect(settings, src_w, src_h, mon_w, mon_h);
        let (dw, dh) = (dst.w as u32, dst.h as u32);

        if self.mid.as_ref().map(|t| (t.w, t.h)) != Some((dw, dh)) {
            self.mid = Some(make_target(
                &self.device,
                dw,
                dh,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                true,
            )?);
        }
        let mid_rtv = self.mid.as_ref().unwrap().rtv.clone().unwrap();
        let mid_srv = self.mid.as_ref().unwrap().srv.clone();

        let scaler_ps = match settings.scaler {
            ScalerKind::Fsr1 => "PS_Easu",
            ScalerKind::Lanczos => "PS_Lanczos",
            ScalerKind::Bicubic => "PS_Bicubic",
            ScalerKind::Bilinear => "PS_Bilinear",
            ScalerKind::SharpBilinear => "PS_SharpBilinear",
            ScalerKind::Integer | ScalerKind::Nearest | ScalerKind::Off => "PS_Nearest",
        };
        let sharp = settings.sharpness.clamp(0.0, 1.0);
        let final_ps = if sharp > 0.001 { "PS_Rcas" } else { "PS_Copy" };

        let ctx = &self.ctx;
        unsafe {
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetSamplers(
                0,
                Some(&[Some(self.point.clone()), Some(self.linear.clone())]),
            );
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));

            let black = [0.0f32, 0.0, 0.0, 1.0];
            if final_ps == "PS_Copy" {
                // No sharpening: scale straight into the back buffer (one pass, less GPU time).
                ctx.ClearRenderTargetView(backbuffer, &black);
                self.set_params(Params {
                    src_size: [src_w as f32, src_h as f32],
                    dst_size: [dw as f32, dh as f32],
                    dst_offset: [dst.x as f32, dst.y as f32],
                    rcas_stops: 0.0,
                    _pad: 0.0,
                });
                ctx.OMSetRenderTargets(Some(&[Some(backbuffer.clone())]), None);
                ctx.RSSetViewports(Some(&[viewport(
                    dst.x as f32,
                    dst.y as f32,
                    dw as f32,
                    dh as f32,
                )]));
                ctx.PSSetShader(&self.ps[scaler_ps], None);
                ctx.PSSetShaderResources(0, Some(&[Some(src_srv)]));
                ctx.Draw(3, 0);
                ctx.PSSetShaderResources(0, Some(&[None]));
                ctx.OMSetRenderTargets(None, None);
                return Ok(dst);
            }

            // Pass 1: scale into the intermediate texture.
            self.set_params(Params {
                src_size: [src_w as f32, src_h as f32],
                dst_size: [dw as f32, dh as f32],
                dst_offset: [0.0, 0.0],
                rcas_stops: 0.0,
                _pad: 0.0,
            });
            ctx.OMSetRenderTargets(Some(&[Some(mid_rtv)]), None);
            ctx.RSSetViewports(Some(&[viewport(0.0, 0.0, dw as f32, dh as f32)]));
            ctx.PSSetShader(&self.ps[scaler_ps], None);
            ctx.PSSetShaderResources(0, Some(&[Some(src_srv)]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));

            // Pass 2: sharpen into the letterboxed back buffer.
            ctx.ClearRenderTargetView(backbuffer, &black);
            self.set_params(Params {
                src_size: [dw as f32, dh as f32],
                dst_size: [dw as f32, dh as f32],
                dst_offset: [dst.x as f32, dst.y as f32],
                // UI 1.0 => 0 stops (max), UI ~0 => 2 stops (subtle).
                rcas_stops: (1.0 - sharp) * 2.0,
                _pad: 0.0,
            });
            ctx.OMSetRenderTargets(Some(&[Some(backbuffer.clone())]), None);
            ctx.RSSetViewports(Some(&[viewport(
                dst.x as f32,
                dst.y as f32,
                dw as f32,
                dh as f32,
            )]));
            ctx.PSSetShader(&self.ps[final_ps], None);
            ctx.PSSetShaderResources(0, Some(&[Some(mid_srv)]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(dst)
    }

    /// Whether a game frame has been uploaded yet.
    pub fn has_frame(&self) -> bool {
        self.src.is_some()
    }

    /// Alpha-blend the cursor sprite at (x, y) on the back buffer.
    pub fn draw_cursor(
        &self,
        backbuffer: &ID3D11RenderTargetView,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        srv: &ID3D11ShaderResourceView,
    ) {
        let ctx = &self.ctx;
        unsafe {
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetSamplers(
                0,
                Some(&[Some(self.point.clone()), Some(self.linear.clone())]),
            );
            ctx.OMSetRenderTargets(Some(&[Some(backbuffer.clone())]), None);
            ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff);
            ctx.RSSetViewports(Some(&[viewport(x as f32, y as f32, w as f32, h as f32)]));
            ctx.PSSetShader(&self.ps["PS_Cursor"], None);
            ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetBlendState(None, None, 0xffff_ffff);
            ctx.OMSetRenderTargets(None, None);
        }
    }

    /// Small FPS counter box in the top-left corner of the back buffer.
    pub fn draw_fps(&self, backbuffer: &ID3D11RenderTargetView, fps: u32) {
        let fps = fps.min(9999);
        let digits = fps.max(1).ilog10() + 1;
        // Box is (4 * digits + 1) x 7 cells, each cell 4x4 pixels.
        let cell = 4.0;
        let w = (4 * digits + 1) as f32 * cell;
        let h = 7.0 * cell;
        let ctx = &self.ctx;
        unsafe {
            self.set_params(Params {
                src_size: [fps as f32, digits as f32],
                dst_size: [w, h],
                dst_offset: [12.0, 12.0],
                rcas_stops: 0.0,
                _pad: 0.0,
            });
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            ctx.OMSetRenderTargets(Some(&[Some(backbuffer.clone())]), None);
            ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff);
            ctx.RSSetViewports(Some(&[viewport(12.0, 12.0, w, h)]));
            ctx.PSSetShader(&self.ps["PS_Fps"], None);
            ctx.Draw(3, 0);
            ctx.OMSetBlendState(None, None, 0xffff_ffff);
            ctx.OMSetRenderTargets(None, None);
        }
    }

    fn set_params(&self, p: Params) {
        unsafe {
            self.ctx.UpdateSubresource(
                &self.cbuf,
                0,
                None,
                &p as *const Params as *const c_void,
                0,
                0,
            );
        }
    }
}

fn viewport(x: f32, y: f32, w: f32, h: f32) -> D3D11_VIEWPORT {
    D3D11_VIEWPORT {
        TopLeftX: x,
        TopLeftY: y,
        Width: w,
        Height: h,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    }
}

fn sampler(device: &ID3D11Device, filter: D3D11_FILTER) -> Result<ID3D11SamplerState> {
    let desc = D3D11_SAMPLER_DESC {
        Filter: filter,
        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D11_COMPARISON_NEVER,
        BorderColor: [0.0; 4],
        MinLOD: 0.0,
        MaxLOD: f32::MAX,
    };
    let mut s = None;
    unsafe { device.CreateSamplerState(&desc, Some(&mut s))? };
    Ok(s.unwrap())
}

fn make_target(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    format: DXGI_FORMAT,
    render_target: bool,
) -> Result<Target> {
    let mut bind = D3D11_BIND_SHADER_RESOURCE.0 as u32;
    if render_target {
        bind |= D3D11_BIND_RENDER_TARGET.0 as u32;
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex = None;
    let mut srv = None;
    let mut rtv = None;
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex_ref = tex.as_ref().unwrap();
        device.CreateShaderResourceView(tex_ref, None, Some(&mut srv))?;
        if render_target {
            device.CreateRenderTargetView(tex_ref, None, Some(&mut rtv))?;
        }
    }
    Ok(Target {
        tex: tex.unwrap(),
        srv: srv.unwrap(),
        rtv,
        w,
        h,
    })
}

#[cfg(test)]
mod tests {
    //! Renders a real image through every scaler on the WARP software GPU (works on
    //! build machines with no graphics card) and checks the output isn't black.
    use super::*;
    use crate::settings::{ScaleMode, SyncMode};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;

    fn warp_device() -> (ID3D11Device, ID3D11DeviceContext) {
        let mut device = None;
        let mut ctx = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .expect("WARP device");
        }
        (device.unwrap(), ctx.unwrap())
    }

    fn texture(
        device: &ID3D11Device,
        w: u32,
        h: u32,
        bind: u32,
        pixels: Option<&[u8]>,
    ) -> ID3D11Texture2D {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = pixels.map(|p| D3D11_SUBRESOURCE_DATA {
            pSysMem: p.as_ptr() as *const c_void,
            SysMemPitch: w * 4,
            SysMemSlicePitch: 0,
        });
        let mut tex = None;
        unsafe {
            device
                .CreateTexture2D(&desc, init.as_ref().map(|i| i as *const _), Some(&mut tex))
                .expect("texture");
        }
        tex.unwrap()
    }

    /// Read back one pixel (B, G, R, A) from a render target texture.
    fn read_pixel(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        tex: &ID3D11Texture2D,
        x: u32,
        y: u32,
    ) -> [u8; 4] {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { tex.GetDesc(&mut desc) };
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut staging = None;
        unsafe {
            device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .unwrap();
            let staging = staging.unwrap();
            ctx.CopyResource(&staging, tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .unwrap();
            let row = (mapped.pData as *const u8).add((y * mapped.RowPitch) as usize);
            let p = std::slice::from_raw_parts(row.add((x * 4) as usize), 4);
            let out = [p[0], p[1], p[2], p[3]];
            ctx.Unmap(&staging, 0);
            out
        }
    }

    #[test]
    fn every_scaler_draws_a_picture() {
        let (device, ctx) = warp_device();
        let mut renderer = Renderer::new(&device, &ctx).expect("renderer");

        // 1024x768 grey-ish gradient "game frame" (4:3, so the output is letterboxed).
        let (sw, sh) = (1024u32, 768u32);
        let mut px = vec![0u8; (sw * sh * 4) as usize];
        for y in 0..sh {
            for x in 0..sw {
                let i = ((y * sw + x) * 4) as usize;
                px[i] = 80 + (x % 100) as u8;
                px[i + 1] = 120;
                px[i + 2] = 60 + (y % 100) as u8;
                px[i + 3] = 255;
            }
        }
        let frame = texture(
            &device,
            sw,
            sh,
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            Some(&px),
        );

        let (mw, mh) = (2560u32, 1440u32);
        let out = texture(&device, mw, mh, D3D11_BIND_RENDER_TARGET.0 as u32, None);
        let mut rtv = None;
        unsafe {
            device
                .CreateRenderTargetView(&out, None, Some(&mut rtv))
                .unwrap()
        };
        let rtv = rtv.unwrap();

        renderer
            .upload(
                &frame,
                Rect {
                    x: 0,
                    y: 0,
                    w: sw as i32,
                    h: sh as i32,
                },
            )
            .unwrap();

        let scalers = [
            ScalerKind::Off,
            ScalerKind::Fsr1,
            ScalerKind::Lanczos,
            ScalerKind::Bicubic,
            ScalerKind::Bilinear,
            ScalerKind::SharpBilinear,
            ScalerKind::Integer,
            ScalerKind::Nearest,
        ];
        for scaler in scalers {
            for sharpness in [0.0f32, 0.5, 1.0] {
                let settings = Settings {
                    scaler,
                    sharpness,
                    scale_mode: ScaleMode::Auto,
                    sync_mode: SyncMode::Off,
                    ..Settings::default()
                };
                let dst = renderer.render(&rtv, mw, mh, &settings).unwrap();
                let cx = (dst.x + dst.w / 2) as u32;
                let cy = (dst.y + dst.h / 2) as u32;
                let c = read_pixel(&device, &ctx, &out, cx, cy);
                let brightness = c[0] as u32 + c[1] as u32 + c[2] as u32;
                assert!(
                    brightness > 150,
                    "{scaler:?} at sharpness {sharpness} drew black/dark output: {c:?} (dst {dst:?})"
                );
                if dst.x > 2 {
                    let bar = read_pixel(&device, &ctx, &out, 1, cy);
                    assert!(
                        bar[0] < 5 && bar[1] < 5 && bar[2] < 5,
                        "{scaler:?}: letterbox bar should be black, got {bar:?}"
                    );
                }
            }
        }
    }
}
