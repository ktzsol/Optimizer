import { useRef, useState } from "react";
import { AlertDialog } from "../components/AlertDialog";
import { McpPanel } from "../components/McpPanel";
import { commands, type AppSettings, type LegalDoc } from "../bindings";
import { describeError } from "../lib/errors";

const LEGAL_DOCS: { doc: LegalDoc; title: string }[] = [
  { doc: "license", title: "License agreement" },
  { doc: "privacy", title: "Privacy notice" },
  { doc: "thirdPartyLicenses", title: "Third-party licenses" },
  { doc: "thirdPartyNotices", title: "Third-party notices" },
];

type Props = {
  settings: AppSettings | null;
  version: string | null;
  elevated: boolean | null;
  loadError: string | null;
  onRetry: () => void;
};

export default function Settings({ settings, version, elevated, loadError, onRetry }: Props) {
  const [legal, setLegal] = useState<{ title: string; text: string | null; error: string | null } | null>(null);
  const legalToken = useRef(0);

  function openLegal(doc: LegalDoc, title: string) {
    const token = ++legalToken.current;
    setLegal({ title, text: null, error: null });
    commands
      .legalDoc(doc)
      .then((text) => {
        if (legalToken.current === token) setLegal({ title, text, error: null });
      })
      .catch((e: unknown) => {
        if (legalToken.current === token) setLegal({ title, text: null, error: describeError(e) });
      });
  }

  return (
    <section>
      <h1>Settings</h1>

      <div className="panel spaced">
        <h2>Network</h2>
        {settings === null ? (
          loadError === null ? (
            <p className="muted-inline">Loading&hellip;</p>
          ) : (
            <>
              <p role="alert" className="notice error">
                {loadError}
              </p>
              <button type="button" className="button small" onClick={onRetry}>
                Retry
              </button>
            </>
          )
        ) : (
          <>
            <p className="muted-inline">This app only contacts:</p>
            <ul className="plain-list">
              {settings.allowedHosts.map((h) => (
                <li key={h}>{h}</li>
              ))}
            </ul>
          </>
        )}
      </div>

      <div className="panel spaced">
        <h2>About</h2>
        <dl>
          <dt>Version</dt>
          <dd>{version ?? "-"}</dd>
          <dt>Running as</dt>
          <dd>{elevated === null ? "-" : elevated ? "Administrator" : "Standard user"}</dd>
          <dt>Legal</dt>
          <dd>
            {LEGAL_DOCS.map((d) => (
              <button key={d.doc} type="button" className="button small" onClick={() => openLegal(d.doc, d.title)}>
                {d.title}
              </button>
            ))}
          </dd>
        </dl>
        {legal && (
          <AlertDialog labelledBy="legal-title" onCancel={() => setLegal(null)} className="notice confirm">
            <p id="legal-title">
              <strong>{legal.title}</strong>
            </p>
            {legal.text === null && legal.error === null && <p>Loading&hellip;</p>}
            {legal.error !== null && <p role="alert">{legal.error}</p>}
            {legal.text !== null && <pre className="legal-text">{legal.text}</pre>}
            <div className="actions">
              <button type="button" className="button" onClick={() => setLegal(null)}>
                Close
              </button>
            </div>
          </AlertDialog>
        )}
      </div>
      <McpPanel />
    </section>
  );
}
