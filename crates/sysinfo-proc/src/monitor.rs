//! Background process sampler.
//!
//! A sampler thread refreshes process data on a fixed cadence and publishes an immutable
//! snapshot; readers (the UI poll) only clone the latest snapshot, so irregular polling
//! never distorts CPU deltas. Signature checks run on worker threads and never block
//! the sampler: unresolved binaries report [`SignatureStatus::Pending`] until done.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, UNIX_EPOCH};

use core_types::{ProcessInfo, SignatureInfo, SignatureStatus, SystemLoad};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, Uid, UpdateKind, Users};

use crate::cpu_clock::CpuClockProbe;
use crate::gpu_kmt::{KmtAdapter, choose_adapter, dxgi_candidates};
use crate::gpu_load::{GpuProbe, GpuReading};
use crate::nvml::Nvml;
use crate::scoring::{self, ParentFacts, ProcessFacts, ScoringContext};
use crate::signature;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(2);
/// Samples averaged for the "sustained CPU" signal (about 20 s).
const CPU_WINDOW: usize = 10;
const SIGNATURE_WORKERS: usize = 2;
/// Cached signature verdicts kept before pruning ones for binaries that aren't running.
const SIGNATURE_CACHE_LIMIT: usize = 2000;

/// Identifies a binary on disk; a changed size or mtime invalidates the cached verdict.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SigKey {
    path: PathBuf,
    len: u64,
    modified_secs: u64,
}

impl SigKey {
    fn for_path(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        let modified_secs = meta
            .modified()
            .ok()
            .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        Some(Self { path: path.to_path_buf(), len: meta.len(), modified_secs })
    }
}

struct Shared {
    snapshot: RwLock<Vec<ProcessInfo>>,
    load: RwLock<SystemLoad>,
    signatures: Mutex<HashMap<SigKey, SignatureInfo>>,
    in_flight: Mutex<HashSet<SigKey>>,
    /// CPU temperature published by an external source (see `set_cpu_temp`).
    cpu_temp: RwLock<Option<f32>>,
    /// CPU package power published by an external source (see `set_cpu_power`).
    cpu_power: RwLock<Option<f32>>,
}

/// Pure: `load` with its CPU temperature and power replaced by `temp` / `power` (non-finite → None).
fn overlay(mut load: SystemLoad, temp: Option<f32>, power: Option<f32>) -> SystemLoad {
    load.cpu_temp_c = temp.filter(|c| c.is_finite());
    load.cpu_power_w = power.filter(|w| w.is_finite());
    load
}

/// Handle to the running sampler. Dropping it stops the sampler thread.
pub struct ProcessMonitor {
    shared: Arc<Shared>,
    /// Dropping the sender wakes the sampler out of its wait and ends it.
    stop: Option<Sender<()>>,
    sampler: Option<JoinHandle<()>>,
}

impl ProcessMonitor {
    /// Takes a first synchronous sample so the first `snapshot()` is already populated,
    /// then keeps sampling in the background.
    pub fn start() -> Self {
        let shared = Arc::new(Shared {
            snapshot: RwLock::new(Vec::new()),
            load: RwLock::new(empty_load()),
            signatures: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashSet::new()),
            cpu_temp: RwLock::new(None),
            cpu_power: RwLock::new(None),
        });

        let (sig_tx, sig_rx) = mpsc::channel::<SigKey>();
        let sig_rx = Arc::new(Mutex::new(sig_rx));
        for _ in 0..SIGNATURE_WORKERS {
            let shared = Arc::clone(&shared);
            let rx = Arc::clone(&sig_rx);
            thread::Builder::new()
                .name("signature-worker".into())
                .spawn(move || signature_worker(&shared, &rx))
                .expect("spawn signature worker");
        }

