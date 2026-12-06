//! The GPU pipeline. For every presented frame:
//!
//!   source  = the latest game frame, or (frame generation) an interpolated one
//!   [pre]   = Anime4K x2 network, or NVIDIA NIS compute pass, when selected
//!   main    = scale to the output size with the chosen filter  -> `mid` (or straight
//!             into the back buffer when nothing follows)
//!   final   = FSR RCAS sharpen (or a plain copy) into the letterboxed back buffer
//!
//! Frame generation keeps the previous game frame plus a luminance pyramid of each, and
//! estimates motion on the GPU once per real frame (see shaders/framegen.hlsl).

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::Result;
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
    DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_R16_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT,
    DXGI_FORMAT_R32_FLOAT, DXGI_SAMPLE_DESC,
};

use crate::nis_coef::{COEF_SCALE, COEF_USM};
use crate::settings::{FitMode, ScaleMode, ScalerKind, Settings};
use crate::shaders::{self, Source, ANIME4K_PASSES, COMPUTE_SHADERS, PIXEL_SHADERS};
use crate::win::Rect;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Params {
    src_size: [f32; 2],
    dst_size: [f32; 2],
    dst_offset: [f32; 2],
    rcas_stops: f32,
    hdr_on: f32,
    ui_scale: f32,
    interp_t: f32,
    flow_scale: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FgParams {
    level_size: [f32; 2],
    coarse_size: [f32; 2],
    search_radius: i32,
    has_coarse: i32,
    _pad: [f32; 2],
}

/// Mirrors the `cb` constant buffer in shaders/nis.hlsl (NVIDIA's NISConfig).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NisConfig {
    k_detect_ratio: f32,
    k_detect_thres: f32,
    k_min_contrast_ratio: f32,
    k_ratio_norm: f32,
    k_contrast_boost: f32,
    k_eps: f32,
    k_sharp_start_y: f32,
    k_sharp_scale_y: f32,
    k_sharp_strength_min: f32,
    k_sharp_strength_scale: f32,
    k_sharp_limit_min: f32,
    k_sharp_limit_scale: f32,
    k_scale_x: f32,
    k_scale_y: f32,
    k_dst_norm_x: f32,
    k_dst_norm_y: f32,
    k_src_norm_x: f32,
    k_src_norm_y: f32,
    k_input_viewport_origin_x: u32,
    k_input_viewport_origin_y: u32,
    k_input_viewport_width: u32,
    k_input_viewport_height: u32,
    k_output_viewport_origin_x: u32,
    k_output_viewport_origin_y: u32,
    k_output_viewport_width: u32,
    k_output_viewport_height: u32,
    reserved0: f32,
    reserved1: f32,
    _pad: [f32; 2],
}

/// Port of NVScalerUpdateConfig from NVIDIA's NIS_Config.h (MIT).
fn nis_config(
    sharpness: f32,
    in_w: u32,
    in_h: u32,
    out_w: u32,
    out_h: u32,
    hdr: bool,
) -> NisConfig {
    let sharpness = sharpness.clamp(0.0, 1.0);
    let slider = sharpness - 0.5;
    let max_scale = if slider >= 0.0 { 1.25 } else { 1.75 };
    let min_scale = if slider >= 0.0 { 1.25 } else { 1.0 };
    let limit_scale = if slider >= 0.0 { 1.25 } else { 1.0 };

    let k_detect_ratio = 2.0 * 1127.0 / 1024.0;
    let (
        k_detect_thres,
        k_min_contrast_ratio,
        k_max_contrast_ratio,
        k_sharp_start_y,
        k_sharp_end_y,
        k_sharp_strength_min,
        k_sharp_strength_max,
        k_sharp_limit_min,
        k_sharp_limit_max,
    ) = if hdr {
        (
            32.0 / 1024.0,
            1.5,
            5.0,
            0.3,
            0.5,
            (0.4 + slider * min_scale * 1.1f32).max(0.0),
            2.2 + slider * max_scale * 1.8,
            (0.10 + slider * limit_scale * 0.28f32).max(0.06),
            0.6 + slider * limit_scale * 0.6,
        )
    } else {
        (
            64.0 / 1024.0,
            2.0,
            10.0,
            0.45,
            0.9,
            (0.4 + slider * min_scale * 1.2f32).max(0.0),
            1.6 + slider * max_scale * 1.8,
            (0.14 + slider * limit_scale * 0.32f32).max(0.1),
            0.5 + slider * limit_scale * 0.6,
        )
    };

    NisConfig {
        k_detect_ratio,
        k_detect_thres,
        k_min_contrast_ratio,
        k_ratio_norm: 1.0 / (k_max_contrast_ratio - k_min_contrast_ratio),
        k_contrast_boost: 1.0,
        k_eps: 1.0 / 255.0,
        k_sharp_start_y,
        k_sharp_scale_y: 1.0 / (k_sharp_end_y - k_sharp_start_y),
        k_sharp_strength_min,
        k_sharp_strength_scale: k_sharp_strength_max - k_sharp_strength_min,
        k_sharp_limit_min,
        k_sharp_limit_scale: k_sharp_limit_max - k_sharp_limit_min,
        k_scale_x: in_w as f32 / out_w as f32,
        k_scale_y: in_h as f32 / out_h as f32,
        k_dst_norm_x: 1.0 / out_w as f32,
        k_dst_norm_y: 1.0 / out_h as f32,
        k_src_norm_x: 1.0 / in_w as f32,
        k_src_norm_y: 1.0 / in_h as f32,
        k_input_viewport_width: in_w,
        k_input_viewport_height: in_h,
        k_output_viewport_width: out_w,
        k_output_viewport_height: out_h,
        ..Default::default()
    }
}

