//! Windows Update Agent search (read-only): only `IUpdateSearcher` search APIs are used. No
//! download, install or hide call exists in this crate.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use core_types::{DriverUpdateInfo, UpdateItem, UpdateKind};
use windows::Win32::Foundation::{DECIMAL, VARIANT_TRUE};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::UpdateAgent::{
    ISearchCompletedCallback, ISearchCompletedCallback_Impl, ISearchCompletedCallbackArgs, ISearchJob, IUpdate,
    IUpdateSearcher, IUpdateSession, IWindowsDriverUpdate, UpdateSession, orcAborted, orcSucceeded,
    orcSucceededWithErrors, ssDefault, utDriver,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface, Ref, implement};

use crate::com::ComGuard;
use crate::parse::{WU_E_NO_UPDATE, WU_E_OPERATIONCANCELLED, classify, describe_wu_error, ole_date, reboot_behavior};
use crate::provider::{CheckOutput, ProviderError, UpdateProvider};

const CLIENT_ID: &str = "Optimizer";
/// One search returns both software and drivers that are neither installed nor hidden.
const CRITERIA: &str = "IsInstalled=0 and IsHidden=0";
const MAX_ITEMS: i32 = 500;
const POLL: Duration = Duration::from_millis(200);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const ABORT_DRAIN: Duration = Duration::from_secs(30);
/// Consecutive `IsCompleted` errors after which waiting is given up.
const MAX_POLL_ERRORS: u32 = 3;

/// What one `IsCompleted` poll means for the wait loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PollStep {
    Done,
    Wait,
    GiveUp,
}

/// Tracks consecutive `IsCompleted` errors; any successful poll resets the streak.
#[derive(Default)]
struct PollErrors(u32);

impl PollErrors {
    fn step(&mut self, polled: &windows::core::Result<bool>) -> PollStep {
        match polled {
            Ok(true) => {
                self.0 = 0;
                PollStep::Done
            }
            Ok(false) => {
                self.0 = 0;
                PollStep::Wait
            }
            Err(_) => {
                self.0 += 1;
                if self.0 >= MAX_POLL_ERRORS { PollStep::GiveUp } else { PollStep::Wait }
            }
        }
    }
}

/// Completion callback; the search is polled, so this has nothing to do.
#[implement(ISearchCompletedCallback)]
struct SearchDone;

impl ISearchCompletedCallback_Impl for SearchDone_Impl {
    fn Invoke(&self, _job: Ref<ISearchJob>, _args: Ref<ISearchCompletedCallbackArgs>) -> windows::core::Result<()> {
        Ok(())
    }
}

pub struct WindowsUpdateProvider;

impl UpdateProvider for WindowsUpdateProvider {
    fn name(&self) -> &'static str {
        "Windows Update"
    }

    fn check(&self, cancel: &AtomicBool) -> Result<CheckOutput, ProviderError> {
        // Declared first so every COM object created in `search` is dropped before it.
        let _com = ComGuard::new().map_err(ProviderError::Failed)?;
        search(cancel)
    }
}

fn failed(e: &windows::core::Error) -> ProviderError {
    ProviderError::Failed(describe_wu_error(e.code().0))
}

fn search(cancel: &AtomicBool) -> Result<CheckOutput, ProviderError> {
    // SAFETY: COM is initialised on this thread by the caller's guard, which outlives every
    // object created here; all pointers passed are valid references.
    unsafe {
        let session: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER).map_err(|e| failed(&e))?;
        let id = BSTR::from(CLIENT_ID);
        session.SetClientApplicationID(&id).map_err(|e| failed(&e))?;
        let searcher: IUpdateSearcher = session.CreateUpdateSearcher().map_err(|e| failed(&e))?;
        searcher.SetClientApplicationID(&id).map_err(|e| failed(&e))?;
        searcher.SetOnline(VARIANT_TRUE).map_err(|e| failed(&e))?;
        // Default server selection respects WSUS / policy.
        searcher.SetServerSelection(ssDefault).map_err(|e| failed(&e))?;

        let callback: ISearchCompletedCallback = SearchDone.into();
        let job = searcher
            .BeginSearch(&BSTR::from(CRITERIA), &callback, &VARIANT::default())
            .map_err(|e| failed(&e))?;

        let started = Instant::now();
        let mut poll_errors = PollErrors::default();
        loop {
            std::thread::sleep(POLL);
            let polled = job.IsCompleted().map(|b| b.0 != 0);
            match poll_errors.step(&polled) {
                PollStep::Done => break,
                PollStep::GiveUp => {
                    let e = polled.err().map_or_else(String::new, |e| describe_wu_error(e.code().0));
                    abort_and_drain(&searcher, &job);
                    return Err(ProviderError::Failed(e));
                }
                PollStep::Wait => {}
            }
            if cancel.load(Ordering::Relaxed) {
                abort_and_drain(&searcher, &job);
                return Err(ProviderError::Cancelled);
            }
            if started.elapsed() > SEARCH_TIMEOUT {
                abort_and_drain(&searcher, &job);
                return Err(ProviderError::Failed("Windows Update search timed out after 10 minutes.".to_owned()));
            }
        }

        let result = searcher.EndSearch(&job);
        let _ = job.CleanUp();
        let result = match result {
            Ok(r) => r,
            Err(e) if e.code().0 == WU_E_NO_UPDATE => return Ok(CheckOutput::default()),
            Err(e) if e.code().0 == WU_E_OPERATIONCANCELLED => return Err(ProviderError::Cancelled),
            Err(e) => return Err(failed(&e)),
        };
        let code = result.ResultCode().map_err(|e| failed(&e))?;
        if code == orcAborted {
            return Err(ProviderError::Cancelled);
        }
        if code != orcSucceeded && code != orcSucceededWithErrors {
            return Err(ProviderError::Failed(format!("Windows Update search failed (result code {}).", code.0)));
        }

        let updates = result.Updates().map_err(|e| failed(&e))?;
        let total = updates.Count().map_err(|e| failed(&e))?;
        let truncated = total > MAX_ITEMS;
        let count = total.min(MAX_ITEMS);
        let mut items = Vec::new();
        for i in 0..count {
            if cancel.load(Ordering::Relaxed) {
                return Err(ProviderError::Cancelled);
            }
            if let Ok(update) = updates.get_Item(i)
                && let Some(item) = read_update(&update)
            {
                items.push(item);
            }
        }
        items.sort_by(|a, b| (kind_order(a.kind), &a.title).cmp(&(kind_order(b.kind), &b.title)));
        Ok(CheckOutput { items, truncated })
    }
}

