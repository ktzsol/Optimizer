import { useEffect, useState } from "react";
import { AlertDialog } from "../components/AlertDialog";
import { InstallMedia } from "../components/InstallMedia";
import { useRestartControls } from "../components/RestartControls";
import { commands, type SetupOverview } from "../bindings";
import { describeError } from "../lib/errors";
import { SETUP_STEPS } from "../lib/setupText";

interface Props {
  onNavigate: (page: "drivers" | "interrupts" | "tweaks") => void;
  /** True while the Tweaks page is planning or applying, so restarting now would interrupt it. */
  restartDisabled?: boolean;
}

export default function Setup({ onNavigate, restartDisabled }: Props) {
  const [overview, setOverview] = useState<SetupOverview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [toolErrors, setToolErrors] = useState<Record<string, string>>({});
  const [confirmRun, setConfirmRun] = useState(false);
  const [running, setRunning] = useState(false);
  const [wuError, setWuError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    commands
      .getSetupOverview()
      .then((o) => {
        if (!cancelled) setOverview(o);
      })
      .catch((e: unknown) => {
        if (!cancelled) setError(describeError(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  function openTool(id: string) {
    setToolErrors((prev) => ({ ...prev, [id]: "" }));
    commands.openSetupTool(id).catch((e: unknown) => setToolErrors((prev) => ({ ...prev, [id]: describeError(e) })));
  }

  function openWindowsUpdate() {
    setWuError(null);
    commands.openWindowsUpdate().catch((e: unknown) => setWuError(describeError(e)));
  }

  function runScript(id: string) {
    setConfirmRun(false);
    setRunning(true);
    setToolErrors((prev) => ({ ...prev, [id]: "" }));
    commands
      .runActivationScript()
      .catch((e: unknown) => setToolErrors((prev) => ({ ...prev, [id]: describeError(e) })))
      .finally(() => setRunning(false));
  }

  const restart = useRestartControls({ small: true, disabled: restartDisabled });

  return (
    <section>
      <div className="title-row">
        <h1>New PC setup</h1>
      </div>
      <p className="muted">A checklist for a fresh Windows install. Work through the steps in order; skip any you don&rsquo;t need.</p>

      {loading && <p className="muted">Loading...</p>}
      {error && (
        <p role="alert" className="notice error">
          {error}
        </p>
      )}

      {overview && (
        <ol className="setup-steps">
          {SETUP_STEPS.map((step, i) => {
            const a = step.action;
            const tool = a.kind === "script" ? overview.tools.find((t) => t.id === a.toolId) : undefined;
            return (
              <li key={step.id} className="panel spaced">
                <h2>
                  {i + 1}. {step.title}
                  {step.optional && <span className="chip">Optional</span>}
                </h2>
                <p className="muted-inline">{step.detail}</p>
                {a.kind === "page" && (
                  <div className="actions">
                    <button type="button" className="button small primary" onClick={() => onNavigate(a.page)}>
                      {a.label}
                    </button>
                  </div>
                )}
                {a.kind === "updates" && (
                  <div className="actions">
                    <button type="button" className="button small primary" onClick={openWindowsUpdate}>
                      Open Windows Update
                    </button>
                    <button type="button" className="button small" onClick={() => onNavigate("drivers")}>
                      Open Drivers
                    </button>
                    {wuError && (
                      <span role="alert" className="result bad">
                        {wuError}
                      </span>
                    )}
                  </div>
                )}
                {a.kind === "links" &&
                  overview.tools
                    .filter((t) => t.group === a.group)
                    .map((t) => (
                      <div key={t.id}>
                        <p>
                          <strong>{t.name}</strong> <span className="muted-inline">{t.purpose}</span>{" "}
                          <button type="button" className="button small" title={t.url} onClick={() => openTool(t.id)}>
                            Open
                          </button>
                        </p>
                        {toolErrors[t.id] && (
                          <p role="alert" className="notice error">
                            {toolErrors[t.id]}
                          </p>
                        )}
                      </div>
                    ))}
                {a.kind === "links" && (
                  <p className="muted">
                    These are independent third-party tools. This app isn&rsquo;t affiliated with or endorsed by their
                    makers; each link opens the maker&rsquo;s own site.
                  </p>
                )}
                {a.kind === "script" && tool && (
                  <div>
                    <p>
                      <strong>{tool.name}</strong> &mdash; {tool.purpose}
                    </p>
                    <p className="muted-inline">{tool.url}</p>
                    <p className="muted-inline">
                      Command: <code>{overview.activationCommand}</code>
                    </p>
                    <div className="actions">
                      <button type="button" className="button small primary" onClick={() => openTool(tool.id)}>
                        Open website
                      </button>
                      <button
                        type="button"
                        className="button small primary"
                        disabled={running}
                        onClick={() => setConfirmRun(true)}
                      >
                        Run script&hellip;
                      </button>
                    </div>
                    {confirmRun && (
                      <AlertDialog labelledBy="mas-confirm-text" onCancel={() => setConfirmRun(false)} className="notice confirm">
                        <p id="mas-confirm-text">
                          This downloads the latest MAS script from get.activated.win and runs it in a new PowerShell
                          window (you need to be running this app as administrator). Nothing changes until you pick an option there.
                        </p>
                        <p className="muted">
                          Microsoft Activation Scripts (MAS) is an independent open-source project. It isn&rsquo;t made
                          by, affiliated with or endorsed by Microsoft or by this app. Activating Windows this way may
                          not meet Microsoft&rsquo;s license terms; you&rsquo;re responsible for having a valid license
                          for your copy of Windows. Use at your own risk.
                        </p>
                        <div className="actions">
                          <button
                            type="button"
                            className="button primary"
                            disabled={running}
                            onClick={() => runScript(tool.id)}
                          >
                            Run
                          </button>
                          <button type="button" className="button" onClick={() => setConfirmRun(false)}>
                            Cancel
                          </button>
                        </div>
                      </AlertDialog>
                    )}
                    {toolErrors[tool.id] && (
                      <p role="alert" className="notice error">
                        {toolErrors[tool.id]}
                      </p>
                    )}
                  </div>
                )}
                {a.kind === "restart" && (
                  <>
                    <div className="actions">{restart.buttons}</div>
                    {restart.feedback}
                    {restartDisabled && <p className="muted-inline">The Tweaks page has a change in progress.</p>}
                  </>
                )}
              </li>
            );
          })}
        </ol>
      )}
      {overview && (
        <InstallMedia tools={overview.tools.filter((t) => t.group === "installMedia")} toolErrors={toolErrors} onOpenTool={openTool} />
      )}
    </section>
  );
}
