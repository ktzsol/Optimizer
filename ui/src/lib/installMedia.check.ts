// Run with `node ui/src/lib/installMedia.check.ts` (Node strips the types).
import type { InstallDrive, LocaleChoice, OwnInstaller } from "../bindings";
import {
  answerFileNote,
  answerFileOptions,
  driveLine,
  FALLBACK_COMMANDS,
  firstPhaseNotes,
  installerLine,
  pickDrive,
  pickLanguage,
  writeWarnings,
  type AnswerFileForm,
} from "./installMedia.ts";

const eq = (a: unknown, b: unknown) => {
  if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
};

const usb: InstallDrive = {
  id: "E:",
  label: "ESD-USB",
  fs: "FAT32",
  removable: true,
  free: 3 * 1024 * 1024 * 1024,
  answerFile: "none",
  creatorAnswerFile: false,
  languages: [],
  installer: false,
};

const form: AnswerFileForm = {
  account: "  Sam ",
  password: "",
  computer: "  ",
  skipNetwork: true,
  chooseLocale: false,
  language: "en-US",
  region: "en-GB",
  keyboard: "de-DE",
  edition: "ask",
  acceptLicense: false,
  privacy: "off",
  installOptimizer: false,
};

const o = answerFileOptions(form);
eq(o.accountName, "Sam");
eq(o.computerName, null);
eq(o.skipNetwork, true);
eq(o.password, null);
eq(o.locale, null);
eq(o.edition, "ask");
eq(o.installOptimizer, false);
eq(answerFileOptions({ ...form, installOptimizer: true }).installOptimizer, true);
eq(o.acceptLicense, false);
eq(o.privacy, "off");
eq(answerFileOptions({ ...form, computer: " DESK-01 " }).computerName, "DESK-01");
eq(answerFileOptions({ ...form, skipNetwork: false }).skipNetwork, false);
// The password is sent exactly as typed.
eq(answerFileOptions({ ...form, password: "  pw " }).password, "  pw ");
eq(answerFileOptions({ ...form, password: " " }).password, " ");
const located = answerFileOptions({ ...form, chooseLocale: true, edition: "pro", acceptLicense: true, privacy: "recommended" });
eq(located.locale?.language, "en-US");
eq(located.locale?.region, "en-GB");
eq(located.locale?.keyboard, "de-DE");
eq(located.edition, "pro");
eq(located.acceptLicense, true);
eq(located.privacy, "recommended");

const locales: LocaleChoice[] = [
  { tag: "en-US", name: "English (United States)", displayLanguage: true },
  { tag: "fr-FR", name: "French (France)", displayLanguage: true },
];
eq(pickLanguage(null, locales, ""), "en-US");
eq(pickLanguage(null, locales, "fr-FR"), "fr-FR");
eq(pickLanguage({ ...usb, languages: ["fr-fr"] }, locales, ""), "fr-FR");
eq(pickLanguage({ ...usb, languages: ["fr-fr"] }, locales, "en-US"), "en-US");
eq(pickLanguage({ ...usb, languages: ["fr-FR", "en-US"] }, locales, ""), "en-US");
eq(pickLanguage({ ...usb, languages: ["xx-XX"] }, locales, ""), "en-US");

eq(driveLine(usb), "E: ESD-USB (USB drive, FAT32, 3.0 GB free)");
eq(driveLine({ ...usb, label: "", fs: "", removable: false, free: 0 }), "E: (fixed disk, 0 B free)");

eq(answerFileNote(usb), null);
eq(answerFileNote({ ...usb, answerFile: "ours" }), "Answer file: Optimizer");
eq(answerFileNote({ ...usb, answerFile: "other" }), "Answer file: another tool");

eq(writeWarnings(usb, o).length, 0);
eq(writeWarnings({ ...usb, answerFile: "ours" }, o).length, 0);
const all = writeWarnings({ ...usb, answerFile: "other", creatorAnswerFile: true, removable: false }, o);
eq(all.length, 3);
eq(all[0].includes("replaced"), true);
eq(all[0].includes('"backup" in its name'), true);
eq(all[1].includes("Rufus"), true);
eq(all[2].includes("fixed disk"), true);

// A language that is not on the USB is only a warning, and only when we know the languages and one is chosen.
const french = { ...usb, languages: ["fr-FR", "de-DE"] };
const mismatch = writeWarnings(french, located);
eq(mismatch.length, 1);
eq(mismatch[0].startsWith("This USB holds Windows in fr-FR, de-DE, not en-US."), true);
eq(mismatch[0].includes('untick "Choose language, region and keyboard here"'), true);
eq(writeWarnings(french, o).length, 0);
eq(writeWarnings(usb, located).length, 0);
eq(writeWarnings({ ...french, languages: ["EN-us"] }, located).length, 0);

eq(firstPhaseNotes(o).length, 1);
eq(firstPhaseNotes(o)[0], "Setup always asks which disk or partition to install on. This file never chooses for you.");
const asked = firstPhaseNotes({ ...o, acceptLicense: true });
eq(asked.length, 2);
eq(asked[1].includes("newest Windows 11 setup"), true);
eq(firstPhaseNotes(located).length, 3);
eq(firstPhaseNotes(located)[1].includes("generic install key"), true);
eq(firstPhaseNotes({ ...o, locale: located.locale }).length, 2);
eq(firstPhaseNotes({ ...o, edition: "home" }).length, 3);

const other = { ...usb, id: "F:" };
eq(pickDrive([], null), null);
eq(pickDrive([], "E:"), null);
eq(pickDrive([usb], null), "E:");
eq(pickDrive([usb, other], null), null);
eq(pickDrive([usb, other], "F:"), "F:");
eq(pickDrive([usb], "F:"), "E:");
eq(pickDrive([usb, other], "G:"), null);

eq(FALLBACK_COMMANDS.length, 2);
eq(new Set(FALLBACK_COMMANDS.map((c) => c.command)).size, 2);
eq(FALLBACK_COMMANDS[1].command, "oobe\\bypassnro");

const own: OwnInstaller = { version: "0.4.3", size: 5 * 1024 * 1024 };
eq(installerLine(own).includes("(5.0 MB)"), true);
eq(installerLine(own).includes("no settings are changed"), true);
eq(installerLine(null).startsWith("Not available in this copy of Optimizer"), true);
eq(installerLine(null).includes("Reinstall Optimizer"), true);

console.log("installMedia checks passed");