struct Target {
    tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    rtv: Option<ID3D11RenderTargetView>,
    uav: Option<ID3D11UnorderedAccessView>,
    w: u32,
    h: u32,
}

impl Target {
    fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }
}

/// Motion-estimation state for frame generation.
struct FlowState {
    src: (u32, u32),
    performance: bool,
    /// Finest pyramid level that motion is estimated at.
    start: usize,
    luma_curr: Vec<Target>,
    luma_prev: Vec<Target>,
    flow: Vec<Target>,
    tmp: Vec<Target>,
    has_prev: bool,
    ready: bool,
}

/// What to show this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FrameSource {
    /// The latest real game frame.
    Current,
    /// A generated frame at time `t` between the previous (0) and latest (1) game frame.
    Interp(f32),
}

pub struct Renderer {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: HashMap<&'static str, ID3D11PixelShader>,
    cs: HashMap<String, ID3D11ComputeShader>,
    point: ID3D11SamplerState,
    linear: ID3D11SamplerState,
    cbuf: ID3D11Buffer,
    fgbuf: ID3D11Buffer,
    nisbuf: ID3D11Buffer,
    blend: ID3D11BlendState,
    nis_coef: (ID3D11ShaderResourceView, ID3D11ShaderResourceView),
    /// FP16 scRGB pipeline (HDR) instead of 8-bit BGRA.
    pub hdr: bool,
    curr: Option<Target>,
    prev: Option<Target>,
    interp: Option<Target>,
    a4k: Vec<Target>,
    stage: Option<Target>,
    mid: Option<Target>,
    flow: Option<FlowState>,
    graph: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
}

impl Renderer {
    pub fn new(device: &ID3D11Device, ctx: &ID3D11DeviceContext, hdr: bool) -> Result<Self> {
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
        let mut cs = HashMap::new();
        for (src, entry) in COMPUTE_SHADERS {
            let bytes = shaders::compile(*src, entry, "cs_5_0")?;
            let mut shader = None;
            unsafe { device.CreateComputeShader(&bytes, None, Some(&mut shader))? };
            cs.insert(format!("{src:?}/{entry}"), shader.unwrap());
        }

        let point = sampler(device, D3D11_FILTER_MIN_MAG_MIP_POINT)?;
        let linear = sampler(device, D3D11_FILTER_MIN_MAG_MIP_LINEAR)?;
        let cbuf = const_buffer(device, std::mem::size_of::<Params>())?;
        let fgbuf = const_buffer(device, std::mem::size_of::<FgParams>())?;
        let nisbuf = const_buffer(device, std::mem::size_of::<NisConfig>())?;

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

        let nis_coef = (
            coef_texture(device, &COEF_SCALE)?,
            coef_texture(device, &COEF_USM)?,
        );

        Ok(Self {
            device: device.clone(),
            ctx: ctx.clone(),
            vs: vs.unwrap(),
            ps,
            cs,
            point,
            linear,
            cbuf,
            fgbuf,
            nisbuf,
            blend: blend.unwrap(),
            nis_coef,
            hdr,
            curr: None,
            prev: None,
            interp: None,
            a4k: Vec::new(),
            stage: None,
            mid: None,
            flow: None,
            graph: None,
        })
    }

    fn frame_format(&self) -> DXGI_FORMAT {
        if self.hdr {
            DXGI_FORMAT_R16G16B16A16_FLOAT
        } else {
            DXGI_FORMAT_B8G8R8A8_UNORM
        }
    }

