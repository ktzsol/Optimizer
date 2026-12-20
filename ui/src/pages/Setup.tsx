import { useEffect, useState } from "react";
import ContextMenu, { type MenuItem } from "../components/ContextMenu";
import { InstallMedia } from "../components/InstallMedia";
import { useRestartControls } from "../components/RestartControls";
import { SetupToolList } from "../components/SetupToolList";
import { Button, Card, Chip, Dialog, Notice, PageHeader, useContextMenu } from "../components/ui";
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
  // The step cards that offer two actions get a menu: the target is the step id.
  const menu = useContextMenu<string>();
  const { target: menuTarget, close: closeMenu } = menu;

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

  const menuStep = menuTarget ? SETUP_STEPS.find((s) => s.id === menuTarget.value) : undefined;

  /** The same buttons the step shows, with their labels and disabled rules. */
  function menuItems(stepId: string): MenuItem[] {
    const step = SETUP_STEPS.find((s) => s.id === stepId);
    if (!step) return [];
    const a = step.action;
    if (a.kind === "updates") {
      return [
        { kind: "action", label: "Open Windows Update", onSelect: openWindowsUpdate },
        { kind: "action", label: "Open Drivers", onSelect: () => onNavigate("drivers") },
      ];
    }
    if (a.kind === "script") {
      return [
        { kind: "action", label: "Open website", onSelect: () => openTool(a.toolId) },
        { kind: "action", label: "Run script…", disabled: running, onSelect: () => setConfirmRun(true) },
      ];
    }
    return [];
  }

  return (
    <section className="page setup">
      <PageHeader title="New PC setup">
        <p>A checklist for a fresh Windows install. Work through the steps in order; skip any you don&rsquo;t need.</p>
      </PageHeader>

      {loading && <p className="muted">Loading...</p>}
      {error && (
        <Notice tone="error" role="alert">
          {error}
        </Notice>
      )}

      {overview && (
        <ol className="setup-steps">
          {SETUP_STEPS.map((step, i) => {
            const a = step.action;
            const tool = a.kind === "script" ? overview.tools.find((t) => t.id === a.toolId) : undefined;
            const hasMenu = a.kind === "updates" || (a.kind === "script" && tool !== undefined);
            const bound = menu.bind(step.id);
            return (
              <li key={step.id}>
                <Card
                  className={`setup-step${menuTarget?.value === step.id ? " menu" : ""}`}
                  data-step={step.id}
                  title={`${i + 1}. ${step.title}`}
                  status={step.optional ? <Chip>Optional</Chip> : undefined}
                  {...(hasMenu
                    ? {
                        role: "group",
                        "aria-label": step.title,
                        tabIndex: 0,
                        onContextMenu: bound.onContextMenu,
                        onKeyDown: bound.onKeyDown,
                      }
                    : {})}
                >
                  <p className="muted-inline">{step.detail}</p>
                  {a.kind === "page" && (
                    <div className="actions">
                      <Button size="small" variant="primary" onClick={() => onNavigate(a.page)}>
                        {a.label}
                      </Button>
                    </div>
                  )}
                  {a.kind === "updates" && (
                    <>
                      <div className="actions">
                        <Button size="small" variant="primary" onClick={openWindowsUpdate}>
                          Open Windows Update
                        </Button>
                        <Button size="small" onClick={() => onNavigate("drivers")}>
                          Open Drivers
                        </Button>
                      </div>
                      {wuError && (
                        <Notice tone="error" role="alert">
                          {wuError}
                        </Notice>
                      )}
                    </>
                  )}
                  {a.kind === "links" && (
                    <>
                      {overview.tools.some((t) => t.group === a.group) && (
                        <SetupToolList tools={overview.tools.filter((t) => t.group === a.group)} toolErrors={toolErrors} onOpenTool={openTool} />
                      )}
                      <p className="muted">
                        These are independent third-party tools. This app isn&rsquo;t affiliated with or endorsed by their
                        makers; each link opens the maker&rsquo;s own site.
                      </p>
                    </>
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
                        <Button size="small" variant="primary" onClick={() => openTool(tool.id)}>
                          Open website
                        </Button>
                        <Button size="small" variant="primary" disabled={running} onClick={() => setConfirmRun(true)}>
                          Run script&hellip;
                        </Button>
                      </div>
                      {confirmRun && (
                        <Dialog
                          title={tool.name}
                          onCancel={() => setConfirmRun(false)}
                          actions={
                            <>
                              <Button variant="primary" disabled={running} onClick={() => runScript(tool.id)}>
                                Run
                              </Button>
                              <Button onClick={() => setConfirmRun(false)}>Cancel</Button>
                            </>
                          }
                        >
                          <p>
                            This downloads the latest MAS script from get.activated.win and runs it in a new PowerShell
                            window (you need to be running this app as administrator). Nothing changes until you pick an option there.
                          </p>
                          <p className="muted">
                            Microsoft Activation Scripts (MAS) is an independent open-source project. It isn&rsquo;t made
                            by, affiliated with or endorsed by Microsoft or by this app. Activating Windows this way may
                            not meet Microsoft&rsquo;s license terms; you&rsquo;re responsible for having a valid license
                            for your copy of Windows. Use at your own risk.
                          </p>
                        </Dialog>
                      )}
                      {toolErrors[tool.id] && (
                        <Notice tone="error" role="alert">
                          {toolErrors[tool.id]}
                        </Notice>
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
                </Card>
              </li>
            );
          })}
        </ol>
      )}
      {overview && (
        <InstallMedia tools={overview.tools.filter((t) => t.group === "installMedia")} toolErrors={toolErrors} onOpenTool={openTool} />
      )}
      {menuTarget && menuStep && (
        <ContextMenu
          key={`${menuTarget.value}:${menuTarget.x}:${menuTarget.y}`}
          x={menuTarget.x}
          y={menuTarget.y}
          items={menuItems(menuStep.id)}
          onClose={closeMenu}
          label={`${menuStep.title} actions`}
        />
      )}
    </section>
  );
}
