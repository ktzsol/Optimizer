import { useCallback, useEffect, useMemo, useState } from "react";
import { commands, type AnswerFileWritten, type InstallDrive, type InstallEdition, type LocaleChoice, type OwnInstaller, type PrivacyLevel, type SetupTool } from "../bindings";
import { describeError } from "../lib/errors";
import { answerFileNote, answerFileOptions, driveLine, FALLBACK_COMMANDS, firstPhaseNotes, installerLine, pickDrive, pickLanguage, writeWarnings } from "../lib/installMedia";
import { AlertDialog } from "./AlertDialog";

interface Props {
  /** Tools that make an install USB (Setup tool group `installMedia`). */
  tools: SetupTool[];
  toolErrors: Record<string, string>;
  onOpenTool: (id: string) => void;
}

/** Setup page panel: puts an answer file on a Windows install USB so the next install uses a local account. */
export function InstallMedia({ tools, toolErrors, onOpenTool }: Props) {
  const [open, setOpen] = useState(false);
  const [account, setAccount] = useState("");
  const [computer, setComputer] = useState("");
  const [skipNetwork, setSkipNetwork] = useState(true);
  const [password, setPassword] = useState("");
  const [showPassword, setShowPassword] = useState(false);
  const [chooseLocale, setChooseLocale] = useState(true);
  const [locales, setLocales] = useState<LocaleChoice[]>([]);
  const [language, setLanguage] = useState("en-US");
  const [region, setRegion] = useState("en-US");
  const [keyboard, setKeyboard] = useState("en-US");
  const [languageTouched, setLanguageTouched] = useState(false);
  const [regionTouched, setRegionTouched] = useState(false);
  const [keyboardTouched, setKeyboardTouched] = useState(false);
  const [edition, setEdition] = useState<InstallEdition>("ask");
  const [acceptLicense, setAcceptLicense] = useState(false);
  const [privacy, setPrivacy] = useState<PrivacyLevel>("off");
  const [installOptimizer, setInstallOptimizer] = useState(false);
  // The installer stored next to the app: undefined while loading, null when there is none.
  const [own, setOwn] = useState<OwnInstaller | null | undefined>(undefined);
  const [xml, setXml] = useState<string | null>(null);
  const [optionError, setOptionError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  const [drives, setDrives] = useState<InstallDrive[] | null>(null);
  const [drivesError, setDrivesError] = useState<string | null>(null);
  const [loadingDrives, setLoadingDrives] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);

  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<{ kind: "write" | "remove"; drive: string } | null>(null);
  const [written, setWritten] = useState<AnswerFileWritten | null>(null);
  const [removedFrom, setRemovedFrom] = useState<string | null>(null);
  const [removedWhat, setRemovedWhat] = useState("the answer files");
  const [actionError, setActionError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    setLoadingDrives(true);
    setDrivesError(null);
    try {
      const list = await commands.listInstallDrives();
      setDrives(list);
      setSelected((cur) => pickDrive(list, cur));
    } catch (e) {
      setDrivesError(describeError(e));
    } finally {
      setLoadingDrives(false);
    }
  }, []);

  useEffect(() => {
    if (open) void refresh();
  }, [open, refresh]);

  // The language lists never change, so they are fetched once when the panel first opens.
  useEffect(() => {
    if (!open || locales.length > 0) return;
    commands
      .listAnswerFileLocales()
      .then(setLocales)
      .catch(() => setLocales([]));
  }, [open, locales.length]);

  // The installer stored next to the app is looked up once, when the panel first opens.
  useEffect(() => {
    if (!open || own !== undefined) return;
    commands
      .ownInstaller()
      .then(setOwn)
      .catch(() => setOwn(null));
  }, [open, own]);

  const options = useMemo(
    () => answerFileOptions({ account, password, computer, skipNetwork, chooseLocale, language, region, keyboard, edition, acceptLicense, privacy, installOptimizer }),
    [account, password, computer, skipNetwork, chooseLocale, language, region, keyboard, edition, acceptLicense, privacy, installOptimizer],
  );

  const drive = drives?.find((d) => d.id === selected) ?? null;
  const warnings = drive ? writeWarnings(drive, options) : [];
  const notes = firstPhaseNotes(options);

  /** Sets the display language; region and keyboard follow it until the user changes them by hand. */
  const applyLanguage = useCallback(
    (tag: string) => {
      setLanguage(tag);
      if (!regionTouched) setRegion(tag);
      if (!keyboardTouched) setKeyboard(tag);
    },
    [regionTouched, keyboardTouched],
  );

  // Until the user picks a language, follow what the selected USB holds.
  useEffect(() => {
    if (languageTouched || locales.length === 0) return;
    const tag = pickLanguage(drive, locales, "");
    if (locales.some((l) => l.tag === tag && l.displayLanguage)) applyLanguage(tag);
  }, [drive, locales, languageTouched, applyLanguage]);

  // The backend validates the names and builds the file; the form only shows the outcome.
  useEffect(() => {
    setCopied(false);
    if (!open || account.trim() === "") {
      setXml(null);
      setOptionError(null);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      commands
        .previewAnswerFile(options)
        .then((text) => {
          if (cancelled) return;
          setXml(text);
          setOptionError(null);
        })
        .catch((e: unknown) => {
          if (cancelled) return;
          setXml(null);
          setOptionError(typeof e === "object" && e !== null && "message" in e ? String(e.message) : describeError(e));
        });
    }, 250);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [open, account, options]);

  function copyXml() {
    if (xml === null) return;
    navigator.clipboard
      .writeText(xml)
      .then(() => setCopied(true))
      .catch(() => setCopied(false));
  }

  async function write() {
    if (!drive || xml === null) return;
    setConfirm(false);
    setBusy(true);
    setProgress({ kind: "write", drive: drive.id });
    setActionError(null);
    setWritten(null);
    setRemovedFrom(null);
    try {
      setWritten(await commands.writeAnswerFile(drive.id, options, drive.answerFile === "other"));
    } catch (e) {
      setActionError(describeError(e));
    } finally {
      setBusy(false);
      setProgress(null);
      void refresh();
    }
  }

  async function remove(id: string) {
    const target = drives?.find((d) => d.id === id);
    const files = target?.answerFile === "ours" ? ["the answer files"] : [];
    setRemovedWhat([...files, ...(target?.installer ? ["the installer folder"] : [])].join(" and ") || "the answer files");
    setBusy(true);
    setProgress({ kind: "remove", drive: id });
    setActionError(null);
    setWritten(null);
    setRemovedFrom(null);
    try {
      await commands.removeAnswerFile(id);
      setRemovedFrom(id);
    } catch (e) {
      setActionError(describeError(e));
    } finally {
      setBusy(false);
      setProgress(null);
      void refresh();
    }
  }

  return (
    <div className="panel spaced">
      <h2>
        Prepare a Windows install USB
        <span className="chip">Optional</span>
      </h2>
      <p className="muted-inline">
        For your next clean install. Adds one small file to a Windows install USB so setup creates a local account and skips the Microsoft
        account sign-in. Nothing on this PC changes.
      </p>
      {!open && (
        <div className="actions">
          <button type="button" className="button small primary" onClick={() => setOpen(true)}>
            Set up&hellip;
          </button>
        </div>
      )}

      {open && (
        <>
          <h3>1. Windows setup</h3>
          <label className="check-row">
            <input type="checkbox" checked={chooseLocale} onChange={(e) => setChooseLocale(e.currentTarget.checked)} />
            Choose language, region and keyboard here
          </label>
          {chooseLocale && (
            <div className="install-form">
              <label htmlFor="install-language">Display language</label>
              <select
                id="install-language"
                value={language}
                onChange={(e) => {
                  setLanguageTouched(true);
                  applyLanguage(e.currentTarget.value);
                }}
              >
                {locales
                  .filter((l) => l.displayLanguage)
                  .map((l) => (
                    <option key={l.tag} value={l.tag}>
                      {l.name}
                    </option>
                  ))}
              </select>
              <label htmlFor="install-region">Region format</label>
              <select
                id="install-region"
                value={region}
                onChange={(e) => {
                  setRegionTouched(true);
                  setRegion(e.currentTarget.value);
                }}
              >
                {locales.map((l) => (
                  <option key={l.tag} value={l.tag}>
                    {l.name}
                  </option>
                ))}
              </select>
              <label htmlFor="install-keyboard">Keyboard</label>
              <select
                id="install-keyboard"
                value={keyboard}
                onChange={(e) => {
                  setKeyboardTouched(true);
                  setKeyboard(e.currentTarget.value);
                }}
              >
                {locales.map((l) => (
                  <option key={l.tag} value={l.tag}>
                    {l.name}
                  </option>
                ))}
              </select>
            </div>
          )}
          <fieldset className="install-choices">
            <legend>Edition</legend>
            {(
              [
                ["ask", "Ask during setup"],
                ["home", "Windows 11 Home"],
                ["pro", "Windows 11 Pro"],
              ] as const
            ).map(([value, text]) => (
              <label key={value} className="check-row">
                <input type="radio" name="install-edition" checked={edition === value} onChange={() => setEdition(value)} />
                {text}
              </label>
            ))}
          </fieldset>
          <label className="check-row">
            <input type="checkbox" checked={acceptLicense} onChange={(e) => setAcceptLicense(e.currentTarget.checked)} />
            Accept the Microsoft licence terms for me
          </label>

          <h3>2. Account</h3>
          <div className="install-form">
            <label htmlFor="install-account">Account name</label>
            <input
              id="install-account"
              type="text"
              maxLength={20}
              autoComplete="off"
              spellCheck={false}
              value={account}
              onChange={(e) => setAccount(e.currentTarget.value)}
            />
            <label htmlFor="install-computer">PC name (optional)</label>
            <input
              id="install-computer"
              type="text"
              maxLength={15}
              autoComplete="off"
              spellCheck={false}
              placeholder="Windows picks one"
              value={computer}
              onChange={(e) => setComputer(e.currentTarget.value)}
            />
            <label htmlFor="install-password">Password (optional)</label>
            <div className="install-password">
              <input
                id="install-password"
                type={showPassword ? "text" : "password"}
                maxLength={127}
                autoComplete="new-password"
                spellCheck={false}
                value={password}
                onChange={(e) => setPassword(e.currentTarget.value)}
              />
              <button type="button" className="button small" aria-pressed={showPassword} onClick={() => setShowPassword((v) => !v)}>
                {showPassword ? "Hide" : "Show"}
              </button>
            </div>
          </div>
          <p className="muted">
            {password === ""
              ? "No password: the account signs in without one. Set one later in Settings > Accounts > Sign-in options."
              : "The password is stored on the USB in a form anyone holding the stick can decode. Use one you are willing to change after the first sign-in."}
          </p>

          <h3>3. Skips</h3>
          <label className="check-row">
            <input type="checkbox" checked={skipNetwork} onChange={(e) => setSkipNetwork(e.currentTarget.checked)} />
            Skip the Wi-Fi screen during setup (connect after you sign in)
          </label>
          <fieldset className="install-choices">
            <legend>Privacy settings</legend>
            <label className="check-row">
              <input type="radio" name="install-privacy" checked={privacy === "off"} onChange={() => setPrivacy("off")} />
              Turn everything off
            </label>
            <label className="check-row">
              <input type="radio" name="install-privacy" checked={privacy === "recommended"} onChange={() => setPrivacy("recommended")} />
              Use Microsoft&rsquo;s recommended settings
            </label>
          </fieldset>
          {optionError && (
            <p role="alert" className="notice error">
              {optionError}
            </p>
          )}
          <ul className="muted install-notes">
            {notes.map((n) => (
              <li key={n}>{n}</li>
            ))}
          </ul>
          {xml !== null && (
            <details>
              <summary>Show the answer file</summary>
              <pre className="install-xml">{xml}</pre>
              <div className="actions">
                <button type="button" className="button small" onClick={copyXml}>
                  {copied ? "Copied" : "Copy"}
                </button>
                <span className="muted-inline">
                  To place it yourself, save this as autounattend.xml in the top folder of the install USB, and a second copy there named unattend.xml.
                </span>
              </div>
            </details>
          )}

          <h3>4. Optimizer</h3>
          <label className="check-row">
            <input
              type="checkbox"
              checked={installOptimizer && own != null}
              disabled={own == null}
              onChange={(e) => setInstallOptimizer(e.currentTarget.checked)}
            />
            {own ? `Install Optimizer ${own.version} automatically at the first sign-in` : "Install Optimizer automatically at the first sign-in"}
          </label>
          {own === null && <p className="muted install-wrap">{installerLine(null)}</p>}
          {own != null && installOptimizer && <p className="muted install-wrap">{installerLine(own)}</p>}

          <h3>5. Install USB</h3>
          {drivesError && (
            <p role="alert" className="notice error">
              {drivesError}
            </p>
          )}
          {drives !== null && drives.length === 0 && (
            <>
              <p>No Windows install USB found. Make one with either tool below, plug it in, then choose Refresh.</p>
              {tools.map((t) => (
                <div key={t.id}>
                  <p>
                    <strong>{t.name}</strong> <span className="muted-inline">{t.purpose}</span>{" "}
                    <button type="button" className="button small" title={t.url} onClick={() => onOpenTool(t.id)}>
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
              <p className="muted">
                In Rufus, leave the &ldquo;Windows User Experience&rdquo; boxes unticked; this file does that job. Drives that hold several
                ISO files (such as Ventoy) aren&rsquo;t supported.
              </p>
            </>
          )}
          {drives !== null && drives.length > 0 && (
            <ul className="install-drives">
              {drives.map((d) => {
                const note = answerFileNote(d);
                return (
                  <li key={d.id} className="install-drive">
                    <label className="check-row">
                      <input type="radio" name="install-drive" checked={selected === d.id} disabled={busy} onChange={() => setSelected(d.id)} />
                      {driveLine(d)}
                      {note && <span className="chip">{note}</span>}
                    </label>
                    {(d.answerFile === "ours" || d.installer) && (
                      <button
                        type="button"
                        className="button small"
                        disabled={busy}
                        title={d.installer && d.answerFile === "ours" ? "Removes the answer files and the OptimizerSetup folder Optimizer put there" : undefined}
                        onClick={() => void remove(d.id)}
                      >
                        {d.answerFile === "ours" ? "Remove answer file" : "Remove installer"}
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
          {drive && drive.installer && !installOptimizer && (
            <p className="muted">This USB carries an Optimizer installer from an earlier write. Writing now removes it.</p>
          )}
          <div className="actions">
            <button type="button" className="button small primary" disabled={busy || confirm || !drive || xml === null} onClick={() => setConfirm(true)}>
              {progress?.kind === "write" ? `Writing to ${progress.drive}` : drive ? `Write to ${drive.id}` : "Write to USB"}&hellip;
            </button>
            <button type="button" className="button small" disabled={busy || loadingDrives} onClick={() => void refresh()}>
              {loadingDrives ? "Looking…" : "Refresh"}
            </button>
            {xml === null && !optionError && <span className="muted-inline">Enter an account name first.</span>}
            {xml !== null && drives !== null && drives.length > 1 && !drive && <span className="muted-inline">Pick a drive.</span>}
          </div>

          {progress !== null && (
            <div role="status" aria-live="polite" className="notice install-progress">
              <div className="install-progress-bar" aria-hidden="true">
                <span />
              </div>
              <p>
                {progress.kind === "write"
                  ? `Writing to ${progress.drive}…${installOptimizer && own != null ? " Copying the Optimizer installer can take a few seconds." : ""} Don't unplug the USB.`
                  : `Removing from ${progress.drive}…`}
              </p>
            </div>
          )}

          {confirm && drive && (
            <AlertDialog labelledBy="install-confirm" onCancel={() => setConfirm(false)} className="notice confirm">
              <p id="install-confirm">
                <strong>
                  Add the answer file to {drive.id}
                  {drive.label ? ` (${drive.label})` : ""}?
                </strong>
              </p>
              <p>
                This writes two small files, autounattend.xml and unattend.xml, to the top folder of the drive. Every PC installed from this
                USB then gets the account &ldquo;{account.trim()}&rdquo; {password === "" ? "without a password" : "with the password you entered"}, until
                you remove them.
              </p>
              {installOptimizer && own != null && (
                <p className="install-wrap">
                  It also copies the Optimizer {own.version} installer to the drive, and every PC installed from this USB runs it once as
                  administrator at the first sign-in.
                </p>
              )}
              {warnings.map((w) => (
                <p key={w}>{w}</p>
              ))}
              <div className="actions">
                <button type="button" className="button primary" onClick={() => void write()}>
                  Write
                </button>
                <button type="button" className="button" onClick={() => setConfirm(false)}>
                  Cancel
                </button>
              </div>
            </AlertDialog>
          )}
          {actionError && (
            <p role="alert" className="notice error">
              {actionError}
            </p>
          )}
          {removedFrom && (
            <p role="status" className="notice">
              Removed {removedWhat} from {removedFrom}. The USB installs Windows the normal way again.
            </p>
          )}
          {written && (
            <div role="status" className="notice">
              <p>
                Saved {written.paths.join(" and ")}. Use &ldquo;Safely remove hardware&rdquo; before you unplug the USB.
              </p>
              {written.installerPath !== null && <p className="install-wrap">The installer was copied to {written.installerPath}.</p>}
              {written.backupPaths.length > 0 && <p>The previous answer file was kept as {written.backupPaths.join(" and ")}.</p>}
            </div>
          )}

          <h3>What to expect</h3>
          <ul>
            <li>Leave the USB plugged in until you reach the desktop.</li>
            {installOptimizer && (
              <li>Optimizer installs by itself a moment after the desktop appears. Keep the USB plugged in until it shows in the Start menu.</li>
            )}
            <li>Setup stops at the disk screen so you choose where to install. This file never chooses or erases a disk.</li>
            <li>Anything you left for Setup to ask (unticked, or &ldquo;Ask during setup&rdquo;) is asked as usual.</li>
            <li>Windows may still check for updates before the desktop; that screen can&rsquo;t be skipped.</li>
            <li>Not tested on every Windows build. If setup shows the usual sign-in screens anyway, nothing is lost: continue by hand.</li>
          </ul>
          <details>
            <summary>No USB prepared? Commands to try during setup</summary>
            <p>
              At the network or sign-in screen, press Shift+F10 (Shift+Fn+F10 on some laptops) and type one of these in the window that
              opens. Microsoft has been removing them, so they may do nothing on a current build; the answer file above is the reliable way.
            </p>
            <ul>
              {FALLBACK_COMMANDS.map((c) => (
                <li key={c.command}>
                  <code>{c.command}</code> <span className="muted-inline">{c.note}</span>
                </li>
              ))}
            </ul>
          </details>
        </>
      )}
    </div>
  );
}
