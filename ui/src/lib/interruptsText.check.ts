// Run with `node ui/src/lib/interruptsText.check.ts` (Node strips the types).
import {
  editKey,
  fieldLabel,
  interruptKindLabel,
  journalTargetName,
  matchesQuery,
  modeLabel,
  msiSettingLabel,
  parseLimit,
  priorityLabel,
  sortDevices,
  supportLabel,
  valueLabel,
} from "./interruptsText.ts";

const eq = (a: unknown, b: unknown) => {
  if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
};

function dev(over: Record<string, unknown>) {
  return {
    id: "PCI\\X",
    name: "Device",
    class: null,
    service: null,
    manufacturer: null,
    location: null,
    problemCode: null,
    modeInUse: "none",
    irqs: [],
    support: null,
    maxMessages: null,
    storageController: false,
    hints: [],
    savedOriginals: [],
    ...over,
  } as never;
}

// modeLabel
eq(modeLabel(dev({ modeInUse: "msi", irqs: [-1] })), "MSI (1 message)");
eq(modeLabel(dev({ modeInUse: "msi", irqs: [-1, -2, -3] })), "MSI (3 messages)");
eq(modeLabel(dev({ modeInUse: "lineBased", irqs: [42] })), "Line-based (IRQ 42)");
eq(modeLabel(dev({ modeInUse: "lineBased", irqs: [16, 17] })), "Line-based (IRQ 16, 17)");
eq(modeLabel(dev({ modeInUse: "none" })), "No interrupts");
eq(modeLabel(dev({ modeInUse: "unknown" })), "Unknown");

// supportLabel
eq(supportLabel({ lineBased: true, msi: true, msix: true }, 32), "Line-based, MSI, MSI-X (max 32)");
eq(supportLabel({ lineBased: true, msi: true, msix: false }, null), "Line-based, MSI");
eq(supportLabel({ lineBased: false, msi: false, msix: false }, null), "None");
eq(supportLabel(null, null), "Not reported");
eq(supportLabel(null, 8), "Not reported");

// msiSettingLabel
eq(msiSettingLabel(1), "On");
eq(msiSettingLabel(0), "Off");
eq(msiSettingLabel(null), "Not set");
eq(msiSettingLabel(7), "Value 7");

// priorityLabel
eq(priorityLabel(0), "Undefined");
eq(priorityLabel(1), "Low");
eq(priorityLabel(2), "Normal");
eq(priorityLabel(3), "High");
eq(priorityLabel(null), "Not set");
eq(priorityLabel(9), "Value 9");

// matchesQuery
eq(matchesQuery(dev({ name: "NVIDIA GeForce" }), " geforce "), true);
eq(matchesQuery(dev({ class: "Display" }), "display"), true);
eq(matchesQuery(dev({ service: "stornvme" }), "NVME"), true);
eq(matchesQuery(dev({ manufacturer: "Realtek" }), "real"), true);
eq(matchesQuery(dev({ id: "PCI\\VEN_10DE" }), "ven_10de"), true);
eq(matchesQuery(dev({}), "zzz"), false);
eq(matchesQuery(dev({}), ""), true);

// sortDevices: ties by name
const a = dev({ id: "1", name: "Alpha", class: "Net", modeInUse: "lineBased" });
const b = dev({ id: "2", name: "beta", class: "Display", modeInUse: "msi" });
const c = dev({ id: "3", name: "Gamma", class: null, modeInUse: "none" });
const d = dev({ id: "4", name: "Delta", class: "Net", modeInUse: "lineBased" });
const ids = (list: { id: string }[]) => list.map((x) => x.id).join("");
eq(ids(sortDevices([c, b, a], "name", false)), "123");
eq(ids(sortDevices([c, b, a], "name", true)), "321");
eq(ids(sortDevices([a, b, c], "mode", false)), "213");
eq(ids(sortDevices([a, b, c], "mode", true)), "312");
eq(ids(sortDevices([d, a], "mode", false)), "14");
eq(ids(sortDevices([a, b, c, d], "class", false)), "3214");

// fieldLabel / valueLabel
eq(fieldLabel("msiSupported"), "MSI mode");
eq(fieldLabel("messageNumberLimit"), "Message limit");
eq(fieldLabel("devicePriority"), "Priority");
eq(valueLabel("msiSupported", null), "Not set (Windows default)");
eq(valueLabel("msiSupported", 1), "On (1)");
eq(valueLabel("msiSupported", 0), "Off (0)");
eq(valueLabel("devicePriority", 3), "High");
eq(valueLabel("devicePriority", 0), "Undefined");
eq(valueLabel("messageNumberLimit", 16), "16");

// editKey
eq(editKey("PCI\\A", "msiSupported"), "PCI\\A\nmsiSupported");

// parseLimit
eq(parseLimit(""), null);
eq(parseLimit("  "), null);
eq(parseLimit("1"), 1);
eq(parseLimit(" 2048 "), 2048);
eq(parseLimit("0"), "invalid");
eq(parseLimit("2049"), "invalid");
eq(parseLimit("1.5"), "invalid");
eq(parseLimit("-3"), "invalid");
eq(parseLimit("abc"), "invalid");

// history helpers
eq(interruptKindLabel("interrupts.set"), "Changed");
eq(interruptKindLabel("interrupts.undo"), "Undid");
eq(interruptKindLabel("interrupts.restore_point"), "Restore point");
eq(journalTargetName('{"name":"GPU"}', "PCI\\X"), "GPU");
eq(journalTargetName("not json", "PCI\\X"), "PCI\\X");
eq(journalTargetName('{"sequence":3}', "restore point"), "restore point");