/// Asks the search to stop, then waits (bounded) for it to wind down and releases it.
///
/// # Safety
/// Must be called on a COM-initialised thread with live objects.
unsafe fn abort_and_drain(searcher: &IUpdateSearcher, job: &ISearchJob) {
    // SAFETY: per the function contract.
    unsafe {
        let _ = job.RequestAbort();
        let deadline = Instant::now() + ABORT_DRAIN;
        let mut completed = false;
        let mut poll_errors = PollErrors::default();
        while Instant::now() < deadline {
            let polled = job.IsCompleted().map(|b| b.0 != 0);
            match poll_errors.step(&polled) {
                PollStep::Done => {
                    completed = true;
                    break;
                }
                PollStep::GiveUp => break,
                PollStep::Wait => {}
            }
            std::thread::sleep(POLL);
        }
        if completed {
            let _ = searcher.EndSearch(job);
        }
        let _ = job.CleanUp();
    }
}

fn kind_order(k: UpdateKind) -> u8 {
    match k {
        UpdateKind::Security => 0,
        UpdateKind::Critical => 1,
        UpdateKind::Driver => 2,
        UpdateKind::Other => 3,
    }
}

fn non_empty(b: windows::core::Result<BSTR>) -> Option<String> {
    let s = String::from_utf16_lossy(&b.ok()?).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// Reads one update; `None` only when its id or title can't be read.
///
/// # Safety
/// Must be called on a COM-initialised thread.
unsafe fn read_update(update: &IUpdate) -> Option<UpdateItem> {
    // SAFETY: per the function contract; every call goes through a live interface pointer.
    unsafe {
        let update_id = non_empty(update.Identity().and_then(|i| i.UpdateID()))?;
        let title = non_empty(update.Title())?;

        let mut categories = Vec::new();
        if let Ok(cats) = update.Categories() {
            for i in 0..cats.Count().unwrap_or(0) {
                if let Some(name) = cats.get_Item(i).ok().and_then(|c| non_empty(c.Name())) {
                    categories.push(name);
                }
            }
        }
        let mut kb_articles = Vec::new();
        if let Ok(kbs) = update.KBArticleIDs() {
            for i in 0..kbs.Count().unwrap_or(0) {
                if let Some(kb) = non_empty(kbs.get_Item(i)) {
                    kb_articles.push(kb);
                }
            }
        }

        let severity = non_empty(update.MsrcSeverity());
        let is_driver = update.Type().is_ok_and(|t| t == utDriver);
        let driver = if is_driver {
            update.cast::<IWindowsDriverUpdate>().ok().map(|d| DriverUpdateInfo {
                class: non_empty(d.DriverClass()),
                manufacturer: non_empty(d.DriverManufacturer()),
                model: non_empty(d.DriverModel()),
                provider: non_empty(d.DriverProvider()),
                version_date: d.DriverVerDate().ok().and_then(ole_date),
            })
        } else {
            None
        };

        Some(UpdateItem {
            update_id,
            title,
            kind: classify(is_driver, &categories, severity.as_deref()),
            categories,
            severity,
            kb_articles,
            max_download_bytes: update.MaxDownloadSize().ok().and_then(|d| decimal_to_u64(&d)),
            reboot: update
                .InstallationBehavior()
                .and_then(|b| b.RebootBehavior())
                .map_or(core_types::RebootBehavior::Unknown, |r| reboot_behavior(r.0)),
            mandatory: update.IsMandatory().is_ok_and(|b| b.0 != 0),
            published: update.LastDeploymentChangeTime().ok().and_then(ole_date),
            driver,
        })
    }
}

/// A DECIMAL as u64 when it is a non-negative whole number that fits.
fn decimal_to_u64(d: &DECIMAL) -> Option<u64> {
    // SAFETY: the union members read here are plain integers that share storage with
    // each other; every bit pattern is valid.
    let (scale, sign, lo64) = unsafe { (d.Anonymous1.Anonymous.scale, d.Anonymous1.Anonymous.sign, d.Anonymous2.Lo64) };
    (scale == 0 && sign == 0 && d.Hi32 == 0).then_some(lo64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err() -> windows::core::Result<bool> {
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(-1)))
    }

    #[test]
    fn gives_up_after_three_consecutive_errors() {
        let mut p = PollErrors::default();
        assert_eq!(p.step(&err()), PollStep::Wait);
        assert_eq!(p.step(&err()), PollStep::Wait);
        assert_eq!(p.step(&err()), PollStep::GiveUp);
    }

    #[test]
    fn success_resets_the_streak() {
        let mut p = PollErrors::default();
        assert_eq!(p.step(&err()), PollStep::Wait);
        assert_eq!(p.step(&err()), PollStep::Wait);
        assert_eq!(p.step(&Ok(false)), PollStep::Wait);
        assert_eq!(p.step(&err()), PollStep::Wait);
        assert_eq!(p.step(&Ok(true)), PollStep::Done);
    }
}
