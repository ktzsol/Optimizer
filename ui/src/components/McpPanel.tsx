import { useCallback, useEffect, useId, useRef, useState } from "react";
import { commands, type McpActivityEntry, type McpStatus } from "../bindings";
import { describeError } from "../lib/errors";
import { Button, Card, Dialog, Group, GroupRow, Notice, Pill, Switch } from "./ui";

const POLL_MS = 3000;

/** Four dots and the last four characters, so the token can be recognised without being shown. */
function mask(token: string): string {
  return `••••${token.slice(-4)}`;
}

function claudeCodeCommand(endpoint: string, token: string): string {
  return `claude mcp add --transport http optimizer ${endpoint} --header "Authorization: Bearer ${token}"`;
}

function claudeDesktopConfig(endpoint: string, token: string): string {
  return JSON.stringify(
    {
      mcpServers: {
        optimizer: {
          command: "npx",
          args: ["-y", "mcp-remote@0.16.6", endpoint, "--header", "Authorization:${AUTH_HEADER}", "--transport", "http-only", "--allow-http"],
          env: { AUTH_HEADER: `Bearer ${token}` },
        },
      },
    },
    null,
    2,
  );
}

export function McpPanel() {
  const [status, setStatus] = useState<McpStatus | null>(null);
  const [activity, setActivity] = useState<McpActivityEntry[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [showToken, setShowToken] = useState(false);
  const [confirmRegenerate, setConfirmRegenerate] = useState(false);
  const [copied, setCopied] = useState<string | null>(null);
  const alive = useRef(true);
  const connectId = useId();
  const writeId = useId();

  const refresh = useCallback(() => {
    Promise.all([commands.mcpStatus(), commands.mcpActivity(20)])
      .then(([s, a]) => {
        if (!alive.current) return;
        setStatus(s);
        setActivity(a);
        setError(null);
      })
      .catch((e: unknown) => {
        if (alive.current) setError(describeError(e));
      });
  }, []);

  useEffect(() => {
    alive.current = true;
    refresh();
    const timer = window.setInterval(refresh, POLL_MS);
    return () => {
      alive.current = false;
      window.clearInterval(timer);
    };
  }, [refresh]);

  function change(run: () => Promise<McpStatus>) {
    setBusy(true);
    run()
      .then((s) => {
        if (!alive.current) return;
        setStatus(s);
        setError(null);
        refresh();
      })
      .catch((e: unknown) => {
        if (alive.current) setError(describeError(e));
      })
      .finally(() => {
        if (alive.current) setBusy(false);
      });
  }

  function copy(label: string, text: string) {
    navigator.clipboard
      .writeText(text)
      .then(() => {
        if (!alive.current) return;
        setCopied(label);
        window.setTimeout(() => {
          if (alive.current) setCopied((c) => (c === label ? null : c));
        }, 2000);
      })
      .catch(() => {
        if (alive.current) setError("Couldn't copy to the clipboard.");
      });
  }

  const shown = (token: string) => (showToken ? token : mask(token));

  function snippet(label: string, title: string, real: string, display: string) {
    return (
      <div className="mcp-snippet">
        <div className="mcp-snippet-head">
          <span className="muted-inline">{title}</span>
          <Button size="small" onClick={() => copy(label, real)}>
            {copied === label ? "Copied" : "Copy"}
          </Button>
        </div>
        <pre className="mcp-code">{display}</pre>
      </div>
    );
  }

  const startFailed = status !== null && status.error !== null && status.enabled && !status.running;

  return (
    <Card
      title="AI agents (MCP)"
      className="mcp-panel"
      status={
        status !== null && !startFailed ? (
          <Pill dot tone={status.running ? "good" : "neutral"}>
            {status.running ? `Running on 127.0.0.1:${status.port}` : "Off"}
          </Pill>
        ) : undefined
      }
    >
      {status === null ? (
        error === null ? (
          <p className="muted-inline">Loading&hellip;</p>
        ) : (
          <>
            <Notice tone="error" role="alert">
              {error}
            </Notice>
            <Button size="small" onClick={refresh}>
              Retry
            </Button>
          </>
        )
      ) : (
        <>
          {startFailed && (
            <Notice tone="error" role="alert">
              {status.error}
            </Notice>
          )}
          <Group>
            <GroupRow
              label={
                <>
                  <span id={connectId} className="mcp-row-title">
                    Allow AI agents to connect (MCP server)
                  </span>
                  <span className="mcp-row-desc">
                    Runs a Model Context Protocol server on this PC while Optimizer is open, at {status.endpoint}. Only programs on this PC that have the token below can connect.
                    Connected agents can read what Optimizer shows: system overview, tweaks, presets, services, startup items and drive health.
                  </span>
                </>
              }
            >
              <Switch checked={status.enabled} disabled={busy} onChange={(next) => change(() => commands.mcpSetEnabled(next))} aria-labelledby={connectId} />
            </GroupRow>
          </Group>
          {!status.persisted && (
            <Notice tone="info">The settings database isn't available, so these switches reset when Optimizer closes.</Notice>
          )}

          <h3 className="mcp-subhead">Token</h3>
          <div className="mcp-token">
            <code className="mcp-code">{shown(status.token)}</code>
            <Button size="small" onClick={() => setShowToken((v) => !v)}>
              {showToken ? "Hide" : "Show"}
            </Button>
            <Button size="small" onClick={() => copy("token", status.token)}>
              {copied === "token" ? "Copied" : "Copy"}
            </Button>
            {!confirmRegenerate && (
              <Button size="small" disabled={busy} onClick={() => setConfirmRegenerate(true)} data-mcp-regenerate>
                Regenerate
              </Button>
            )}
          </div>
          {confirmRegenerate && (
            <Dialog
              title="Regenerate?"
              onCancel={() => setConfirmRegenerate(false)}
              actions={
                <>
                  <Button
                    variant="primary"
                    disabled={busy}
                    onClick={() => {
                      setConfirmRegenerate(false);
                      change(() => commands.mcpRegenerateToken());
                    }}
                  >
                    Confirm
                  </Button>
                  <Button onClick={() => setConfirmRegenerate(false)}>Cancel</Button>
                </>
              }
            >
              Connected agents will need the new token.
            </Dialog>
          )}
          <p className="muted-inline mcp-note">
            The token goes into your agent's own configuration file, where any program running as you can read it. Regenerate it if it may have leaked.
          </p>

          {status.enabled && (
            <>
              {snippet("code", "Claude Code:", claudeCodeCommand(status.endpoint, status.token), claudeCodeCommand(status.endpoint, shown(status.token)))}
              {snippet(
                "desktop",
                "Claude Desktop (claude_desktop_config.json; needs Node.js):",
                claudeDesktopConfig(status.endpoint, status.token),
                claudeDesktopConfig(status.endpoint, shown(status.token)),
              )}
            </>
          )}

          <Group className="mcp-write-group">
            <GroupRow
              label={
                <>
                  <span id={writeId} className="mcp-row-title">
                    Allow agents to make changes
                  </span>
                  <span className="mcp-row-desc">
                    This lets any program running as you on this PC make administrator-level changes through Optimizer without a UAC prompt, as long as it has the token: apply and undo
                    tweaks and presets, start, stop and reconfigure services, and turn startup items on or off. The same rules as in the app apply. Turn it off when you don't need it.
                  </span>
                </>
              }
            >
              <Switch
                checked={status.writeEnabled}
                disabled={busy || !status.enabled}
                onChange={(next) => change(() => commands.mcpSetWriteEnabled(next))}
                aria-labelledby={writeId}
              />
            </GroupRow>
          </Group>

          <h3 className="mcp-subhead">Changes made through MCP</h3>
          {activity.length === 0 ? (
            <p className="muted-inline">None yet.</p>
          ) : (
            <ul className="mcp-activity">
              {activity.map((a, i) => (
                <li key={`${a.at}-${i}`}>
                  <span className="mcp-activity-time">{new Date(a.at * 1000).toLocaleString()}</span> &middot; {a.tool} &middot; {a.target} &middot; {a.outcome}
                  {a.message !== null && ` – ${a.message}`}
                </li>
              ))}
            </ul>
          )}
          {error !== null && (
            <Notice tone="error" role="alert">
              {error}
            </Notice>
          )}
        </>
      )}
    </Card>
  );
}