        let mut sampler = Sampler::new(Arc::clone(&shared), sig_tx);
        sampler.sample();

        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let handle = thread::Builder::new()
            .name("process-sampler".into())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = stop_rx.recv_timeout(SAMPLE_INTERVAL) {
                    sampler.sample();
                }
            })
            .expect("spawn process sampler");

        Self { shared, stop: Some(stop_tx), sampler: Some(handle) }
    }

    /// Latest published snapshot, highest score first.
    pub fn snapshot(&self) -> Vec<ProcessInfo> {
        self.shared.snapshot.read().map(|s| s.clone()).unwrap_or_default()
    }

    /// Latest published system load (CPU %, memory, uptime, GPU, clock), with the CPU temperature
    /// overlaid from `set_cpu_temp` / `set_cpu_power` (None until an external source publishes one).
    pub fn load(&self) -> SystemLoad {
        let load = self.shared.load.read().map(|l| l.clone()).unwrap_or_else(|_| empty_load());
        let temp = self.shared.cpu_temp.read().ok().and_then(|t| *t);
        let power = self.shared.cpu_power.read().ok().and_then(|p| *p);
        overlay(load, temp, power)
    }

    /// Publishes the CPU temperature from an external source. Non-finite → None.
    pub fn set_cpu_temp(&self, celsius: Option<f32>) {
        if let Ok(mut t) = self.shared.cpu_temp.write() {
            *t = celsius.filter(|c| c.is_finite());
        }
    }

    /// Publishes the CPU package power from an external source. Non-finite → None.
    pub fn set_cpu_power(&self, watts: Option<f32>) {
        if let Ok(mut p) = self.shared.cpu_power.write() {
            *p = watts.filter(|w| w.is_finite());
        }
    }
}

impl Drop for ProcessMonitor {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(handle) = self.sampler.take() {
            let _ = handle.join();
        }
    }
}

fn signature_worker(shared: &Shared, rx: &Mutex<Receiver<SigKey>>) {
    loop {
        // Hold the receiver lock only while waiting for work, not while verifying.
        let key = match rx.lock() {
            Ok(guard) => guard.recv(),
            Err(_) => return,
        };
        let Ok(key) = key else { return };

        // A panic inside verification must not kill the worker or leave the key stuck in `in_flight`.
        let info = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| signature::verify(&key.path)))
            .unwrap_or_else(|_| SignatureInfo::with_status(SignatureStatus::Unknown));
        if let Ok(mut cache) = shared.signatures.lock() {
            cache.insert(key.clone(), info);
        }
        if let Ok(mut in_flight) = shared.in_flight.lock() {
            in_flight.remove(&key);
        }
    }
}

type ProcKey = (u32, u64);

fn empty_load() -> SystemLoad {
    SystemLoad {
        cpu_percent: None,
        memory_used_bytes: 0,
        memory_total_bytes: 0,
        uptime_secs: 0,
        gpu_percent: None,
        gpu_supported: false,
        cpu_mhz: None,
        cpu_temp_c: None,
        gpu_mhz: None,
        gpu_temp_c: None,
        gpu_vram_used_bytes: None,
        gpu_vram_total_bytes: None,
        cpu_thread_history: Vec::new(),
        gpu_mem_mhz: None,
        cpu_power_w: None,
        gpu_power_w: None,
    }
}

/// Samples of per-thread CPU use kept for the heatmap (2 s each, about 60 s).
pub(crate) const CPU_THREAD_HISTORY: usize = 30;

/// Pure: NaN → 0.0, others clamped to 0..=100.
fn thread_usages(raw: impl IntoIterator<Item = f32>) -> Vec<f32> {
    raw.into_iter().map(|v| if v.is_nan() { 0.0 } else { v.clamp(0.0, 100.0) }).collect()
}

/// Pure: an empty `sample` is ignored; a changed thread count clears the history first.
fn push_capped(history: &mut VecDeque<Vec<f32>>, sample: Vec<f32>, cap: usize) {
    if sample.is_empty() {
        return;
    }
    if history.back().is_some_and(|last| last.len() != sample.len()) {
        history.clear();
    }
    history.push_back(sample);
    while history.len() > cap {
        history.pop_front();
    }
}

