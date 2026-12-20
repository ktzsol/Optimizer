import { useRef, useState } from "react";
import { McpPanel } from "../components/McpPanel";
import { Button, Card, Dialog, KeyValue, Notice, PageHeader } from "../components/ui";
import { commands, type AppSettings, type LegalDoc, type StoreHealth } from "../bindings";
import { historyText } from "../lib/dashboardModel";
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
  storeHealth: StoreHealth | null;
};

export default function Settings({ settings, version, elevated, loadError, onRetry, storeHealth }: Props) {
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
    <section className="page settings">
      <PageHeader title="Settings" />

      <Card title="Network">
        {settings === null ? (
          loadError === null ? (
            <p className="muted-inline">Loading&hellip;</p>
          ) : (
            <>
              <Notice tone="error" role="alert">
                {loadError}
              </Notice>
              <Button size="small" onClick={onRetry}>
                Retry
              </Button>
            </>
          )
        ) : (
          <>
            <p className="muted-inline settings-lead">This app only contacts:</p>
            <ul className="plain-list">
              {settings.allowedHosts.map((h) => (
                <li key={h}>{h}</li>
              ))}
            </ul>
          </>
        )}
      </Card>

      <Card title="About">
        <KeyValue
          rows={[
            { label: "Version", value: version ?? "-" },
            { label: "Running as", value: elevated === null ? "-" : elevated ? "Administrator" : "Standard user" },
            { label: "Undo history", value: historyText(storeHealth) },
            {
              label: "Legal",
              value: (
                <div className="settings-legal">
                  {LEGAL_DOCS.map((d) => (
                    <Button key={d.doc} size="small" data-legal={d.doc} onClick={() => openLegal(d.doc, d.title)}>
                      {d.title}
                    </Button>
                  ))}
                </div>
              ),
            },
          ]}
        />
        {legal && (
          <Dialog title={legal.title} onCancel={() => setLegal(null)} actions={<Button onClick={() => setLegal(null)}>Close</Button>}>
            {legal.text === null && legal.error === null && <p>Loading&hellip;</p>}
            {legal.error !== null && <p role="alert">{legal.error}</p>}
            {legal.text !== null && <pre className="legal-text">{legal.text}</pre>}
          </Dialog>
        )}
      </Card>
      <McpPanel />
    </section>
  );
}
