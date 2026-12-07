import type { AnswerFileOptions, InstallDrive, InstallEdition, LocaleChoice, OwnInstaller, PrivacyLevel } from "../bindings";
import { formatBytes } from "./format.ts";

/** The install USB form as the panel holds it. */
export interface AnswerFileForm {
  account: string;
  password: string;
  computer: string;
  skipNetwork: boolean;
  /** Answer language, region and keyboard here instead of in Setup. */
  chooseLocale: boolean;
  language: string;
  region: string;
  keyboard: string;
  edition: InstallEdition;
  acceptLicense: boolean;
  privacy: PrivacyLevel;
  /** Run the Optimizer installer from the USB at the first sign-in. */
  installOptimizer: boolean;
}

/**
 * Builds the options the backend expects from the form fields. A blank PC name means "let Windows
 * pick"; a blank password means none. The password is sent exactly as typed, never trimmed.
 */
export function answerFileOptions(form: AnswerFileForm): AnswerFileOptions {
  const pc = form.computer.trim();
  return {
    accountName: form.account.trim(),
    password: form.password === "" ? null : form.password,
    computerName: pc === "" ? null : pc,
    skipNetwork: form.skipNetwork,
    locale: form.chooseLocale ? { language: form.language, region: form.region, keyboard: form.keyboard } : null,
    edition: form.edition,
    acceptLicense: form.acceptLicense,
    privacy: form.privacy,
    installOptimizer: form.installOptimizer,
  };
}

/** Keeps `current` if set; otherwise the drive's only language if the list has it; otherwise en-US. */
export function pickLanguage(drive: InstallDrive | null, locales: LocaleChoice[], current: string): string {
  if (current !== "") return current;
  if (drive !== null && drive.languages.length === 1) {
    const found = locales.find((l) => l.tag.toLowerCase() === drive.languages[0].toLowerCase());
    if (found) return found.tag;
  }
  return "en-US";
}

/** Plain notes shown under the form about what the file leaves to Setup. */
export function firstPhaseNotes(options: AnswerFileOptions): string[] {
  const notes = ["Setup always asks which disk or partition to install on. This file never chooses for you."];
  if (options.edition !== "ask") {
    notes.push(
      "The edition is picked with Microsoft's generic install key, which does not activate Windows. Enter your own key later in Settings > System > Activation. A PC with a key stored by its maker may install that edition instead.",
    );
  }
  if (options.locale !== null || options.edition !== "ask" || options.acceptLicense) {
    notes.push(
      "The newest Windows 11 setup may still show the language, product key or licence screens. If it does, answer them as usual; the rest still applies.",
    );
  }
  return notes;
}

/** One-line description of an install drive, e.g. `E: ESD-USB (USB drive, FAT32, 3.2 GB free)`. */
export function driveLine(d: InstallDrive): string {
  const name = d.label === "" ? d.id : `${d.id} ${d.label}`;
  const parts = [d.removable ? "USB drive" : "fixed disk"];
  if (d.fs !== "") parts.push(d.fs);
  parts.push(`${formatBytes(d.free)} free`);
  return `${name} (${parts.join(", ")})`;
}

/** Short note about the answer file already on a drive, or null if there is none. */
export function answerFileNote(d: InstallDrive): string | null {
  if (d.answerFile === "ours") return "Answer file: Optimizer";
  if (d.answerFile === "other") return "Answer file: another tool";
  return null;
}

/** What the user should know before writing to this drive, most important first. */
export function writeWarnings(d: InstallDrive, options: AnswerFileOptions): string[] {
  const out: string[] = [];
  const language = options.locale?.language;
  if (language !== undefined && d.languages.length > 0 && !d.languages.some((l) => l.toLowerCase() === language.toLowerCase())) {
    out.push(
      `This USB holds Windows in ${d.languages.join(", ")}, not ${language}. Setup may stop with an error or ask for the language anyway. Pick a language the USB has, or untick "Choose language, region and keyboard here" so Setup asks.`,
    );
  }
  if (d.answerFile === "other") {
    out.push(
      `${d.id} already has an answer file that Optimizer didn't make. It will be replaced; a copy is kept on the drive with "backup" in its name.`,
    );
  }
  if (d.creatorAnswerFile) {
    out.push(
      "The tool that made this USB (such as Rufus) added its own setup customisation. Its settings and these can mix; for a predictable result, recreate the USB without customisation first.",
    );
  }
  if (!d.removable) {
    out.push(`${d.id} is a fixed disk, not a USB stick. Make sure it is the install drive you mean.`);
  }
  return out;
}

/** Keeps the selected drive if it is still connected, otherwise picks the only candidate (or none). */
export function pickDrive(drives: InstallDrive[], current: string | null): string | null {
  if (current !== null && drives.some((d) => d.id === current)) return current;
  return drives.length === 1 ? drives[0].id : null;
}

export interface FallbackCommand {
  command: string;
  note: string;
}

/** Typed in the command window that Shift+F10 opens during Windows setup. Microsoft has been removing these. */
export const FALLBACK_COMMANDS: FallbackCommand[] = [
  {
    command: "start ms-cxh:localonly",
    note: "Opens the classic local account dialog. Works on Windows 11 24H2 and earlier; removed from the newest builds.",
  },
  {
    command: "oobe\\bypassnro",
    note: "Restarts setup and adds an \"I don't have internet\" option. Unplug the network cable first. Removed from builds released since spring 2025.",
  },
];

/** What the "4. Optimizer" section says about the installer stored next to the app: the hint, or why the option is unavailable. */
export function installerLine(own: OwnInstaller | null): string {
  if (own === null) {
    return "Not available in this copy of Optimizer: its installer isn't stored next to the app. Reinstall Optimizer with its current installer to turn this on.";
  }
  return `This copy of Optimizer's installer (${formatBytes(own.size)}) is copied to the USB and run once, without questions, when the new account first signs in. Optimizer is installed but not opened, and no settings are changed.`;
}