    fn ui_scale(&self) -> f32 {
        // Our cursor/FPS colours are SDR; lift them to a typical SDR white in HDR.
        if self.hdr {
            2.5
        } else {
            1.0
        }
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

    /// Whether a game frame has been uploaded yet.
    pub fn has_frame(&self) -> bool {
        self.curr.is_some()
    }

    /// Copy the game's client area out of the captured frame into our own texture.
    /// With `keep_prev`, the previous frame is kept for frame generation.
    pub fn upload(&mut self, frame: &ID3D11Texture2D, crop: Rect, keep_prev: bool) -> Result<()> {
        let (w, h) = (crop.w.max(1) as u32, crop.h.max(1) as u32);
        if keep_prev {
            std::mem::swap(&mut self.curr, &mut self.prev);
        } else {
            self.prev = None;
        }
        if self.curr.as_ref().map(Target::size) != Some((w, h)) {
            self.curr = Some(make_target(
                &self.device,
                w,
                h,
                self.frame_format(),
                true,
                false,
            )?);
        }
        if self.prev.as_ref().map(Target::size) != Some((w, h)) {
            self.prev = None;
        }
        let curr = self.curr.as_ref().unwrap();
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
                .CopySubresourceRegion(&curr.tex, 0, 0, 0, 0, frame, 0, Some(&bx));
        }
        Ok(())
    }

    /// Whether a generated frame can be produced right now.
    pub fn can_interpolate(&self) -> bool {
        self.prev.is_some() && self.flow.as_ref().map(|f| f.ready).unwrap_or(false)
    }

    /// Forget the previous frame (e.g. after a pause) so we never blend across a gap.
    pub fn reset_history(&mut self) {
        self.prev = None;
        if let Some(f) = self.flow.as_mut() {
            f.has_prev = false;
            f.ready = false;
        }
    }

    // ----------------------------------------------------------------------------------
    // Frame generation: motion estimation
    // ----------------------------------------------------------------------------------

    /// Build the luma pyramid for the newest frame and, if there is a previous one,
    /// estimate motion between them. Call once after every `upload(.., keep_prev = true)`.
    pub fn update_flow(&mut self, performance: bool) -> Result<()> {
        let Some(curr) = self.curr.as_ref() else {
            return Ok(());
        };
        let src = curr.size();
        let curr_srv = curr.srv.clone();
        let rebuild = self
            .flow
            .as_ref()
            .map(|f| f.src != src || f.performance != performance)
            .unwrap_or(true);
        if rebuild {
            self.flow = Some(self.make_flow_state(src, performance)?);
        }
        {
            let fs = self.flow.as_mut().unwrap();
            std::mem::swap(&mut fs.luma_curr, &mut fs.luma_prev);
        }
        let had_prev = self.flow.as_ref().unwrap().has_prev && self.prev.is_some();

        // Pyramid: game frame -> half-res luma -> quarter -> ...
        let fs = self.flow.as_ref().unwrap();
        for (i, level) in fs.luma_curr.iter().enumerate() {
            let (lw, lh) = level.size();
            self.set_fg(FgParams {
                level_size: [lw as f32, lh as f32],
                ..Default::default()
            });
            if i == 0 {
                self.set_params(Params {
                    src_size: [src.0 as f32, src.1 as f32],
                    ..self.base_params()
                });
                self.dispatch(
                    "FrameGen/CS_Luma",
                    &[Some(curr_srv.clone())],
                    level.uav.as_ref().unwrap(),
                    lw,
                    lh,
                );
            } else {
                let below = Some(fs.luma_curr[i - 1].srv.clone());
                self.dispatch(
                    "FrameGen/CS_Down",
                    &[below],
                    level.uav.as_ref().unwrap(),
                    lw,
                    lh,
                );
            }
        }

        let fs_mut = self.flow.as_mut().unwrap();
        fs_mut.has_prev = true;
        if !had_prev {
            fs_mut.ready = false;
            return Ok(());
        }

        // Coarse-to-fine motion search, finest level = `start` (1 in performance mode).
        let fs = self.flow.as_ref().unwrap();
        let n = fs.luma_curr.len();
        let start = fs.start;
        for l in (start..n).rev() {
            let (lw, lh) = fs.luma_curr[l].size();
            let coarsest = l == n - 1;
            let coarse_size = if coarsest {
                (1, 1)
            } else {
                fs.flow[l + 1].size()
            };
            self.set_fg(FgParams {
                level_size: [lw as f32, lh as f32],
                coarse_size: [coarse_size.0 as f32, coarse_size.1 as f32],
                search_radius: if coarsest { 4 } else { 2 },
                has_coarse: if coarsest { 0 } else { 1 },
                _pad: [0.0; 2],
            });
            let coarse_srv = if coarsest {
                None
            } else {
                Some(fs.flow[l + 1].srv.clone())
            };
            self.dispatch(
                "FrameGen/CS_Flow",
                &[
                    Some(fs.luma_curr[l].srv.clone()),
                    Some(fs.luma_prev[l].srv.clone()),
                    coarse_srv,
                ],
                fs.tmp[l].uav.as_ref().unwrap(),
                lw,
                lh,
            );
            self.dispatch(
                "FrameGen/CS_Smooth",
                &[Some(fs.tmp[l].srv.clone())],
                fs.flow[l].uav.as_ref().unwrap(),
                lw,
                lh,
            );
        }
        self.flow.as_mut().unwrap().ready = true;
        Ok(())
    }

