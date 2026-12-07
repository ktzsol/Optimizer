//! Owns the update-check job and the cached hardware inventory. The provider never runs
//! while a service mutex is held.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use core_types::lock;
use core_types::{
    AppError, CheckState, HardwareInventory, HintComponent, HintStatus, UpdateCheckProgress, UpdateItem, VendorHint,
    VendorHints,
};
use store::SharedStore;

use crate::provider::{ProviderError, UpdateProvider};
use crate::vendor::{Fetch, links, nvidia};

enum JobState {
    Running,
    Done(Vec<UpdateItem>, bool, u64),
    Cancelled(u64),
    Failed(String, u64),
}

struct Job {
    id: u32,
    started: Instant,
    cancel: AtomicBool,
    state: Mutex<JobState>,
}

pub struct UpdatesService {
    provider: Arc<dyn UpdateProvider>,
    fetch: Arc<dyn Fetch>,
    store: SharedStore,
    job: Mutex<Option<Arc<Job>>>,
    next_id: AtomicU32,
    #[cfg_attr(not(windows), allow(dead_code))]
    inventory: Mutex<Option<Arc<HardwareInventory>>>,
    #[cfg_attr(not(windows), allow(dead_code))]
    inventory_busy: Mutex<()>,
    /// True while an inventory worker thread is alive (a timed-out worker keeps running).
    #[cfg_attr(not(windows), allow(dead_code))]
    inventory_worker: Arc<AtomicBool>,
    /// Hint id -> address, from the most recent `vendor_hints` result. Only these can be opened.
    links: Mutex<HashMap<String, String>>,
    /// Serialises whole vendor checks on purpose: they read the shared inventory, do the network
    /// lookups and write the shared cache/`links` map, so two at once would duplicate requests.
    /// Lock order is `vendor_busy` -> `inventory_busy`; no other service lock is held across it.
    vendor_busy: Mutex<()>,
}

impl UpdatesService {
    #[cfg(windows)]
    pub fn new(store: SharedStore) -> Self {
        Self::with_parts(Arc::new(crate::wua::WindowsUpdateProvider), Arc::new(crate::vendor::NetFetch), store)
    }

    pub fn with_parts(provider: Arc<dyn UpdateProvider>, fetch: Arc<dyn Fetch>, store: SharedStore) -> Self {
        Self {
            provider,
            fetch,
            store,
            job: Mutex::new(None),
            next_id: AtomicU32::new(1),
            inventory: Mutex::new(None),
            inventory_busy: Mutex::new(()),
            inventory_worker: Arc::new(AtomicBool::new(false)),
            links: Mutex::new(HashMap::new()),
            vendor_busy: Mutex::new(()),
        }
    }

