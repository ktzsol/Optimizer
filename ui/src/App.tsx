import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { commands, type AppSettings, type StoreHealth } from "./bindings";
import Dashboard from "./pages/Dashboard";
import Processes from "./pages/Processes";
import Startup from "./pages/Startup";
import Services from "./pages/Services";
import Setup from "./pages/Setup";
import Specs from "./pages/Specs";
import Usb from "./pages/Usb";
import Network from "./pages/Network";
import Tweaks from "./pages/Tweaks";
import Interrupts from "./pages/Interrupts";
import Cleanup from "./pages/Cleanup";
import Storage from "./pages/Storage";
import Updates from "./pages/Updates";
import Settings from "./pages/Settings";
import Security from "./pages/Security";
import { DisplayConfirmHost } from "./components/DisplayConfirm";
import { describeError } from "./lib/errors";
import { HOME_LABEL, pageLabel, type Page } from "./lib/pages";
import "./App.css";

function App() {
  const [elevated, setElevated] = useState<boolean | null>(null);
  const [version, setVersion] = useState<string | null>(null);
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [page, setPage] = useState<Page>("dashboard");
  const [presetsRequest, setPresetsRequest] = useState<number | null>(null);
  const [tweaksBusy, setTweaksBusy] = useState(false);
  const [storeHealth, setStoreHealth] = useState<StoreHealth | null>(null);
  const [healthDismissed, setHealthDismissed] = useState(false);
  // Pages that keep their state while hidden are mounted on first visit, not at startup.
  const [visited, setVisited] = useState<Set<Page>>(() => new Set<Page>(["dashboard"]));

  const contentRef = useRef<HTMLElement>(null);
  const homeRef = useRef<HTMLDivElement>(null);
  const homeBtnRef = useRef<HTMLButtonElement>(null);
  const homeScroll = useRef(0);
  const leftVia = useRef<Page | null>(null);
  const prevPage = useRef<Page>("dashboard");

  function goTo(next: Page) {
    // Remember where Home was scrolled, and which card was used, before it gets hidden.
    if (page === "dashboard" && next !== "dashboard") {
      homeScroll.current = contentRef.current?.scrollTop ?? 0;
      leftVia.current = next;
    }
    setVisited((prev) => (prev.has(next) ? prev : new Set(prev).add(next)));
    setPage(next);
  }

  function navigate(next: Page) {
    goTo(next);
  }

  // Runs before paint so Home never flashes at the top: scroll first, then focus without scrolling.
  useLayoutEffect(() => {
    const from = prevPage.current;
    prevPage.current = page;
    const content = contentRef.current;
    if (page === "dashboard") {
      if (content) content.scrollTop = homeScroll.current;
      if (from !== "dashboard" && leftVia.current) {
        const card = homeRef.current?.querySelector<HTMLElement>(`[data-page-card="${leftVia.current}"]`);
        card?.focus({ preventScroll: true });
      }
    } else {
      if (content) content.scrollTop = 0;
      if (from === "dashboard") homeBtnRef.current?.focus({ preventScroll: true });
    }
  }, [page]);

  useEffect(() => {
    if (page === "dashboard") return;
    function onKey(e: KeyboardEvent) {
      if (e.defaultPrevented || !e.altKey || e.key !== "ArrowLeft") return;
      const t = e.target;
      if (t instanceof HTMLElement && (t.matches("input, textarea, select") || t.isContentEditable)) return;
      e.preventDefault();
      navigate("dashboard");
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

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
      <header className="topbar">
        {page !== "dashboard" ? (
          <>
            <button ref={homeBtnRef} type="button" className="button small" aria-label="Back to Home" onClick={() => navigate("dashboard")}>
              ← {HOME_LABEL}
            </button>
            <span className="topbar-title">{pageLabel(page)}</span>
          </>
        ) : (
          <span className="topbar-title">Optimizer</span>
        )}
        <span className="topbar-mode">{elevated === null ? "" : elevated ? "Administrator" : "Standard user"}</span>
      </header>
      <main className="content" ref={contentRef}>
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
          <div hidden={page !== "dashboard"} ref={homeRef}>
            <Dashboard
              active={page === "dashboard"}
              onNavigate={navigate}
              elevated={elevated}
              version={version}
              storeHealth={storeHealth}
            />
          </div>
        )}
        {page === "processes" && <Processes elevated={elevated} />}
        {page === "startup" && <Startup />}
        {page === "services" && <Services />}
        {/* Setup, Tweaks and Interrupts stay mounted after the first visit so an apply in progress survives switching pages. */}
        {visited.has("setup") && (
          <div hidden={page !== "setup"}>
            <Setup
              restartDisabled={tweaksBusy}
              onNavigate={(p) => {
                if (p === "tweaks") setPresetsRequest(Date.now());
                goTo(p);
              }}
            />
          </div>
        )}
        {page === "specs" && <Specs />}
        {page === "usb" && <Usb />}
        {page === "network" && <Network />}
        {visited.has("tweaks") && (
          <div hidden={page !== "tweaks"}>
            <Tweaks presetsRequest={presetsRequest} active={page === "tweaks"} onBusyChange={setTweaksBusy} />
          </div>
        )}
        {page === "security" && <Security />}
        {visited.has("interrupts") && (
          <div hidden={page !== "interrupts"}>
            <Interrupts />
          </div>
        )}
        {/* Stays mounted so a running scan and its results survive switching pages. */}
        <div hidden={page !== "storage"}>
          <Storage />
        </div>
        <div hidden={page !== "cleanup"}>
          <Cleanup />
        </div>
        {page === "settings" && (
          <Settings settings={settings} loadError={settingsError} onRetry={loadSettings} version={version} elevated={elevated} />
        )}
        {/* Stays mounted so a running update check survives switching pages. */}
        <div hidden={page !== "updates"}>
          <Updates active={page === "updates"} />
        </div>
      </main>
      <DisplayConfirmHost />
    </div>
  );
}

export default App;