/// sysinfo's first CPU reading has no delta, so it is withheld; later ones are clamped, NaN dropped.
fn cpu_reading(first: bool, raw: f32) -> Option<f32> {
    if first || raw.is_nan() { None } else { Some(raw.clamp(0.0, 100.0)) }
}

struct Sampler {
    shared: Arc<Shared>,
    sig_tx: Sender<SigKey>,
    system: System,
    users: Users,
    user_names: HashMap<Uid, String>,
    ctx: ScoringContext,
    logical_cpus: f32,
    last_sample: Instant,
    cpu_history: HashMap<ProcKey, VecDeque<f32>>,
    sig_keys: HashMap<ProcKey, SigKey>,
    first_sample: bool,
    gpu: Option<GpuProbe>,
    cpu_clock: Option<CpuClockProbe>,
    /// Main adapter (packed LUID, dedicated VRAM bytes), chosen once from DXGI + the active engine LUIDs.
    gpu_main: Option<(i64, u64)>,
    kmt: Option<KmtAdapter>,
    /// NVML session for the main adapter's board power; None for non-NVIDIA or when it failed to open.
    nvml: Option<Nvml>,
    /// True once the adapter pick succeeded or its single retry has been spent.
    gpu_pick_done: bool,
    gpu_pick_attempts: u8,
    /// Samples to skip before the retry of a failed pick.
    gpu_pick_wait: u32,
    /// Per-thread CPU use, one entry per sample (oldest first), capped at `CPU_THREAD_HISTORY`.
    thread_history: VecDeque<Vec<f32>>,
}

/// Samples between a failed adapter pick and its one retry (about a minute).
const GPU_PICK_RETRY_SAMPLES: u32 = 30;

