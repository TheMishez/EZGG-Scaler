//! GPU / display discovery and D3D11 device creation.

use windows::core::{Interface, Result};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput6,
    DXGI_ADAPTER_FLAG_SOFTWARE,
};
use windows::Win32::Graphics::Gdi::HMONITOR;

/// A graphics card the scaler can run on.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GpuInfo {
    pub index: i32,
    pub name: String,
}

fn adapter_name(adapter: &IDXGIAdapter1) -> Option<(String, bool)> {
    let desc = unsafe { adapter.GetDesc1() }.ok()?;
    let software = desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
    let len = desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.Description.len());
    Some((String::from_utf16_lossy(&desc.Description[..len]), software))
}

fn hardware_adapters() -> Vec<(IDXGIAdapter1, String)> {
    let mut out = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return out;
    };
    let mut i = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(i) } {
        i += 1;
        if let Some((name, software)) = adapter_name(&adapter) {
            if !software {
                out.push((adapter, name));
            }
        }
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

const LEVELS: [windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL; 4] = [
    D3D_FEATURE_LEVEL_11_1,
    D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_10_0,
];

/// Create the device on a specific adapter.
pub fn create_device_on(
    adapter: &IDXGIAdapter1,
) -> Result<(ID3D11Device, ID3D11DeviceContext, String)> {
    let name = adapter_name(adapter).map(|(n, _)| n).unwrap_or_default();
    let mut device = None;
    let mut ctx = None;
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&LEVELS),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )?;
    }
    Ok((device.unwrap(), ctx.unwrap(), name))
}

/// Create the D3D11 device on the chosen GPU (-1 = Windows default). Returns the GPU name.
pub fn create_device(gpu: i32) -> Result<(ID3D11Device, ID3D11DeviceContext, String)> {
    let mut adapters = hardware_adapters();
    if gpu >= 0 && (gpu as usize) < adapters.len() {
        let (adapter, _) = adapters.swap_remove(gpu as usize);
        return create_device_on(&adapter);
    }
    let default_name = adapters.first().map(|(_, n)| n.clone()).unwrap_or_default();
    let mut device = None;
    let mut ctx = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&LEVELS),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )?;
    }
    Ok((device.unwrap(), ctx.unwrap(), default_name))
}

/// The adapter + output (monitor connection) that drives `monitor`.
pub fn find_output(monitor: HMONITOR) -> Option<(IDXGIAdapter1, IDXGIOutput)> {
    let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok()?;
    let mut a = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(a) } {
        a += 1;
        let mut o = 0;
        while let Ok(output) = unsafe { adapter.EnumOutputs(o) } {
            o += 1;
            if let Ok(desc) = unsafe { output.GetDesc() } {
                if desc.Monitor == monitor {
                    return Some((adapter, output));
                }
            }
        }
    }
    None
}

/// Whether Windows HDR is switched on for this output.
pub fn output_is_hdr(output: &IDXGIOutput) -> bool {
    output
        .cast::<IDXGIOutput6>()
        .ok()
        .and_then(|o6| unsafe { o6.GetDesc1() }.ok())
        .map(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
        .unwrap_or(false)
}

/// (LowPart, HighPart) of an adapter's LUID — identifies a GPU across APIs.
pub fn adapter_luid(adapter: &IDXGIAdapter1) -> Option<(u32, i32)> {
    let d = unsafe { adapter.GetDesc1() }.ok()?;
    Some((d.AdapterLuid.LowPart, d.AdapterLuid.HighPart))
}

/// LUID and name of the GPU a device runs on.
pub fn device_adapter(device: &ID3D11Device) -> Option<((u32, i32), String)> {
    let dxgi: windows::Win32::Graphics::Dxgi::IDXGIDevice = device.cast().ok()?;
    let adapter: IDXGIAdapter1 = unsafe { dxgi.GetAdapter() }.ok()?.cast().ok()?;
    let name = adapter_name(&adapter).map(|(n, _)| n).unwrap_or_default();
    Some((adapter_luid(&adapter)?, name))
}
