//! GPU adapter detection through DXGI and D3D12.
//!
//! Every Windows-Graphics call here runs on a background thread (see
//! [`spawn_scan`]); the UI thread only receives finished [`AdapterInfo`]
//! values over a channel, so COM and D3D12 never touch the event loop.
//!
//! The recommended-adapter choice follows DXGI's own preference: enumerate by
//! `DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE` and take the first hardware adapter
//! whose Shader Model is at least 6.6.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D_SHADER_MODEL_6_6, D3D12_FEATURE_D3D12_OPTIONS7, D3D12_FEATURE_DATA_D3D12_OPTIONS7,
    D3D12_FEATURE_DATA_SHADER_MODEL, D3D12_FEATURE_SHADER_MODEL, D3D12_MESH_SHADER_TIER_1,
    D3D12CreateDevice, ID3D12Device,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IDXGIAdapter1, IDXGIFactory4, IDXGIFactory6,
};
use windows::core::Interface;

/// One detected adapter, ready for display and (later) persistence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterInfo {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_vram_bytes: u64,
    /// The adapter LUID packed into one value (high part, then low).
    pub luid: u64,
    pub is_hardware: bool,
    /// Shader Model 6.6 or newer (the runtime's requirement).
    pub sm66: bool,
    /// Mesh shaders (D3D12_OPTIONS7 MeshShaderPipeline).
    pub mesh_shaders: bool,
    /// Empty when every probe came back clean; a human note otherwise.
    pub note: String,
}

impl AdapterInfo {
    /// Vendor and device IDs in the `1002:744C` form a gamer expects.
    pub fn ids(&self) -> String {
        format!("Vendor {:04X}:{:04X}", self.vendor_id, self.device_id)
    }
}

/// Dedicated VRAM as a display string: whole GiB above one, MiB below.
pub fn vram_gb_string(bytes: u64) -> String {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if gib >= 1.0 {
        format!("{gib:.0} GB")
    } else {
        format!("{:.0} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Kick a scan off on a background thread; poll the receiver from the UI.
pub fn spawn_scan() -> std::sync::mpsc::Receiver<Vec<AdapterInfo>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _handle = std::thread::Builder::new()
        .name("emu-gpu-scan".into())
        .spawn(move || {
            let _ = tx.send(scan());
        });
    rx
}

/// The UI-side scan state, fed by [`ScanWatcher::poll`].
#[derive(Debug)]
pub enum ScanState {
    Scanning,
    Ready(Vec<AdapterInfo>),
}

/// Owns a scan run for one window: start, refresh, poll.
pub struct ScanWatcher {
    state: ScanState,
    rx: Option<std::sync::mpsc::Receiver<Vec<AdapterInfo>>>,
}

impl ScanWatcher {
    pub fn new() -> Self {
        Self {
            state: ScanState::Scanning,
            rx: Some(spawn_scan()),
        }
    }

    pub fn refresh(&mut self) {
        self.state = ScanState::Scanning;
        self.rx = Some(spawn_scan());
    }

    pub fn state(&self) -> &ScanState {
        &self.state
    }

    /// Drain the channel if the scan finished; call every frame. Returns
    /// `true` when the state changed this frame.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = self.rx.take() else {
            return false;
        };
        match rx.try_recv() {
            Ok(adapters) => {
                self.state = ScanState::Ready(adapters);
                true
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.state = ScanState::Ready(Vec::new());
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.rx = Some(rx);
                false
            }
        }
    }
}

impl Default for ScanWatcher {
    fn default() -> Self {
        Self::new()
    }
}