impl Sampler {
    fn new(shared: Arc<Shared>, sig_tx: Sender<SigKey>) -> Self {
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned());
        let logical_cpus = thread::available_parallelism().map_or(1, usize::from) as f32;
        Self {
            shared,
            sig_tx,
            system: System::new(),
            users: Users::new_with_refreshed_list(),
            user_names: HashMap::new(),
            ctx: ScoringContext::new(&system_root),
            logical_cpus,
            last_sample: Instant::now(),
            cpu_history: HashMap::new(),
            sig_keys: HashMap::new(),
            first_sample: true,
            gpu: GpuProbe::open(),
            cpu_clock: CpuClockProbe::open(),
            gpu_main: None,
            kmt: None,
            nvml: None,
            gpu_pick_done: false,
            gpu_pick_attempts: 0,
            gpu_pick_wait: 0,
            thread_history: VecDeque::new(),
        }
    }

    fn user_name(&mut self, uid: &Uid) -> Option<String> {
        if let Some(name) = self.user_names.get(uid) {
            return Some(name.clone());
        }
        let name = self.users.get_user_by_id(uid).map(|u| u.name().to_owned())?;
        self.user_names.insert(uid.clone(), name.clone());
        Some(name)
    }

    fn signature_for(&self, key: Option<&SigKey>) -> SignatureInfo {
        let Some(key) = key else {
            return SignatureInfo::with_status(SignatureStatus::Unknown);
        };
        if let Some(info) = self.shared.signatures.lock().ok().and_then(|c| c.get(key).cloned()) {
            return info;
        }
        let newly_queued = self.shared.in_flight.lock().is_ok_and(|mut f| f.insert(key.clone()));
        if newly_queued {
            let _ = self.sig_tx.send(key.clone());
        }
        SignatureInfo::with_status(SignatureStatus::Pending)
    }

    /// Chooses the main GPU once the engine counter has shown which adapters are active; a failed
    /// pick is retried a single time ~30 samples later.
    fn pick_gpu(&mut self, reading: &GpuReading) {
        if self.gpu_pick_done || reading.engine_luids.is_empty() {
            return;
        }
        if self.gpu_pick_wait > 0 {
            self.gpu_pick_wait -= 1;
            return;
        }
        let picked = choose_adapter(&dxgi_candidates(), &reading.engine_luids);
        let kmt = picked.and_then(|(luid, _)| {
            let nodes: Vec<u32> = reading.engines.iter().filter(|(l, _)| *l == luid).map(|&(_, e)| e).collect();
            KmtAdapter::open(luid, nodes)
        });
        let succeeded = kmt.is_some();
        // One NVML open per successful pick, never per sample.
        self.nvml = kmt.as_ref().and_then(KmtAdapter::pci_address).and_then(Nvml::open);
        self.gpu_main = picked;
        self.kmt = kmt;
        self.gpu_pick_attempts = self.gpu_pick_attempts.saturating_add(1);
        if succeeded || self.gpu_pick_attempts >= 2 {
            self.gpu_pick_done = true;
        } else {
            self.gpu_pick_wait = GPU_PICK_RETRY_SAMPLES;
        }
    }

    fn sample(&mut self) {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        let reading = if self.first_sample { None } else { self.gpu.as_mut().and_then(GpuProbe::read) };
        if let Some(r) = &reading {
            self.pick_gpu(r);
        }
        if !self.first_sample {
            let usages = thread_usages(self.system.cpus().iter().map(sysinfo::Cpu::cpu_usage));
            push_capped(&mut self.thread_history, usages, CPU_THREAD_HISTORY);
        }
        let kmt = self.kmt.as_ref().map(KmtAdapter::read).unwrap_or_default();
        let gpu_vram_used_bytes = self.gpu_main.and_then(|(luid, _)| {
            reading.as_ref()?.dedicated_used.iter().find(|(l, _)| *l == luid).map(|&(_, used)| used)
        });
        let gpu_vram_total_bytes = self.gpu_main.map(|(_, total)| total).filter(|&t| t > 0);
        let cpu_mhz = if self.first_sample { None } else { self.cpu_clock.as_mut().and_then(CpuClockProbe::read) };
        let gpu_power_w =
            self.nvml.as_ref().and_then(Nvml::read_watts).filter(|w| w.is_finite() && (0.0..=2000.0).contains(w));
        let load = SystemLoad {
            cpu_percent: cpu_reading(self.first_sample, self.system.global_cpu_usage()),
            memory_used_bytes: self.system.used_memory(),
            memory_total_bytes: self.system.total_memory(),
            uptime_secs: System::uptime(),
            gpu_percent: reading.as_ref().and_then(|r| r.percent),
            gpu_supported: self.gpu.is_some(),
            cpu_mhz,
            cpu_temp_c: None,
            gpu_mhz: kmt.core_mhz,
            gpu_temp_c: kmt.temp_c,
            gpu_vram_used_bytes,
            gpu_vram_total_bytes,
            cpu_thread_history: self.thread_history.iter().cloned().collect(),
            gpu_mem_mhz: kmt.mem_mhz,
            cpu_power_w: None,
            gpu_power_w,
        };
        self.first_sample = false;
        if let Ok(mut slot) = self.shared.load.write() {
            *slot = load;
        }

        let refresh = ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .with_disk_usage()
            .with_exe(UpdateKind::OnlyIfNotSet)
            .with_user(UpdateKind::OnlyIfNotSet);
        self.system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);

        let now = Instant::now();
        let elapsed = now.duration_since(self.last_sample).as_secs_f64().max(0.001);
        self.last_sample = now;

        // pid -> (name, start_time) for parent resolution.
        let identities: HashMap<Pid, (String, u64)> = self
            .system
            .processes()
            .iter()
            .map(|(pid, p)| (*pid, (p.name().to_string_lossy().into_owned(), p.start_time())))
            .collect();

        let mut live: HashSet<ProcKey> = HashSet::with_capacity(identities.len());
        let mut infos = Vec::with_capacity(identities.len());

        let pids: Vec<Pid> = self.system.processes().keys().copied().collect();
        for pid in pids {
            let Some(process) = self.system.process(pid) else { continue };

            let pid_u32 = pid.as_u32();
            let start_time = process.start_time();
            let key = (pid_u32, start_time);
            live.insert(key);

            let name = process.name().to_string_lossy().into_owned();
            let exe_path = process.exe().map(Path::to_path_buf);
            let cpu_percent = (process.cpu_usage() / self.logical_cpus).clamp(0.0, 100.0);
            let memory_bytes = process.memory();
            let io = process.disk_usage();
            let parent_pid = process.parent();
            let uid = process.user_id().cloned();

            // On a process's first sample sysinfo reports its lifetime I/O total, not a delta,
            // so only report a rate once we've seen the process before.
            let seen_before = self.cpu_history.contains_key(&key);
            let io_bytes_per_sec =
                if seen_before { (io.read_bytes + io.written_bytes) as f64 / elapsed } else { 0.0 };

            let history = self.cpu_history.entry(key).or_default();
            history.push_back(cpu_percent);
            if history.len() > CPU_WINDOW {
                history.pop_front();
            }
            let cpu_avg_percent = history.iter().sum::<f32>() / history.len() as f32;

            // Only successful lookups are cached; an unreadable path/metadata is retried.
            let sig_key = match self.sig_keys.get(&key) {
                Some(cached) => Some(cached.clone()),
                None => {
                    let computed = exe_path.as_deref().and_then(SigKey::for_path);
                    if let Some(k) = &computed {
                        self.sig_keys.insert(key, k.clone());
                    }
                    computed
                }
            };
            let signature = if exe_path.is_none() {
                SignatureInfo::with_status(SignatureStatus::Unknown)
            } else {
                self.signature_for(sig_key.as_ref())
            };

            let parent = parent_pid.and_then(|p| identities.get(&p));
            let facts = ProcessFacts {
                pid: pid_u32,
                name: name.clone(),
                exe_path: exe_path.as_ref().map(|p| p.to_string_lossy().into_owned()),
                start_time,
                parent: parent.map(|(n, s)| ParentFacts { name: n.clone(), start_time: *s }),
                signature: signature.clone(),
                cpu_avg_percent,
                has_persistence: false,
            };
            let verdict = scoring::score(&self.ctx, &facts);

            infos.push(ProcessInfo {
                pid: pid_u32,
                parent_pid: parent_pid.map(Pid::as_u32),
                parent_name: parent.map(|(n, _)| n.clone()),
                name,
                exe_path: facts.exe_path,
                user: uid.and_then(|u| self.user_name(&u)),
                start_time,
                cpu_percent,
                cpu_avg_percent,
                memory_bytes,
                io_bytes_per_sec,
                signature,
                score: verdict.score,
                risk: verdict.risk,
                reasons: verdict.reasons,
            });
        }

        self.cpu_history.retain(|k, _| live.contains(k));
        self.sig_keys.retain(|k, _| live.contains(k));

        // Verdicts for binaries no longer running (e.g. short-lived installer temp exes) would
        // otherwise accumulate forever; drop them once the cache grows large.
        if let Ok(mut cache) = self.shared.signatures.lock()
            && cache.len() > SIGNATURE_CACHE_LIMIT
        {
            let running: HashSet<&SigKey> = self.sig_keys.values().collect();
            cache.retain(|k, _| running.contains(k));
        }

        infos.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        if let Ok(mut snapshot) = self.shared.snapshot.write() {
            *snapshot = infos;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::Risk;

    #[test]
    fn overlay_sets_cpu_temp() {
        assert_eq!(overlay(empty_load(), Some(50.0), None).cpu_temp_c, Some(50.0));
        assert_eq!(overlay(empty_load(), Some(f32::NAN), None).cpu_temp_c, None);
        assert_eq!(overlay(empty_load(), None, None).cpu_temp_c, None);
    }

    #[test]
    fn overlay_sets_cpu_power() {
        assert_eq!(overlay(empty_load(), None, Some(65.5)).cpu_power_w, Some(65.5));
        assert_eq!(overlay(empty_load(), None, Some(f32::INFINITY)).cpu_power_w, None);
        assert_eq!(overlay(empty_load(), Some(50.0), None).cpu_power_w, None);
    }

    #[test]
    fn cpu_reading_rules() {
        assert_eq!(cpu_reading(true, 50.0), None);
        assert_eq!(cpu_reading(false, f32::NAN), None);
        assert_eq!(cpu_reading(false, 150.0), Some(100.0));
        assert_eq!(cpu_reading(false, -1.0), Some(0.0));
        assert_eq!(cpu_reading(false, 42.5), Some(42.5));
    }

    #[test]
    fn thread_usages_clamp() {
        assert_eq!(thread_usages([f32::NAN, -5.0, 150.0, 42.5]), vec![0.0, 0.0, 100.0, 42.5]);
    }

    #[test]
    fn push_capped_rules() {
        let mut h = VecDeque::new();
        for i in 0..35 {
            push_capped(&mut h, vec![i as f32, 0.0], CPU_THREAD_HISTORY);
        }
        assert_eq!(h.len(), 30);
        assert_eq!(h.front().unwrap()[0], 5.0);
        assert_eq!(h.back().unwrap()[0], 34.0);
        push_capped(&mut h, Vec::new(), CPU_THREAD_HISTORY);
        assert_eq!(h.len(), 30);
        push_capped(&mut h, vec![1.0, 2.0, 3.0], CPU_THREAD_HISTORY);
        assert_eq!(h.len(), 1);
    }

    #[test]
    fn empty_load_new_fields() {
        let l = empty_load();
        assert!(l.cpu_thread_history.is_empty());
        assert_eq!(l.gpu_mem_mhz, None);
        assert_eq!(l.cpu_power_w, None);
        assert_eq!(l.gpu_power_w, None);
    }

    #[cfg(windows)]
    #[test]
    fn cpus_populated_after_refresh_cpu_usage() {
        let mut s = System::new();
        s.refresh_cpu_usage();
        assert_eq!(s.cpus().len(), std::thread::available_parallelism().unwrap().get());
    }

    #[test]
    fn live_load_reports_memory() {
        let monitor = ProcessMonitor::start();
        let load = monitor.load();
        assert!(load.memory_total_bytes > 0);
        assert!(load.memory_used_bytes <= load.memory_total_bytes);
        if let Some(g) = load.gpu_percent {
            assert!((0.0..=100.0).contains(&g));
        }
    }

    /// Runs against the real machine: waits for signature checks to settle, then asserts
    /// invariants that must hold on any healthy Windows install. Run with `--nocapture`
    /// to list everything flagged Medium or High (useful for tuning false positives).
    #[test]
    fn live_snapshot_is_sane() {
        let monitor = ProcessMonitor::start();
        let deadline = Instant::now() + Duration::from_secs(60);
        let snapshot = loop {
            let snap = monitor.snapshot();
            let pending = snap.iter().filter(|p| p.signature.status == SignatureStatus::Pending).count();
            if pending == 0 || Instant::now() > deadline {
                break snap;
            }
            thread::sleep(Duration::from_millis(500));
        };

        assert!(!snapshot.is_empty());
        let me = snapshot.iter().find(|p| p.pid == std::process::id()).expect("own process listed");
        assert_eq!(me.signature.status, SignatureStatus::Unsigned, "test exe is unsigned: {me:?}");

        for p in &snapshot {
            if p.risk >= Risk::Medium {
                let why: Vec<_> = p.reasons.iter().filter(|r| r.weight != 0).map(|r| r.code.as_str()).collect();
                println!("{:?} {:>3} pid={} {} [{:?}] {why:?}", p.risk, p.score, p.pid, p.name, p.signature.status);
            }
            if p.signature.status == SignatureStatus::Pending {
                assert!(p.risk <= Risk::Medium, "pending must not be High: {p:?}");
            }
            if p.name.eq_ignore_ascii_case("svchost.exe") && p.exe_path.is_some() {
                assert_eq!(p.risk, Risk::Low, "genuine svchost flagged: {p:?}");
            }
        }
        println!("{} processes sampled", snapshot.len());
    }
}
