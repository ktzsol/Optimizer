use serde::{Deserialize, Serialize};
use specta::Type;

/// Outcome of checking a binary's Authenticode signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SignatureStatus {
    /// Verification hasn't completed yet (queued on the signature worker).
    Pending,
    /// Valid embedded or catalog signature.
    Signed,
    /// No signature found.
    Unsigned,
    /// A signature exists but fails verification (tampered, revoked cache, untrusted root...).
    Invalid,
    /// MSIX/Store app under WindowsApps; identity is enforced by the package system.
    Packaged,
    /// Couldn't be checked (path unreadable, file gone, API error).
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SignatureInfo {
    pub status: SignatureStatus,
    /// Subject of the signing certificate, when status is `Signed`.
    pub publisher: Option<String>,
    /// Signature came from a security catalog rather than being embedded in the file.
    pub catalog_signed: bool,
    /// Signer chain ends in a Microsoft root certificate.
    pub microsoft_rooted: bool,
}

impl SignatureInfo {
    pub fn with_status(status: SignatureStatus) -> Self {
        Self {
            status,
            publisher: None,
            catalog_signed: false,
            microsoft_rooted: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

/// Scores at or above this are at least `Medium` risk.
pub const MEDIUM_RISK_SCORE: u8 = 30;
/// Scores at or above this are `High` risk.
pub const HIGH_RISK_SCORE: u8 = 60;

impl Risk {
    /// The one place the Low/Medium/High thresholds live.
    pub fn from_score(score: u8) -> Risk {
        if score >= HIGH_RISK_SCORE {
            Risk::High
        } else if score >= MEDIUM_RISK_SCORE {
            Risk::Medium
        } else {
            Risk::Low
        }
    }
}

/// One human-readable signal that contributed to a process's score.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Reason {
    /// Stable machine-readable code, e.g. `masquerade`.
    pub code: String,
    pub text: String,
    /// Points added (positive) or removed (negative) from the score.
    pub weight: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent_pid: Option<u32>,
    pub parent_name: Option<String>,
    pub name: String,
    /// `None` when the OS refuses to reveal it (typically when not elevated).
    pub exe_path: Option<String>,
    pub user: Option<String>,
    /// Seconds since the Unix epoch.
    pub start_time: u64,
    /// Share of total CPU capacity (0-100), not per-core.
    pub cpu_percent: f32,
    /// Mean `cpu_percent` over the recent sampling window.
    pub cpu_avg_percent: f32,
    pub memory_bytes: u64,
    /// Read + write throughput. Includes network and pipe traffic, not just disk.
    pub io_bytes_per_sec: f64,
    pub signature: SignatureInfo,
    /// 0-100. Higher means more suspicious; never a malware verdict.
    pub score: u8,
    pub risk: Risk,
    pub reasons: Vec<Reason>,
}

/// Whole-system load, sampled alongside the process list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SystemLoad {
    /// Whole-system CPU use 0..=100. `None` until two samples exist (sysinfo needs a delta).
    pub cpu_percent: Option<f32>,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub uptime_secs: u64,
    /// Busiest GPU engine 0..=100 across adapters (Task Manager style). None on the first sample or when a reading fails.
    pub gpu_percent: Option<f32>,
    /// False when the GPU Engine performance counters can't be opened (old WDDM, some VMs); the UI then hides the GPU meter.
    pub gpu_supported: bool,
    /// Effective CPU clock in MHz (Task Manager's "Speed"): base frequency × % Processor Performance.
    pub cpu_mhz: Option<u32>,
    /// CPU package temperature in °C. Needs the PawnIO driver and admin; None otherwise.
    pub cpu_temp_c: Option<f32>,
    /// Current GPU core clock in MHz for the main adapter (D3DKMT node perf data).
    pub gpu_mhz: Option<u32>,
    /// GPU temperature in °C for the main adapter (D3DKMT adapter perf data).
    pub gpu_temp_c: Option<f32>,
    /// Dedicated VRAM in use on the main adapter, system-wide (PDH GPU Adapter Memory).
    pub gpu_vram_used_bytes: Option<u64>,
    /// Dedicated VRAM size of the main adapter (DXGI).
    pub gpu_vram_total_bytes: Option<u64>,
    /// Per-logical-processor CPU use 0..=100 (sysinfo, time-based like cpu_percent), one inner Vec per sample,
    /// oldest first, newest last; at most 30 samples (~60 s). Empty until the second sample.
    pub cpu_thread_history: Vec<Vec<f32>>,
    /// Current VRAM clock in MHz for the main adapter (D3DKMT adapter perf data MemoryFrequency;
    /// verified equal to nvidia-smi clocks.mem on an RTX 5080). None when unavailable or 0.
    pub gpu_mem_mhz: Option<u32>,
    /// CPU package power in watts (RAPL package energy via PawnIO; needs admin). None when unavailable.
    pub cpu_power_w: Option<f32>,
    /// GPU board power in watts for the main adapter (NVML; NVIDIA only). None when unavailable.
    pub gpu_power_w: Option<f32>,
}