/// Enumerate every DXGI adapter and probe the hardware ones with a
/// throwaway D3D12 device. The returned list puts hardware adapters in
/// DXGI's high-performance preference order, so
/// [`pick_recommended`] can simply take the first SM 6.6 one.
pub fn scan() -> Vec<AdapterInfo> {
    // SAFETY: plain DXGI factory creation and adapter enumeration.
    let factory = match unsafe { CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)) }
    {
        Ok(factory) => factory,
        Err(err) => {
            return vec![AdapterInfo {
                name: "GPU detection failed".into(),
                vendor_id: 0,
                device_id: 0,
                dedicated_vram_bytes: 0,
                luid: 0,
                is_hardware: false,
                sm66: false,
                mesh_shaders: false,
                note: format!("CreateDXGIFactory2 failed: {err}"),
            }];
        }
    };

    let mut adapters = Vec::new();
    for index in 0.. {
        // SAFETY: enumeration on a live factory; GetDesc1 fills a plain struct.
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(_) => break,
        };
        let desc = match unsafe { adapter.GetDesc1() } {
            Ok(desc) => desc,
            Err(_) => continue,
        };
        let name = String::from_utf16_lossy(&desc.Description)
            .trim_end_matches('\0')
            .to_string();
        let is_hardware = !software(&desc);
        let (sm66, mesh_shaders, note) = if is_hardware {
            probe(&adapter)
        } else {
            (false, false, String::new())
        };
        adapters.push(AdapterInfo {
            name,
            vendor_id: desc.VendorId,
            device_id: desc.DeviceId,
            dedicated_vram_bytes: desc.DedicatedVideoMemory as u64,
            luid: pack_luid(&desc),
            is_hardware,
            sm66,
            mesh_shaders,
            note,
        });
    }

    // Reorder the hardware adapters by DXGI's high-performance preference,
    // the same enumeration the runtime's preferred-device picker walks
    // (host.rs:285-293). Stable sort keeps any software adapters at the end
    // in their original order.
    // SAFETY: plain interface query and preference enumeration.
    if let Ok(factory6) = factory.cast::<IDXGIFactory6>() {
        let mut order: HashMap<u64, u32> = HashMap::new();
        for index in 0.. {
            // SAFETY: preference enumeration on a live factory.
            let Ok(adapter) = (unsafe {
                factory6.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                    index,
                    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                )
            }) else {
                break;
            };
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                continue;
            };
            order.insert(pack_luid(&desc), index);
        }
        if !order.is_empty() {
            adapters.sort_by_key(|a| {
                (
                    a.is_hardware,
                    order.get(&a.luid).copied().unwrap_or(u32::MAX),
                )
            });
        }
    }
    // One card per LUID: some driver setups enumerate an adapter twice.
    // The first entry per LUID in the (now preference-ordered) list is kept.
    let mut seen = std::collections::HashSet::new();
    adapters.retain(|a| seen.insert(a.luid));
    // This machine's driver exposes one and the same card twice with two
    // LUIDs (two entries of "AMD Radeon RX 9070 XT" 1002:7550 16 GB, probed
    // separately), so identical twins by name, ids and VRAM collapse too —
    // the first in preference order is the one the runtime would pick.
    let mut models = std::collections::HashSet::new();
    adapters.retain(|a| {
        models.insert((
            a.name.clone(),
            a.vendor_id,
            a.device_id,
            a.dedicated_vram_bytes,
        ))
    });
    adapters
}

/// Which adapter this launcher would pick: the first hardware Shader-Model-6.6 adapter in DXGI's high-performance
/// preference order (which `scan` already produced), falling back — only
/// when nothing reaches SM 6.6 — to the hardware adapter with the largest
/// dedicated VRAM. Software adapters are never recommended.
pub fn pick_recommended(adapters: &[AdapterInfo]) -> Option<usize> {
    adapters
        .iter()
        .position(|a| a.is_hardware && a.sm66)
        .or_else(|| {
            adapters
                .iter()
                .enumerate()
                .filter(|(_, a)| a.is_hardware)
                .max_by_key(|(_, a)| a.dedicated_vram_bytes)
                .map(|(index, _)| index)
        })
}

/// Probe one hardware adapter with a throwaway D3D12 device: Shader Model
/// 6.6 and mesh shaders. The device is released when this function returns.
fn probe(adapter: &IDXGIAdapter1) -> (bool, bool, String) {
    // SAFETY: plain D3D12 device creation on an enumerated adapter; the
    // device is dropped (released) at the end of this function.
    let device: Option<ID3D12Device> = unsafe {
        let mut device = None;
        if let Err(err) = D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, &mut device) {
            return (
                false,
                false,
                format!("D3D12 device creation failed ({err})"),
            );
        }
        device
    };
    let Some(device) = device else {
        return (false, false, "D3D12 device creation failed".into());
    };
    // SAFETY: feature structures of the requested type and size.
    unsafe {
        let mut sm = D3D12_FEATURE_DATA_SHADER_MODEL {
            HighestShaderModel: D3D_SHADER_MODEL_6_6,
        };
        let sm66 = device
            .CheckFeatureSupport(
                D3D12_FEATURE_SHADER_MODEL,
                (&raw mut sm).cast(),
                std::mem::size_of_val(&sm) as u32,
            )
            .is_ok_and(|()| sm.HighestShaderModel.0 >= D3D_SHADER_MODEL_6_6.0);
        let mut options7 = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
        let mesh_shaders = device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS7,
                (&raw mut options7).cast(),
                std::mem::size_of_val(&options7) as u32,
            )
            .is_ok_and(|()| options7.MeshShaderTier.0 >= D3D12_MESH_SHADER_TIER_1.0);
        (sm66, mesh_shaders, String::new())
    }
}

/// Whether the adapter is a software one: the WARP flag, or Microsoft's software renderer device (0x1414:0x008c).
fn software(desc: &DXGI_ADAPTER_DESC1) -> bool {
    desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0
        || (desc.VendorId == 0x1414 && desc.DeviceId == 0x8c)
}

fn pack_luid(desc: &DXGI_ADAPTER_DESC1) -> u64 {
    ((desc.AdapterLuid.HighPart as u64) << 32) | desc.AdapterLuid.LowPart as u64
}
