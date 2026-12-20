import { useEffect, useState } from "react";
import ContextMenu, { type MenuItem } from "../components/ContextMenu";
import { InstallMedia } from "../components/InstallMedia";
import { Button, Card, Chip, Dialog, Notice, PageHeader, useContextMenu } from "../components/ui";
import { commands, type SetupOverview } from "../bindings";
import { describeError } from "../lib/errors";
import { SETUP_STEPS } from "../lib/setupText";

export default function Setup() {
  const [overview, setOverview] = useState<SetupOverview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [toolErrors, setToolErrors] = useState<Record<string, string>>({});
  const [confirmRun, setConfirmRun] = useState(false);
  const [running, setRunning] = useState(false);
  // The step card that offers two actions gets a menu: the target is the step id.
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

  function runScript(id: string) {
    setConfirmRun(false);
    setRunning(true);
    setToolErrors((prev) => ({ ...prev, [id]: "" }));
    commands
      .runActivationScript()
      .catch((e: unknown) => setToolErrors((prev) => ({ ...prev, [id]: describeError(e) })))
      .finally(() => setRunning(false));
  }

  const menuStep = menuTarget ? SETUP_STEPS.find((s) => s.id === menuTarget.value) : undefined;

  /** The same buttons the step shows, with their labels and disabled rules. */
  function menuItems(stepId: string): MenuItem[] {
    const step = SETUP_STEPS.find((s) => s.id === stepId);
    if (!step) return [];
    const a = step.action;
    return [
      { kind: "action", label: "Open website", onSelect: () => openTool(a.toolId) },
      { kind: "action", label: "Run script…", disabled: running, onSelect: () => setConfirmRun(true) },
    ];
  }

  return (
    <section className="page setup">
      <PageHeader title="New PC setup">
        <p>Optional helpers for a fresh Windows install.</p>
      </PageHeader>

      {loading && <p className="muted">Loading...</p>}
      {error && (
        <Notice tone="error" role="alert">
          {error}
        </Notice>
      )}

      {overview && (
        <ul className="setup-steps">
          {SETUP_STEPS.map((step) => {
            const a = step.action;
            const tool = overview.tools.find((t) => t.id === a.toolId);
            const hasMenu = tool !== undefined;
            const bound = menu.bind(step.id);
            return (
              <li key={step.id}>
                <Card
                  className={`setup-step${menuTarget?.value === step.id ? " menu" : ""}`}
                  data-step={step.id}
                  title={step.title}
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
                  {tool && (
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
                </Card>
              </li>
            );
          })}
        </ul>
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
