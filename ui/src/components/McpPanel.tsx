import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type McpActivityEntry, type McpStatus } from "../bindings";
import { describeError } from "../lib/errors";

const POLL_MS = 3000;
const WRAP = { whiteSpace: "pre-wrap", overflowWrap: "anywhere" } as const;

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
      <div>
        <p className="muted-inline">{title}</p>
        <pre style={WRAP}>{display}</pre>
        <button type="button" className="button small" onClick={() => copy(label, real)}>
          {copied === label ? "Copied" : "Copy"}
        </button>
      </div>
    );
  }

  return (
    <div className="panel spaced">
      <h2>AI agents (MCP)</h2>
      {status === null ? (
        error === null ? (
          <p className="muted-inline">Loading&hellip;</p>
        ) : (
          <>
            <p role="alert" className="notice error">
              {error}
            </p>
            <button type="button" className="button small" onClick={refresh}>
              Retry
            </button>
          </>
        )
      ) : (
        <>
          <label className="check-row">
            <input type="checkbox" checked={status.enabled} disabled={busy} onChange={(e) => change(() => commands.mcpSetEnabled(e.currentTarget.checked))} />
            Allow AI agents to connect (MCP server)
          </label>
          <p className="muted-inline" style={WRAP}>
            Runs a Model Context Protocol server on this PC while Optimizer is open, at {status.endpoint}. Only programs on this PC that have the token below can connect.
            Connected agents can read what Optimizer shows: system overview, tweaks, presets, services, startup items and drive health.
          </p>
          {status.error !== null && status.enabled && !status.running ? (
            <p role="alert" className="notice error" style={WRAP}>
              {status.error}
            </p>
          ) : (
            <p style={WRAP}>{status.running ? `Running on 127.0.0.1:${status.port}` : "Off"}</p>
          )}
          {!status.persisted && (
            <p className="muted-inline" style={WRAP}>
              The settings database isn't available, so these switches reset when Optimizer closes.
            </p>
          )}

          <h3>Token</h3>
          <p style={WRAP}>
            <code>{shown(status.token)}</code>
          </p>
          <div className="row-actions">
            <button type="button" className="button small" onClick={() => setShowToken((v) => !v)}>
              {showToken ? "Hide" : "Show"}
            </button>{" "}
            <button type="button" className="button small" onClick={() => copy("token", status.token)}>
              {copied === "token" ? "Copied" : "Copy"}
            </button>{" "}
            {!confirmRegenerate && (
              <button type="button" className="button small" disabled={busy} onClick={() => setConfirmRegenerate(true)}>
                Regenerate
              </button>
            )}
          </div>
          {confirmRegenerate && (
            <p style={WRAP}>
              Regenerate? Connected agents will need the new token.{" "}
              <button
                type="button"
                className="button small"
                disabled={busy}
                onClick={() => {
                  setConfirmRegenerate(false);
                  change(() => commands.mcpRegenerateToken());
                }}
              >
                Confirm
              </button>{" "}
              <button type="button" className="button small" onClick={() => setConfirmRegenerate(false)}>
                Cancel
              </button>
            </p>
          )}
          <p className="muted-inline" style={WRAP}>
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

          <label className="check-row">
            <input
              type="checkbox"
              checked={status.writeEnabled}
              disabled={busy || !status.enabled}
              onChange={(e) => change(() => commands.mcpSetWriteEnabled(e.currentTarget.checked))}
            />
            Allow agents to make changes
          </label>
          <p className="muted-inline" style={WRAP}>
            This lets any program running as you on this PC make administrator-level changes through Optimizer without a UAC prompt, as long as it has the token: apply and undo tweaks and
            presets, start, stop and reconfigure services, and turn startup items on or off. The same rules as in the app apply. Turn it off when you don't need it.
          </p>

          <h3>Changes made through MCP</h3>
          {activity.length === 0 ? (
            <p className="muted-inline">None yet.</p>
          ) : (
            <ul className="plain-list">
              {activity.map((a, i) => (
                <li key={`${a.at}-${i}`}>
                  {new Date(a.at * 1000).toLocaleString()} &middot; {a.tool} &middot; {a.target} &middot; {a.outcome}
                  {a.message !== null && ` – ${a.message}`}
                </li>
              ))}
            </ul>
          )}
          {error !== null && (
            <p role="alert" className="notice error" style={WRAP}>
              {error}
            </p>
          )}
        </>
      )}
    </div>
  );
}