    fn make_flow_state(&self, src: (u32, u32), performance: bool) -> Result<FlowState> {
        // Level 0 is half the game resolution; each next level halves again, down to
        // ~48 px, at most 6 levels (motion range of roughly +-250 game pixels).
        let mut levels = Vec::new();
        let (mut w, mut h) = ((src.0 / 2).max(1), (src.1 / 2).max(1));
        loop {
            levels.push((w, h));
            if levels.len() >= 6 || w.min(h) < 48 {
                break;
            }
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        let mk = |fmt| -> Result<Vec<Target>> {
            levels
                .iter()
                .map(|&(lw, lh)| make_target(&self.device, lw, lh, fmt, false, true))
                .collect()
        };
        Ok(FlowState {
            src,
            performance,
            // Performance mode skips motion search at half res (4x fewer pixels).
            start: if performance && levels.len() > 2 {
                1
            } else {
                0
            },
            luma_curr: mk(DXGI_FORMAT_R16_FLOAT)?,
            luma_prev: mk(DXGI_FORMAT_R16_FLOAT)?,
            flow: mk(DXGI_FORMAT_R16G16_FLOAT)?,
            tmp: mk(DXGI_FORMAT_R16G16_FLOAT)?,
            has_prev: false,
            ready: false,
        })
    }

    // ----------------------------------------------------------------------------------
    // Presenting
    // ----------------------------------------------------------------------------------

    /// Produce the source image for this frame: the latest frame or an interpolated one.
    fn source(
        &mut self,
        source: FrameSource,
    ) -> Result<Option<(ID3D11ShaderResourceView, u32, u32)>> {
        let Some(curr) = self.curr.as_ref() else {
            return Ok(None);
        };
        let (w, h) = curr.size();
        let curr_srv = curr.srv.clone();
        let t = match source {
            FrameSource::Interp(t) if self.can_interpolate() => t.clamp(0.0, 1.0),
            _ => return Ok(Some((curr_srv, w, h))),
        };
        if self.interp.as_ref().map(Target::size) != Some((w, h)) {
            self.interp = Some(make_target(
                &self.device,
                w,
                h,
                self.frame_format(),
                true,
                false,
            )?);
        }
        let fs = self.flow.as_ref().unwrap();
        // Finest flow level may be half or quarter resolution.
        let finest = &fs.flow[fs.start];
        let flow_scale = [w as f32 / finest.w as f32, h as f32 / finest.h as f32];
        let flow_srv = finest.srv.clone();
        let prev_srv = self.prev.as_ref().unwrap().srv.clone();
        let interp_rtv = self.interp.as_ref().unwrap().rtv.clone().unwrap();
        let interp_srv = self.interp.as_ref().unwrap().srv.clone();

        self.set_params(Params {
            src_size: [w as f32, h as f32],
            dst_size: [w as f32, h as f32],
            interp_t: t,
            flow_scale,
            ..self.base_params()
        });
        self.bind_pixel_pipeline();
        unsafe {
            let ctx = &self.ctx;
            ctx.OMSetRenderTargets(Some(&[Some(interp_rtv)]), None);
            ctx.RSSetViewports(Some(&[viewport(0.0, 0.0, w as f32, h as f32)]));
            ctx.PSSetShader(&self.ps["PS_Interp"], None);
            ctx.PSSetShaderResources(0, Some(&[Some(prev_srv), Some(curr_srv), Some(flow_srv)]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None, None]));
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(Some((interp_srv, w, h)))
    }

    /// Run the full pipeline into `backbuffer`. Returns the destination rectangle used.
    pub fn render(
        &mut self,
        backbuffer: &ID3D11RenderTargetView,
        mon_w: u32,
        mon_h: u32,
        settings: &Settings,
        source: FrameSource,
    ) -> Result<Rect> {
        let Some((base_srv, bw, bh)) = self.source(source)? else {
            return Ok(Rect::default());
        };
        let dst = Self::dest_rect(settings, bw, bh, mon_w, mon_h);
        let (dw, dh) = (dst.w as u32, dst.h as u32);
        let sharp = settings.sharpness.clamp(0.0, 1.0);
        let black = [0.0f32, 0.0, 0.0, 1.0];

        // ---- pre-stage + pick the main filter --------------------------------------
        let mut main_src = (base_srv.clone(), bw, bh);
        let main_ps = match settings.scaler {
            ScalerKind::Fsr1 => "PS_Easu",
            ScalerKind::Lanczos | ScalerKind::Anime4k | ScalerKind::Nis => "PS_Lanczos",
            ScalerKind::Bicubic => "PS_Bicubic",
            ScalerKind::Bilinear => "PS_Bilinear",
            ScalerKind::SharpBilinear => "PS_SharpBilinear",
            ScalerKind::Xbr => "PS_Xbr",
            ScalerKind::Integer | ScalerKind::Nearest | ScalerKind::Off => "PS_Nearest",
        };
        let mut nis_direct = false;

        if settings.scaler == ScalerKind::Anime4k {
            main_src = self.run_anime4k(&base_srv, bw, bh)?;
        } else if settings.scaler == ScalerKind::Nis && dw >= bw && dh >= bh {
            // NIS handles up to 2x itself; beyond that it upscales 2x and Lanczos finishes.
            if dw <= bw * 2 && dh <= bh * 2 {
                self.ensure_mid(dw, dh)?;
                let uav = self.mid.as_ref().unwrap().uav.clone().unwrap();
                self.run_nis(&base_srv, bw, bh, &uav, dw, dh, sharp)?;
                nis_direct = true;
            } else {
                let (sw, sh) = (bw * 2, bh * 2);
                if self.stage.as_ref().map(Target::size) != Some((sw, sh)) {
                    self.stage = Some(make_target(
                        &self.device,
                        sw,
                        sh,
                        DXGI_FORMAT_R16G16B16A16_FLOAT,
                        true,
                        true,
                    )?);
                }
                let uav = self.stage.as_ref().unwrap().uav.clone().unwrap();
                self.run_nis(&base_srv, bw, bh, &uav, sw, sh, sharp)?;
                main_src = (self.stage.as_ref().unwrap().srv.clone(), sw, sh);
            }
        }

        // NIS sharpens on its own; everything else uses FSR RCAS when sharpness > 0.
        let use_rcas = sharp > 0.001 && settings.scaler != ScalerKind::Nis;
        self.bind_pixel_pipeline();

        // ---- single pass straight into the back buffer ----------------------------
        if !use_rcas && !nis_direct {
            unsafe { self.ctx.ClearRenderTargetView(backbuffer, &black) };
            self.set_params(Params {
                src_size: [main_src.1 as f32, main_src.2 as f32],
                dst_size: [dw as f32, dh as f32],
                dst_offset: [dst.x as f32, dst.y as f32],
                ..self.base_params()
            });
            self.draw(
                backbuffer,
                dst.x as f32,
                dst.y as f32,
                dw,
                dh,
                main_ps,
                &main_src.0,
            );
            return Ok(dst);
        }

        // ---- pass 1: scale into `mid` ----------------------------------------------
        self.ensure_mid(dw, dh)?;
        let mid_rtv = self.mid.as_ref().unwrap().rtv.clone().unwrap();
        let mid_srv = self.mid.as_ref().unwrap().srv.clone();
        if !nis_direct {
            self.set_params(Params {
                src_size: [main_src.1 as f32, main_src.2 as f32],
                dst_size: [dw as f32, dh as f32],
                ..self.base_params()
            });
            self.draw(&mid_rtv, 0.0, 0.0, dw, dh, main_ps, &main_src.0);
        }

        // ---- pass 2: sharpen / copy into the letterboxed back buffer ---------------
        unsafe { self.ctx.ClearRenderTargetView(backbuffer, &black) };
        self.set_params(Params {
            src_size: [dw as f32, dh as f32],
            dst_size: [dw as f32, dh as f32],
            dst_offset: [dst.x as f32, dst.y as f32],
            // UI 1.0 => 0 stops (max), UI ~0 => 2 stops (subtle).
            rcas_stops: (1.0 - sharp) * 2.0,
            ..self.base_params()
        });
        let final_ps = if use_rcas { "PS_Rcas" } else { "PS_Copy" };
        self.draw(
            backbuffer,
            dst.x as f32,
            dst.y as f32,
            dw,
            dh,
            final_ps,
            &mid_srv,
        );
        Ok(dst)
    }

    fn ensure_mid(&mut self, w: u32, h: u32) -> Result<()> {
        if self.mid.as_ref().map(Target::size) != Some((w, h)) {
            self.mid = Some(make_target(
                &self.device,
                w,
                h,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                true,
                true,
            )?);
        }
        Ok(())
    }

    /// Anime4K CNN x2: 8 convolution passes at source size, then depth-to-space at 2x.
    fn run_anime4k(
        &mut self,
        base: &ID3D11ShaderResourceView,
        w: u32,
        h: u32,
    ) -> Result<(ID3D11ShaderResourceView, u32, u32)> {
        if self.a4k.first().map(Target::size) != Some((w, h)) {
            self.a4k = (0..ANIME4K_PASSES - 1)
                .map(|_| {
                    make_target(
                        &self.device,
                        w,
                        h,
                        DXGI_FORMAT_R16G16B16A16_FLOAT,
                        true,
                        false,
                    )
                })
                .collect::<Result<_>>()?;
        }
        let (sw, sh) = (w * 2, h * 2);
        if self.stage.as_ref().map(Target::size) != Some((sw, sh)) {
            self.stage = Some(make_target(
                &self.device,
                sw,
                sh,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                true,
                true,
            )?);
        }
        self.set_params(Params {
            src_size: [w as f32, h as f32],
            dst_size: [w as f32, h as f32],
            ..self.base_params()
        });
        self.bind_pixel_pipeline();
        let srv = |i: usize| Some(self.a4k[i].srv.clone());
        // Inputs per pass, matching the pass table in anime4k_cnn_x2_m.hlsl.
        for pass in 0..ANIME4K_PASSES - 1 {
            let inputs: Vec<Option<ID3D11ShaderResourceView>> = match pass {
                0 => vec![Some(base.clone())],
                1..=6 => vec![srv(pass - 1)],
                _ => (0..7).map(srv).collect(),
            };
            let rtv = self.a4k[pass].rtv.clone().unwrap();
            self.draw_multi(&rtv, 0.0, 0.0, w, h, &format!("PS_A4K_{pass}"), &inputs);
        }
        let stage_rtv = self.stage.as_ref().unwrap().rtv.clone().unwrap();
        self.draw_multi(
            &stage_rtv,
            0.0,
            0.0,
            sw,
            sh,
            "PS_A4K_8",
            &[Some(base.clone()), srv(7)],
        );
        Ok((self.stage.as_ref().unwrap().srv.clone(), sw, sh))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_nis(
        &self,
        input: &ID3D11ShaderResourceView,
        in_w: u32,
        in_h: u32,
        out: &ID3D11UnorderedAccessView,
        out_w: u32,
        out_h: u32,
        sharpness: f32,
    ) -> Result<()> {
        let cfg = nis_config(sharpness, in_w, in_h, out_w, out_h, self.hdr);
        let key = if self.hdr {
            "NisHdr/CS_Nis"
        } else {
            "Nis/CS_Nis"
        };
        unsafe {
            let ctx = &self.ctx;
            ctx.UpdateSubresource(
                &self.nisbuf,
                0,
                None,
                &cfg as *const NisConfig as *const c_void,
                0,
                0,
            );
            ctx.CSSetShader(&self.cs[key], None);
            ctx.CSSetConstantBuffers(0, Some(&[Some(self.nisbuf.clone())]));
            ctx.CSSetSamplers(0, Some(&[Some(self.linear.clone())]));
            ctx.CSSetShaderResources(
                0,
                Some(&[
                    Some(input.clone()),
                    Some(self.nis_coef.0.clone()),
                    Some(self.nis_coef.1.clone()),
                ]),
            );
            let uavs = [Some(out.clone())];
            ctx.CSSetUnorderedAccessViews(0, 1, Some(uavs.as_ptr()), None);
            ctx.Dispatch(out_w.div_ceil(32), out_h.div_ceil(24), 1);
            let none: [Option<ID3D11UnorderedAccessView>; 1] = [None];
            ctx.CSSetUnorderedAccessViews(0, 1, Some(none.as_ptr()), None);
            ctx.CSSetShaderResources(0, Some(&[None, None, None]));
        }
        Ok(())
    }

    fn dispatch(
        &self,
        key: &str,
        inputs: &[Option<ID3D11ShaderResourceView>],
        out: &ID3D11UnorderedAccessView,
        w: u32,
        h: u32,
    ) {
        unsafe {
            let ctx = &self.ctx;
            ctx.CSSetShader(&self.cs[key], None);
            ctx.CSSetConstantBuffers(
                0,
                Some(&[Some(self.cbuf.clone()), Some(self.fgbuf.clone())]),
            );
            ctx.CSSetSamplers(
                0,
                Some(&[Some(self.point.clone()), Some(self.linear.clone())]),
            );
            ctx.CSSetShaderResources(0, Some(inputs));
            let uavs = [Some(out.clone())];
            ctx.CSSetUnorderedAccessViews(0, 1, Some(uavs.as_ptr()), None);
            ctx.Dispatch(w.div_ceil(8), h.div_ceil(8), 1);
            let none: [Option<ID3D11UnorderedAccessView>; 1] = [None];
            ctx.CSSetUnorderedAccessViews(0, 1, Some(none.as_ptr()), None);
            let clear: Vec<Option<ID3D11ShaderResourceView>> = vec![None; inputs.len().max(1)];
            ctx.CSSetShaderResources(0, Some(&clear));
        }
    }

    fn bind_pixel_pipeline(&self) {
        unsafe {
            let ctx = &self.ctx;
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetSamplers(
                0,
                Some(&[Some(self.point.clone()), Some(self.linear.clone())]),
            );
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            ctx.OMSetBlendState(None, None, 0xffff_ffff);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(
        &self,
        target: &ID3D11RenderTargetView,
        x: f32,
        y: f32,
        w: u32,
        h: u32,
        ps: &str,
        input: &ID3D11ShaderResourceView,
    ) {
        self.draw_multi(target, x, y, w, h, ps, &[Some(input.clone())]);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_multi(
        &self,
        target: &ID3D11RenderTargetView,
        x: f32,
        y: f32,
        w: u32,
        h: u32,
        ps: &str,
        inputs: &[Option<ID3D11ShaderResourceView>],
    ) {
        unsafe {
            let ctx = &self.ctx;
            ctx.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            ctx.RSSetViewports(Some(&[viewport(x, y, w as f32, h as f32)]));
            ctx.PSSetShader(&self.ps[ps], None);
            ctx.PSSetShaderResources(0, Some(inputs));
            ctx.Draw(3, 0);
            let clear: Vec<Option<ID3D11ShaderResourceView>> = vec![None; inputs.len().max(1)];
            ctx.PSSetShaderResources(0, Some(&clear));
            ctx.OMSetRenderTargets(None, None);
        }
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
        if w <= 0 || h <= 0 {
            return;
        }
        self.set_params(self.base_params());
        self.bind_pixel_pipeline();
        unsafe { self.ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff) };
        self.draw(
            backbuffer,
            x as f32,
            y as f32,
            w as u32,
            h as u32,
            "PS_Cursor",
            srv,
        );
        unsafe { self.ctx.OMSetBlendState(None, None, 0xffff_ffff) };
    }

    /// Number box at (x, y). With `second` it shows "first/second". `grey` picks the
    /// EZGG grey instead of yellow. Returns the box height so callers can stack boxes.
    pub fn draw_number(
        &self,
        backbuffer: &ID3D11RenderTargetView,
        x: f32,
        y: f32,
        first: u32,
        second: Option<u32>,
        grey: bool,
    ) -> f32 {
        let digits = |v: u32| v.max(1).ilog10() + 1;
        let first = first.min(9999);
        let na = digits(first);
        let (b, nb) = match second {
            Some(o) => (o.min(9999), digits(o.min(9999))),
            None => (0, 0),
        };
        let glyphs = if nb > 0 { na + 1 + nb } else { na };
        let cell = 4.0;
        let w = (4 * glyphs + 1) as f32 * cell;
        let h = 7.0 * cell;
        self.set_params(Params {
            src_size: [first as f32, na as f32],
            dst_offset: [if grey { 1.0 } else { 0.0 }, 0.0],
            rcas_stops: b as f32,
            interp_t: nb as f32,
            ..self.base_params()
        });
        self.bind_pixel_pipeline();
        unsafe {
            let ctx = &self.ctx;
            ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff);
            ctx.OMSetRenderTargets(Some(&[Some(backbuffer.clone())]), None);
            ctx.RSSetViewports(Some(&[viewport(x, y, w, h)]));
            ctx.PSSetShader(&self.ps["PS_Fps"], None);
            ctx.Draw(3, 0);
            ctx.OMSetBlendState(None, None, 0xffff_ffff);
            ctx.OMSetRenderTargets(None, None);
        }
        h
    }

    /// Frame-time graph (bars, oldest on the left) with a target line.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_graph(
        &mut self,
        backbuffer: &ID3D11RenderTargetView,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        frame_times: &[f32],
        target_ms: f32,
    ) -> Result<()> {
        const N: usize = 120;
        if self.graph.is_none() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: N as u32,
                Height: 1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R32_FLOAT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
            };
            let mut tex = None;
            let mut srv = None;
            unsafe {
                self.device.CreateTexture2D(&desc, None, Some(&mut tex))?;
                self.device.CreateShaderResourceView(
                    tex.as_ref().unwrap(),
                    None,
                    Some(&mut srv),
                )?;
            }
            self.graph = Some((tex.unwrap(), srv.unwrap()));
        }
        let (tex, srv) = self.graph.clone().unwrap();
        let mut data = [0f32; N];
        let take = frame_times.len().min(N);
        data[N - take..].copy_from_slice(&frame_times[frame_times.len() - take..]);
        let ceiling = (target_ms * 3.0)
            .max(data.iter().cloned().fold(0.0, f32::max) * 1.1)
            .max(1.0);
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx
                .Map(&tex, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), mapped.pData as *mut f32, N);
            self.ctx.Unmap(&tex, 0);
        }
        self.set_params(Params {
            src_size: [ceiling, N as f32],
            dst_size: [w, h],
            rcas_stops: target_ms,
            ..self.base_params()
        });
        self.bind_pixel_pipeline();
        unsafe { self.ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff) };
        self.draw(backbuffer, x, y, w as u32, h as u32, "PS_Graph", &srv);
        unsafe { self.ctx.OMSetBlendState(None, None, 0xffff_ffff) };
        Ok(())
    }

    fn base_params(&self) -> Params {
        Params {
            hdr_on: if self.hdr { 1.0 } else { 0.0 },
            ui_scale: self.ui_scale(),
            flow_scale: [1.0, 1.0],
            ..Default::default()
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

    fn set_fg(&self, p: FgParams) {
        unsafe {
            self.ctx.UpdateSubresource(
                &self.fgbuf,
                0,
                None,
                &p as *const FgParams as *const c_void,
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

fn const_buffer(device: &ID3D11Device, size: usize) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: (size as u32).div_ceil(16) * 16,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        ..Default::default()
    };
    let mut buf = None;
    unsafe { device.CreateBuffer(&desc, None, Some(&mut buf))? };
    Ok(buf.unwrap())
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

/// 2x64 RGBA32F texture holding one NIS coefficient table (8 taps per phase).
fn coef_texture(device: &ID3D11Device, table: &[[f32; 8]; 64]) -> Result<ID3D11ShaderResourceView> {
    let flat: Vec<f32> = table.iter().flat_map(|r| r.iter().copied()).collect();
    let desc = D3D11_TEXTURE2D_DESC {
        Width: 2,
        Height: 64,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_IMMUTABLE,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: flat.as_ptr() as *const c_void,
        SysMemPitch: 2 * 16,
        SysMemSlicePitch: 0,
    };
    let mut tex = None;
    let mut srv = None;
    unsafe {
        device.CreateTexture2D(&desc, Some(&init), Some(&mut tex))?;
        device.CreateShaderResourceView(tex.as_ref().unwrap(), None, Some(&mut srv))?;
    }
    Ok(srv.unwrap())
}

fn make_target(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    format: DXGI_FORMAT,
    render_target: bool,
    unordered: bool,
) -> Result<Target> {
    let mut bind = D3D11_BIND_SHADER_RESOURCE.0 as u32;
    if render_target {
        bind |= D3D11_BIND_RENDER_TARGET.0 as u32;
    }
    if unordered {
        bind |= D3D11_BIND_UNORDERED_ACCESS.0 as u32;
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w.max(1),
        Height: h.max(1),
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
    let mut uav = None;
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex_ref = tex.as_ref().unwrap();
        device.CreateShaderResourceView(tex_ref, None, Some(&mut srv))?;
        if render_target {
            device.CreateRenderTargetView(tex_ref, None, Some(&mut rtv))?;
        }
        if unordered {
            device.CreateUnorderedAccessView(tex_ref, None, Some(&mut uav))?;
        }
    }
    Ok(Target {
        tex: tex.unwrap(),
        srv: srv.unwrap(),
        rtv,
        uav,
        w: w.max(1),
        h: h.max(1),
    })
}

#[cfg(test)]
#[path = "renderer_tests.rs"]
mod tests;