    /// Hardware inventory, cached after the first read. `refresh` forces a new read.
    #[cfg(windows)]
    pub fn inventory(&self, refresh: bool) -> Result<HardwareInventory, AppError> {
        use std::sync::mpsc;
        use std::time::Duration;

        if !refresh && let Some(cached) = lock(&self.inventory).as_ref() {
            return Ok((**cached).clone());
        }
        let _busy = lock(&self.inventory_busy);
        // Another caller may have filled the cache while this one waited.
        if !refresh && let Some(cached) = lock(&self.inventory).as_ref() {
            return Ok((**cached).clone());
        }

        // A worker that outlived its 120 s wait is still running; don't pile another on top of it.
        if self.inventory_worker.swap(true, Ordering::AcqRel) {
            return Err(AppError::Os("Hardware inventory timed out (WMI did not respond).".to_owned()));
        }
        /// Clears the running flag when the worker exits, however it exits.
        struct Running(Arc<AtomicBool>);
        impl Drop for Running {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let running = Running(Arc::clone(&self.inventory_worker));
        let (tx, rx) = mpsc::channel();
        if let Err(e) = std::thread::Builder::new().name("updates-inventory".to_owned()).spawn(move || {
            let _running = running;
            let _ = tx.send(crate::inventory::collect());
        }) {
            // The closure (and its guard) is dropped on failure, which clears the flag.
            return Err(AppError::Internal(format!("couldn't start the inventory thread: {e}")));
        }

        match rx.recv_timeout(Duration::from_secs(120)) {
            Ok(inv) => {
                let inv = Arc::new(inv);
                *lock(&self.inventory) = Some(Arc::clone(&inv));
                Ok((*inv).clone())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(AppError::Os("Hardware inventory timed out (WMI did not respond).".to_owned()))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(AppError::Internal("the hardware inventory stopped unexpectedly".to_owned()))
            }
        }
    }

    #[cfg(not(windows))]
    pub fn inventory(&self, _refresh: bool) -> Result<HardwareInventory, AppError> {
        Err(AppError::Internal("unsupported".to_owned()))
    }

    /// Vendor update hints for the GPUs and the BIOS/firmware. The network is used only when
    /// `online` is true (and only for NVIDIA); otherwise cached lookups are reported.
    pub fn vendor_hints(&self, online: bool) -> Result<VendorHints, AppError> {
        let _busy = lock(&self.vendor_busy);
        let inv = self.inventory(false)?;
        let now = core_types::unix_now();
        let os_build = inv.os.build.as_deref().and_then(|b| b.trim().parse::<u32>().ok());

        let mut hints = Vec::new();
        let mut urls = HashMap::new();
        for (i, gpu) in inv.gpus.iter().enumerate() {
            let Some(vendor) = links::gpu_vendor(gpu.vendor.as_deref(), gpu.name.as_deref()) else { continue };
            let id = format!("gpu:{i}");
            let device = gpu.name.clone().unwrap_or_else(|| "Graphics adapter".to_owned());
            let hint = if vendor == links::GpuVendor::Nvidia {
                let installed = gpu.driver_version.as_deref().and_then(nvidia::driver_public_version);
                let found = nvidia::lookup(&*self.fetch, &self.store, now, online, &device, os_build);
                let latest = found.latest.as_ref().map(|l| l.version.clone());
                let url = found
                    .latest
                    .as_ref()
                    .and_then(|l| l.details_url.clone())
                    .unwrap_or_else(|| nvidia::DRIVERS_PAGE.to_owned());
                urls.insert(id.clone(), url);
                VendorHint {
                    id,
                    component: HintComponent::Gpu,
                    device,
                    vendor: vendor.label().to_owned(),
                    status: nvidia::compare(installed.as_deref(), latest.as_deref()),
                    installed,
                    installed_date: gpu.driver_date.clone(),
                    latest,
                    latest_date: found.latest.as_ref().and_then(|l| l.release_date.clone()),
                    link_label: Some(links::gpu_link(vendor).label),
                    note: found.note,
                    checked_at: found.checked_at,
                }
            } else {
                let link = links::gpu_link(vendor);
                urls.insert(id.clone(), link.url);
                VendorHint {
                    id,
                    component: HintComponent::Gpu,
                    device,
                    vendor: vendor.label().to_owned(),
                    installed: gpu.driver_version.clone(),
                    installed_date: gpu.driver_date.clone(),
                    latest: None,
                    latest_date: None,
                    status: HintStatus::CheckVendorPage,
                    link_label: Some(link.label),
                    note: None,
                    checked_at: None,
                }
            };
            hints.push(hint);
        }

        if let Some(target) = links::firmware_target(&inv.system, &inv.board) {
            let (status, link_label, note) = match &target.link {
                Some(link) => {
                    urls.insert("firmware".to_owned(), link.url.clone());
                    (
                        HintStatus::CheckVendorPage,
                        Some(link.label.clone()),
                        "BIOS updates can't be checked automatically; compare the installed version on the vendor page.",
                    )
                }
                None => (HintStatus::Unknown, None, "Check your PC or motherboard maker's support site."),
            };
            hints.push(VendorHint {
                id: "firmware".to_owned(),
                component: HintComponent::Firmware,
                device: target.device,
                vendor: target.maker,
                installed: inv.bios.version.clone(),
                installed_date: inv.bios.release_date.clone(),
                latest: None,
                latest_date: None,
                status,
                link_label,
                note: Some(note.to_owned()),
                checked_at: None,
            });
        }

        let cpu = inv.cpus.first();
        if let Some(vendor) = links::chipset_vendor(cpu.and_then(|c| c.manufacturer.as_deref())) {
            let link = links::chipset_link(vendor);
            urls.insert("chipset".to_owned(), link.url);
            let installed = links::chipset_installed(vendor, &inv.drivers);
            let board = [inv.board.manufacturer.as_deref(), inv.board.product.as_deref()]
                .into_iter()
                .flatten()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let board = if board.is_empty() { "unknown".to_owned() } else { board };
            hints.push(VendorHint {
                id: "chipset".to_owned(),
                component: HintComponent::Chipset,
                device: format!("{} chipset", vendor.label()),
                vendor: vendor.label().to_owned(),
                installed: installed.and_then(|d| d.driver_version.clone()),
                installed_date: installed.and_then(|d| d.driver_date.clone()),
                latest: None,
                latest_date: None,
                status: HintStatus::CheckVendorPage,
                link_label: Some(link.label),
                note: Some(format!("Board: {board}. If your PC maker ships its own chipset package, prefer theirs.")),
                checked_at: None,
            });
        }

        *lock(&self.links) = urls;
        Ok(VendorHints { hints, online })
    }

    /// Opens the vendor page behind `hint_id` in the browser. The address is re-validated here;
    /// when `elevated`, it is opened through the desktop shell so the browser runs without admin rights.
    pub fn open_vendor_link(&self, hint_id: &str, elevated: bool) -> Result<(), AppError> {
        let url = lock(&self.links)
            .get(hint_id)
            .cloned()
            .ok_or_else(|| AppError::NotFound("Unknown link; refresh the page.".to_owned()))?;
        if !links::is_allowed_link(&url) {
            return Err(AppError::Refused(format!("That address isn't a known vendor page, so it wasn't opened: {url}")));
        }
        #[cfg(windows)]
        {
            crate::shell::open_url(&url, elevated)
        }
        #[cfg(not(windows))]
        {
            let _ = elevated;
            Err(AppError::Internal("unsupported".to_owned()))
        }
    }

    pub fn start_check(&self) -> Result<u32, AppError> {
        let mut slot = lock(&self.job);
        if let Some(current) = slot.as_ref()
            && matches!(*lock(&current.state), JobState::Running)
        {
            return Err(AppError::Refused("An update check is already running.".to_owned()));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let job = Arc::new(Job {
            id,
            started: Instant::now(),
            cancel: AtomicBool::new(false),
            state: Mutex::new(JobState::Running),
        });

        let worker = Arc::clone(&job);
        let provider = Arc::clone(&self.provider);
        std::thread::Builder::new()
            .name("updates-check".to_owned())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| provider.check(&worker.cancel)));
                let elapsed = worker.started.elapsed().as_secs();
                let state = match result {
                    Ok(Ok(out)) => JobState::Done(out.items, out.truncated, elapsed),
                    Ok(Err(ProviderError::Cancelled)) => JobState::Cancelled(elapsed),
                    Ok(Err(ProviderError::Failed(m))) => JobState::Failed(m, elapsed),
                    Err(_) => JobState::Failed("internal error: the update check panicked".to_owned(), elapsed),
                };
                *lock(&worker.state) = state;
            })
            .map_err(|e| AppError::Internal(format!("couldn't start the update check thread: {e}")))?;

        *slot = Some(job);
        Ok(id)
    }

    fn job(&self, check_id: u32) -> Result<Arc<Job>, AppError> {
        lock(&self.job)
            .as_ref()
            .filter(|j| j.id == check_id)
            .cloned()
            .ok_or_else(|| AppError::NotFound("Unknown update check.".to_owned()))
    }

    pub fn check_status(&self, check_id: u32) -> Result<UpdateCheckProgress, AppError> {
        let job = self.job(check_id)?;
        let (state, elapsed_secs, items, truncated, error) = match &*lock(&job.state) {
            JobState::Running => (CheckState::Running, job.started.elapsed().as_secs(), Vec::new(), false, None),
            JobState::Done(items, t, s) => (CheckState::Done, *s, items.clone(), *t, None),
            JobState::Cancelled(s) => (CheckState::Cancelled, *s, Vec::new(), false, None),
            JobState::Failed(m, s) => (CheckState::Failed, *s, Vec::new(), false, Some(m.clone())),
        };
        Ok(UpdateCheckProgress { check_id, state, elapsed_secs, items, truncated, error })
    }

    pub fn cancel_check(&self, check_id: u32) -> Result<(), AppError> {
        self.job(check_id)?.cancel.store(true, Ordering::Relaxed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::CheckOutput;
    use core_types::{RebootBehavior, UpdateKind};
    use std::time::Duration;
    use core_types::{BiosInfo, BoardInfo, GpuInfo, OsInfo, SystemInfo};
    use std::sync::atomic::AtomicUsize;
    use store::Store;

    fn mem_store() -> SharedStore {
        Arc::new(Mutex::new(Store::open_in_memory().unwrap()))
    }

    const SERIES: &str = include_str!("fixtures/nvidia_series.xml");
    const PRODUCTS: &str = include_str!("fixtures/nvidia_products_131.xml");
    const DRIVER: &str = include_str!("fixtures/nvidia_driver_1065.json");

    /// Serves the captured NVIDIA responses by URL, counting calls.
    #[derive(Default)]
    struct FakeFetch {
        calls: AtomicUsize,
        fail: AtomicBool,
    }

    impl Fetch for FakeFetch {
        fn get(&self, url: &str) -> Result<Vec<u8>, net::NetError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail.load(Ordering::Relaxed) {
                return Err(net::NetError::Offline("www.nvidia.com".to_owned()));
            }
            let body = if url.contains("TypeID=2&ParentID=1") {
                SERIES
            } else if url.contains("TypeID=3&ParentID=131") {
                PRODUCTS
            } else if url.contains("psid=131&pfid=1065&osID=135") {
                DRIVER
            } else {
                return Err(net::NetError::Http(404));
            };
            Ok(body.as_bytes().to_vec())
        }
    }

    fn make(provider: Arc<dyn UpdateProvider>) -> UpdatesService {
        UpdatesService::with_parts(provider, Arc::new(FakeFetch::default()), mem_store())
    }

    fn gpu(vendor: &str, name: &str, ver: &str) -> GpuInfo {
        GpuInfo {
            name: Some(name.to_owned()),
            vendor: Some(vendor.to_owned()),
            driver_version: Some(ver.to_owned()),
            driver_date: Some("2026-09-01".to_owned()),
        }
    }

    fn inventory(gpus: Vec<GpuInfo>) -> HardwareInventory {
        HardwareInventory {
            collected_at: 0,
            os: OsInfo { caption: None, version: None, build: Some("26200".to_owned()) },
            system: SystemInfo {
                manufacturer: Some("System manufacturer".to_owned()),
                model: Some("System Product Name".to_owned()),
            },
            board: BoardInfo {
                manufacturer: Some("Gigabyte Technology Co., Ltd.".to_owned()),
                product: Some("EXAMPLE BOARD X1".to_owned()),
                version: None,
            },
            bios: BiosInfo { manufacturer: None, version: Some("F12b".to_owned()), release_date: Some("2026-01-02".to_owned()) },
            cpus: vec![],
            gpus,
            drivers: vec![],
            windows_update_last_search: None,
            warnings: vec![],
        }
    }

    fn vendor_service(gpus: Vec<GpuInfo>) -> (UpdatesService, Arc<FakeFetch>) {
        let fake = Arc::new(FakeFetch::default());
        let svc = UpdatesService::with_parts(Arc::new(Fixed(Ok(vec![]))), fake.clone(), mem_store());
        *lock(&svc.inventory) = Some(Arc::new(inventory(gpus)));
        (svc, fake)
    }

    fn rtx5080() -> GpuInfo {
        gpu("NVIDIA", "NVIDIA GeForce RTX 5080", "32.0.16.1656")
    }

    #[cfg(windows)]
    #[test]
    fn offline_with_empty_cache_makes_no_requests() {
        let (svc, fake) = vendor_service(vec![rtx5080()]);
        let hints = svc.vendor_hints(false).unwrap();
        assert!(!hints.online);
        let h = &hints.hints[0];
        assert_eq!((h.id.as_str(), h.status, h.installed.as_deref()), ("gpu:0", HintStatus::Unknown, Some("616.56")));
        assert!(h.note.as_deref().unwrap().contains("Not checked yet"));
        assert_eq!(fake.calls.load(Ordering::Relaxed), 0);
    }

    #[cfg(windows)]
    #[test]
    fn online_lookup_then_cache_then_offline_failure() {
        let (svc, fake) = vendor_service(vec![rtx5080()]);
        let h = svc.vendor_hints(true).unwrap().hints.remove(0);
        assert_eq!(h.status, HintStatus::UpdateAvailable);
        assert_eq!((h.latest.as_deref(), h.latest_date.as_deref()), (Some("621.01"), Some("2026-10-21")));
        assert!(h.checked_at.is_some() && h.note.is_none());
        assert_eq!(fake.calls.load(Ordering::Relaxed), 3);
        assert!(lock(&svc.store).cache_get("nvidia.series").unwrap().is_some());
        assert!(lock(&svc.store).cache_get("nvidia.driver.131.1065.135").unwrap().is_some());

        let again = svc.vendor_hints(false).unwrap().hints.remove(0);
        assert_eq!((again.status, again.latest.as_deref()), (HintStatus::UpdateAvailable, Some("621.01")));
        assert_eq!(fake.calls.load(Ordering::Relaxed), 3, "offline must not fetch");

        fake.fail.store(true, Ordering::Relaxed);
        let failed = svc.vendor_hints(true).unwrap().hints.remove(0);
        assert_eq!(failed.latest.as_deref(), Some("621.01"));
        assert!(failed.note.as_deref().unwrap().contains("Couldn't reach NVIDIA"), "{:?}", failed.note);
        assert_eq!(fake.calls.load(Ordering::Relaxed), 4, "lists are fresh, only the driver is refetched");
    }

    #[cfg(windows)]
    #[test]
    fn online_failure_without_cache_is_unknown() {
        let (svc, fake) = vendor_service(vec![rtx5080()]);
        fake.fail.store(true, Ordering::Relaxed);
        let h = svc.vendor_hints(true).unwrap().hints.remove(0);
        assert_eq!(h.status, HintStatus::Unknown);
        assert!(h.note.as_deref().unwrap().contains("Couldn't reach NVIDIA"));
    }

    #[cfg(windows)]
    #[test]
    fn up_to_date_driver() {
        let (svc, _) = vendor_service(vec![gpu("NVIDIA", "NVIDIA GeForce RTX 5080", "32.0.16.2101")]);
        let h = svc.vendor_hints(true).unwrap().hints.remove(0);
        assert_eq!((h.installed.as_deref(), h.status), (Some("621.01"), HintStatus::UpToDate));
    }

    #[cfg(windows)]
    #[test]
    fn virtual_gpus_are_skipped_and_firmware_has_a_link() {
        let (svc, fake) = vendor_service(vec![
            gpu("Meta", "Meta Virtual Monitor", "1.0.0.0"),
            gpu("Advanced Micro Devices, Inc.", "AMD Radeon(TM) Graphics", "32.0.21013.1000"),
        ]);
        let hints = svc.vendor_hints(true).unwrap().hints;
        assert_eq!(hints.len(), 2);
        assert_eq!((hints[0].id.as_str(), hints[0].status), ("gpu:1", HintStatus::CheckVendorPage));
        assert_eq!(hints[0].installed.as_deref(), Some("32.0.21013.1000"));
        let fw = &hints[1];
        assert_eq!(fw.id, "firmware");
        assert_eq!(fw.device, "Gigabyte EXAMPLE BOARD X1 (BIOS)");
        assert_eq!((fw.installed.as_deref(), fw.link_label.as_deref()), (Some("F12b"), Some("Gigabyte support search")));
        assert_eq!(fake.calls.load(Ordering::Relaxed), 0, "only NVIDIA is ever fetched");
    }

    #[cfg(windows)]
    #[test]
    fn chipset_hint_follows_the_cpu_vendor() {
        let drv = |name: &str, date: &str| core_types::DeviceDriver {
            device_name: Some(name.to_owned()),
            device_class: Some("SYSTEM".to_owned()),
            driver_version: Some("5.08.02.027".to_owned()),
            driver_date: Some(date.to_owned()),
            provider: Some("Advanced Micro Devices, Inc".to_owned()),
            manufacturer: Some("Advanced Micro Devices, Inc".to_owned()),
            is_signed: Some(true),
            score: 0,
            risk: core_types::Risk::Low,
            reasons: vec![],
            problem_code: None,
        };
        let cpu = |m: &str| core_types::CpuInfo { name: None, manufacturer: Some(m.to_owned()), cores: None, logical_processors: None };

        let (svc, _) = vendor_service(vec![]);
        let mut inv = inventory(vec![]);
        inv.cpus = vec![cpu("AuthenticAMD")];
        inv.drivers = vec![drv("AMD SMBus", "2024-03-04")];
        *lock(&svc.inventory) = Some(Arc::new(inv.clone()));
        let h = svc.vendor_hints(false).unwrap().hints.into_iter().find(|h| h.id == "chipset").unwrap();
        assert_eq!((h.component, h.status), (HintComponent::Chipset, HintStatus::CheckVendorPage));
        assert_eq!((h.installed.as_deref(), h.installed_date.as_deref()), (Some("5.08.02.027"), Some("2024-03-04")));
        assert!(h.note.as_deref().unwrap().starts_with("Board: Gigabyte Technology Co., Ltd. EXAMPLE BOARD X1."));
        assert!(lock(&svc.links).get("chipset").is_some_and(|u| links::is_allowed_link(u)));

        inv.cpus = vec![cpu("GenuineIntel")];
        inv.drivers = vec![];
        *lock(&svc.inventory) = Some(Arc::new(inv.clone()));
        let h = svc.vendor_hints(false).unwrap().hints.into_iter().find(|h| h.id == "chipset").unwrap();
        assert_eq!((h.vendor.as_str(), h.installed, h.installed_date), ("Intel", None, None));

        inv.cpus = vec![cpu("Other")];
        *lock(&svc.inventory) = Some(Arc::new(inv));
        assert!(svc.vendor_hints(false).unwrap().hints.iter().all(|h| h.id != "chipset"));
    }

    #[cfg(windows)]
    #[test]
    fn open_vendor_link_validates() {
        let (svc, _) = vendor_service(vec![rtx5080()]);
        assert!(matches!(svc.open_vendor_link("gpu:0", false), Err(AppError::NotFound(_))));
        svc.vendor_hints(false).unwrap();
        assert!(matches!(svc.open_vendor_link("nope", false), Err(AppError::NotFound(_))));
        for bad in ["https://evil.example/", "http://www.nvidia.com/", "https://www.nvidia.com:8443/x", "file:///c:/windows"] {
            lock(&svc.links).insert("gpu:0".to_owned(), bad.to_owned());
            assert!(matches!(svc.open_vendor_link("gpu:0", false), Err(AppError::Refused(_))), "{bad}");
            assert!(matches!(svc.open_vendor_link("gpu:0", true), Err(AppError::Refused(_))), "{bad}");
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "contacts nvidia.com"]
    fn live_nvidia_lookup() {
        let svc = UpdatesService::with_parts(Arc::new(Fixed(Ok(vec![]))), Arc::new(crate::vendor::NetFetch), mem_store());
        *lock(&svc.inventory) = Some(Arc::new(inventory(vec![rtx5080()])));
        let hints = svc.vendor_hints(true).unwrap();
        println!("{:#?}", hints.hints[0]);
        assert!(hints.hints[0].latest.is_some(), "no latest driver: {:?}", hints.hints[0].note);
    }


    fn item(title: &str) -> UpdateItem {
        UpdateItem {
            update_id: format!("id-{title}"),
            title: title.to_owned(),
            kind: UpdateKind::Other,
            categories: vec![],
            severity: None,
            kb_articles: vec![],
            max_download_bytes: None,
            reboot: RebootBehavior::Never,
            mandatory: false,
            published: None,
            driver: None,
        }
    }

    /// Waits until cancelled (honouring it within 5 ms).
    struct Blocking;
    impl UpdateProvider for Blocking {
        fn name(&self) -> &'static str {
            "blocking"
        }
        fn check(&self, cancel: &AtomicBool) -> Result<CheckOutput, ProviderError> {
            while !cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(ProviderError::Cancelled)
        }
    }

    struct Fixed(Result<Vec<UpdateItem>, ProviderError>);
    impl UpdateProvider for Fixed {
        fn name(&self) -> &'static str {
            "fixed"
        }
        fn check(&self, _: &AtomicBool) -> Result<CheckOutput, ProviderError> {
            self.0.clone().map(CheckOutput::from)
        }
    }

    struct Panics;
    impl UpdateProvider for Panics {
        fn name(&self) -> &'static str {
            "panics"
        }
        fn check(&self, _: &AtomicBool) -> Result<CheckOutput, ProviderError> {
            panic!("boom");
        }
    }

    fn wait_finished(svc: &UpdatesService, id: u32) -> UpdateCheckProgress {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let p = svc.check_status(id).unwrap();
            if p.state != CheckState::Running {
                return p;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("check did not finish");
    }

    #[test]
    fn single_job_and_cancel() {
        let svc = make(Arc::new(Blocking));
        let id = svc.start_check().unwrap();
        assert_eq!(id, 1);
        assert_eq!(svc.check_status(id).unwrap().state, CheckState::Running);
        assert!(matches!(svc.start_check(), Err(AppError::Refused(_))));
        svc.cancel_check(id).unwrap();
        let p = wait_finished(&svc, id);
        assert_eq!(p.state, CheckState::Cancelled);
        assert!(p.items.is_empty() && p.error.is_none());
        assert_eq!(svc.start_check().unwrap(), 2);
        svc.cancel_check(2).unwrap();
        wait_finished(&svc, 2);
    }

    #[test]
    fn done_with_items() {
        let svc = make(Arc::new(Fixed(Ok(vec![item("a"), item("b")]))));
        let id = svc.start_check().unwrap();
        let p = wait_finished(&svc, id);
        assert_eq!(p.state, CheckState::Done);
        assert_eq!(p.items.len(), 2);
        assert_eq!(p.items[0].title, "a");
        assert_eq!(svc.start_check().unwrap(), 2);
    }

    #[test]
    fn failure_and_panic() {
        let svc = make(Arc::new(Fixed(Err(ProviderError::Failed("x".to_owned())))));
        let id = svc.start_check().unwrap();
        let p = wait_finished(&svc, id);
        assert_eq!(p.state, CheckState::Failed);
        assert_eq!(p.error.as_deref(), Some("x"));

        let svc = make(Arc::new(Panics));
        let id = svc.start_check().unwrap();
        let p = wait_finished(&svc, id);
        assert_eq!(p.state, CheckState::Failed);
        assert!(p.error.is_some());
    }

    #[test]
    fn unknown_ids() {
        let svc = make(Arc::new(Fixed(Ok(vec![]))));
        assert!(matches!(svc.check_status(1), Err(AppError::NotFound(_))));
        assert!(matches!(svc.cancel_check(1), Err(AppError::NotFound(_))));
        let id = svc.start_check().unwrap();
        wait_finished(&svc, id);
        assert!(matches!(svc.check_status(id + 5), Err(AppError::NotFound(_))));
        assert!(matches!(svc.cancel_check(id + 5), Err(AppError::NotFound(_))));
    }

    #[cfg(windows)]
    #[test]
    fn live_inventory_has_os() {
        let inv = UpdatesService::new(mem_store()).inventory(false).unwrap();
        println!("warnings: {:?}", inv.warnings);
        println!("os: {:?}\nsystem: {:?}\nbios: {:?}", inv.os, inv.system, inv.bios);
        println!("cpus: {:?}\ngpus: {:?}", inv.cpus, inv.gpus);
        println!("drivers: {}, last search: {:?}", inv.drivers.len(), inv.windows_update_last_search);
        assert!(inv.os.caption.is_some());
        assert!(!inv.cpus.is_empty());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "contacts Windows Update; can take minutes"]
    fn live_wua_check() {
        let start = Instant::now();
        let r = crate::wua::WindowsUpdateProvider.check(&AtomicBool::new(false));
        match r {
            Ok(out) => {
                println!("found {} updates in {:?}", out.items.len(), start.elapsed());
                for i in out.items.iter().take(5) {
                    println!("  [{:?}] {} (KB {:?}, {:?} bytes)", i.kind, i.title, i.kb_articles, i.max_download_bytes);
                }
            }
            Err(e) => println!("check failed after {:?}: {e:?}", start.elapsed()),
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "contacts Windows Update; can take minutes"]
    fn live_cancel() {
        let svc = UpdatesService::new(mem_store());
        let id = svc.start_check().unwrap();
        std::thread::sleep(Duration::from_secs(2));
        let cancelled_at = Instant::now();
        svc.cancel_check(id).unwrap();
        let deadline = Instant::now() + Duration::from_secs(35);
        let p = loop {
            let p = svc.check_status(id).unwrap();
            if p.state != CheckState::Running || Instant::now() > deadline {
                break p;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        println!("state {:?} {:?} after cancel took {:?}", p.state, p.error, cancelled_at.elapsed());
        // A search that finishes before the cancel lands is also fine.
        assert!(matches!(p.state, CheckState::Cancelled | CheckState::Done), "unexpected state {:?}", p.state);
    }
}
