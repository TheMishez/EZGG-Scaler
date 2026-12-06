//! HLSL sources (embedded in the .exe) and runtime compilation via d3dcompiler_47.dll,
//! which ships with every copy of Windows 10/11.

use windows::core::{Error, Result, PCSTR};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D::Fxc::{
    D3DCompile, D3DCOMPILE_ENABLE_STRICTNESS, D3DCOMPILE_OPTIMIZATION_LEVEL3,
};
use windows::Win32::Graphics::Direct3D::ID3DBlob;

const COMMON: &str = include_str!("../shaders/common.hlsl");
const SCALERS: &str = include_str!("../shaders/scalers.hlsl");
const FSR_EASU: &str = include_str!("../shaders/fsr_easu.hlsl");
const FSR_RCAS: &str = include_str!("../shaders/fsr_rcas.hlsl");
const FFX_A: &str = include_str!("../shaders/vendor/fsr/ffx_a.h");
const FFX_FSR1: &str = include_str!("../shaders/vendor/fsr/ffx_fsr1.h");

/// Which source file a shader entry point lives in.
#[derive(Clone, Copy, Debug)]
pub enum Source {
    Scalers,
    FsrEasu,
    FsrRcas,
}

fn with_ffx(body: &str) -> String {
    body.replace("//@@FFX_A@@", FFX_A)
        .replace("//@@FFX_FSR1@@", FFX_FSR1)
}

pub fn full_source(src: Source) -> String {
    let body = match src {
        Source::Scalers => SCALERS.to_string(),
        Source::FsrEasu => with_ffx(FSR_EASU),
        Source::FsrRcas => with_ffx(FSR_RCAS),
    };
    // FSR files carry their own #defines which must come before ffx_a.h, so the
    // pass-specific body goes first only for the defines; common.hlsl has none of
    // the A_* macros so ordering common first is safe.
    format!("{COMMON}\n{body}")
}

/// Compile one entry point. `target` is e.g. "vs_5_0" or "ps_5_0".
pub fn compile(src: Source, entry: &str, target: &str) -> Result<Vec<u8>> {
    let code = full_source(src);
    let entry_c = format!("{entry}\0");
    let target_c = format!("{target}\0");
    let name_c = format!("{src:?}.hlsl\0");

    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let result = unsafe {
        D3DCompile(
            code.as_ptr() as *const _,
            code.len(),
            PCSTR(name_c.as_ptr()),
            None,
            None,
            PCSTR(entry_c.as_ptr()),
            PCSTR(target_c.as_ptr()),
            D3DCOMPILE_OPTIMIZATION_LEVEL3 | D3DCOMPILE_ENABLE_STRICTNESS,
            0,
            &mut blob,
            Some(&mut errors),
        )
    };

    if let Err(e) = result {
        let msg = errors
            .map(|b| unsafe { blob_to_string(&b) })
            .unwrap_or_else(|| e.message().to_string());
        return Err(crate::err(format!(
            "shader {entry} failed to compile: {msg}"
        )));
    }
    let blob = blob.ok_or_else(|| Error::from(E_FAIL))?;
    Ok(unsafe { blob_to_bytes(&blob) })
}

unsafe fn blob_to_bytes(b: &ID3DBlob) -> Vec<u8> {
    std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec()
}

unsafe fn blob_to_string(b: &ID3DBlob) -> String {
    String::from_utf8_lossy(&blob_to_bytes(b)).into_owned()
}

/// Every (source, entry point) pair the renderer uses. Used by the startup code and tests.
pub const PIXEL_SHADERS: &[(Source, &str)] = &[
    (Source::Scalers, "PS_Nearest"),
    (Source::Scalers, "PS_Bilinear"),
    (Source::Scalers, "PS_SharpBilinear"),
    (Source::Scalers, "PS_Bicubic"),
    (Source::Scalers, "PS_Lanczos"),
    (Source::Scalers, "PS_Copy"),
    (Source::Scalers, "PS_Cursor"),
    (Source::Scalers, "PS_Fps"),
    (Source::FsrEasu, "PS_Easu"),
    (Source::FsrRcas, "PS_Rcas"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_shaders_compile() {
        compile(Source::Scalers, "VSMain", "vs_5_0").expect("vertex shader");
        for (src, entry) in PIXEL_SHADERS {
            if let Err(e) = compile(*src, entry, "ps_5_0") {
                panic!("{}", e.message());
            }
        }
    }
}
