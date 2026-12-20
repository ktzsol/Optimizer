import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { commands, type AppSettings, type StoreHealth } from "./bindings";
import Dashboard from "./pages/Dashboard";
import Processes from "./pages/Processes";
import Startup from "./pages/Startup";
import Services from "./pages/Services";
import Drivers from "./pages/Drivers";
import Setup from "./pages/Setup";
import Usb from "./pages/Usb";
import Network from "./pages/Network";
import Tweaks from "./pages/Tweaks";
import Interrupts from "./pages/Interrupts";
import Cleanup from "./pages/Cleanup";
import Storage from "./pages/Storage";
import Settings from "./pages/Settings";
import Security from "./pages/Security";
import { DisplayConfirmHost } from "./components/DisplayConfirm";
import TabBar from "./components/TabBar";
import SubTabs from "./components/SubTabs";
import { describeError } from "./lib/errors";
import {
  DEFAULT_STORAGE_SUB,
  DEFAULT_SUB,
  STORAGE_SUB_TABS,
  SUB_TABS,
  isFillPage,
  pageLabel,
  type Page,
  type StorageSub,
  type SubPage,
} from "./lib/pages";
import "./styles/tokens.css";
import "./styles/base.css";
import "./styles/components.css";
import "./App.css";

function App() {
  const [elevated, setElevated] = useState<boolean | null>(null);
  const [version, setVersion] = useState<string | null>(null);
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [page, setPage] = useState<Page>("dashboard");
  // The System hub's sub-page: kept (in memory only) while another page is open.
  const [sub, setSub] = useState<SubPage>(DEFAULT_SUB);
  // Same for the Storage tab's sub-page.
  const [storageSub, setStorageSub] = useState<StorageSub>(DEFAULT_STORAGE_SUB);
  const [presetsRequest, setPresetsRequest] = useState<number | null>(null);
  const [tweaksBusy, setTweaksBusy] = useState(false);
  const [storeHealth, setStoreHealth] = useState<StoreHealth | null>(null);
  const [healthDismissed, setHealthDismissed] = useState(false);
  // Pages that keep their state while hidden are mounted on first visit, not at startup. Keyed by page id or sub-page id.
  const [visited, setVisited] = useState<Set<string>>(() => new Set<string>(["dashboard"]));

  const contentRef = useRef<HTMLElement>(null);
  const homeScroll = useRef(0);
  const prevView = useRef("dashboard");

  function goTo(next: Page) {
    // Remember where Overview was scrolled before it gets hidden.
    if (page === "dashboard" && next !== "dashboard") homeScroll.current = contentRef.current?.scrollTop ?? 0;
    // Opening the hub shows its remembered sub-page, so that one counts as visited too.
    setVisited((prev) => {
      const ids = next === "system" ? [next, sub] : [next];
      return ids.every((id) => prev.has(id)) ? prev : new Set([...prev, ...ids]);
    });
    setPage(next);
  }

  function selectSub(next: SubPage) {
    setVisited((prev) => (prev.has(next) ? prev : new Set(prev).add(next)));
    setSub(next);
  }

  // Opens one System sub-page (e.g. from a button on another page).
  function openSub(next: SubPage) {
    if (page === "dashboard") homeScroll.current = contentRef.current?.scrollTop ?? 0;
    setVisited((prev) => (prev.has("system") && prev.has(next) ? prev : new Set(prev).add("system").add(next)));
    setSub(next);
    setPage("system");
  }

  function navigate(next: Page) {
    goTo(next);
  }

  // Runs before paint so Overview never flashes at the top. Pages other than Overview open scrolled to the top. When the change did
  // not come from the tab bar or a sub-strip (e.g. a button inside a page), focus moves to the page area so keyboard users
  // start there.
  useLayoutEffect(() => {
    const view = page === "system" ? `system:${sub}` : page === "storage" ? `storage:${storageSub}` : page;
    if (prevView.current === view) return;
    prevView.current = view;
    const content = contentRef.current;
    if (!content) return;
    content.scrollTop = page === "dashboard" ? homeScroll.current : 0;
    const active = document.activeElement;
    if (!(active instanceof Element && active.closest(".tabbar, .subtabs"))) content.focus({ preventScroll: true });
  }, [page, sub, storageSub]);

  useEffect(() => {
    commands
      .ping()
      .then((r) => {
        setElevated(r.isElevated);
        setVersion(r.appVersion);
      })
      .catch(() => setElevated(null));
    loadSettings();
    commands
      .storeHealth()
      .then(setStoreHealth)
      .catch(() => setStoreHealth(null));
  }, []);

  function loadSettings() {
    setSettingsError(null);
    commands
      .getSettings()
      .then(setSettings)
      .catch((e: unknown) => setSettingsError(describeError(e)));
  }

  return (
    <div className="shell">
      <TabBar page={page} onSelect={navigate} mode={elevated === null ? "" : elevated ? "Administrator" : "Standard user"} />
      {page === "system" && <SubTabs tabs={SUB_TABS} selected={sub} onSelect={selectSub} label="System pages" />}
      {page === "storage" && <SubTabs tabs={STORAGE_SUB_TABS} selected={storageSub} onSelect={setStorageSub} label="Storage pages" />}
      <main
        className="content"
        ref={contentRef}
        tabIndex={-1}
        aria-label={pageLabel(page, page === "storage" ? storageSub : sub)}
        data-layout={isFillPage(page, sub) ? "fill" : "scroll"}
      >
        <div className="content-inner">
          {storeHealth?.kind === "recovered" && !healthDismissed && (
            <p role="alert" className="notice error">
              The history database was damaged and has been reset. The old file was kept at {storeHealth.movedTo}. Undo for earlier changes isn't
              available.{" "}
              <button type="button" className="button" onClick={() => setHealthDismissed(true)}>
                Dismiss
              </button>
            </p>
          )}
          {storeHealth?.kind === "memoryOnly" && (
            <p role="alert" className="notice error">
              {storeHealth.reason} Undo history won't be saved this session.
            </p>
          )}
          {/* Stays mounted so its data survives switching pages; polling runs only while it is the active page. */}
          {visited.has("dashboard") && (
            <div hidden={page !== "dashboard"}>
              <Dashboard active={page === "dashboard"} elevated={elevated} />
            </div>
          )}
          {page === "system" && sub === "processes" && <Processes elevated={elevated} />}
          {page === "system" && sub === "startup" && <Startup />}
          {page === "system" && sub === "services" && <Services />}
          {page === "system" && sub === "drivers" && <Drivers />}
          {page === "system" && sub === "usb" && <Usb />}
          {/* Setup, Tweaks and Interrupts stay mounted after the first visit so an apply in progress survives switching pages. */}
          {visited.has("setup") && (
            <div hidden={page !== "setup"}>
              <Setup
                restartDisabled={tweaksBusy}
                onNavigate={(p) => {
                  if (p === "tweaks") {
                    setPresetsRequest(Date.now());
                    goTo(p);
                  } else {
                    openSub(p);
                  }
                }}
              />
            </div>
          )}
          {page === "network" && <Network />}
          {visited.has("tweaks") && (
            <div hidden={page !== "tweaks"}>
              <Tweaks presetsRequest={presetsRequest} active={page === "tweaks"} onBusyChange={setTweaksBusy} />
            </div>
          )}
          {page === "security" && <Security />}
          {visited.has("interrupts") && (
            <div hidden={!(page === "system" && sub === "interrupts")}>
              <Interrupts />
            </div>
          )}
          {/* Both Storage pages stay mounted so a running scan or cleanup and its results survive switching pages and sub-pages. */}
          <div hidden={!(page === "storage" && storageSub === "drives")}>
            <Storage active={page === "storage" && storageSub === "drives"} />
          </div>
          <div hidden={!(page === "storage" && storageSub === "cleanup")}>
            <Cleanup />
          </div>
          {page === "settings" && (
            <Settings
              settings={settings}
              loadError={settingsError}
              onRetry={loadSettings}
              version={version}
              elevated={elevated}
              storeHealth={storeHealth}
            />
          )}
        </div>
      </main>
      <DisplayConfirmHost />
    </div>
  );
}

export default App;
