import type { InterruptField, InterruptSupport, PciDevice } from "../bindings";

export type SortKey = "name" | "class" | "mode";

/** How the device signals interrupts right now, e.g. "MSI (3 messages)". */
export function modeLabel(device: PciDevice): string {
  switch (device.modeInUse) {
    case "msi":
      return device.irqs.length === 1 ? "MSI (1 message)" : `MSI (${device.irqs.length} messages)`;
    case "lineBased":
      return `Line-based (IRQ ${device.irqs.join(", ")})`;
    case "none":
      return "No interrupts";
    default:
      return "Unknown";
  }
}

/** What the device says it can use, e.g. "Line-based, MSI, MSI-X (max 32)". */
export function supportLabel(support: InterruptSupport | null, max: number | null): string {
  if (support === null) return "Not reported";
  const parts: string[] = [];
  if (support.lineBased) parts.push("Line-based");
  if (support.msi) parts.push("MSI");
  if (support.msix) parts.push("MSI-X");
  const base = parts.length === 0 ? "None" : parts.join(", ");
  return max === null ? base : `${base} (max ${max})`;
}

/** The MSISupported registry value in words. */
export function msiSettingLabel(value: number | null): string {
  if (value === null) return "Not set";
  if (value === 1) return "On";
  if (value === 0) return "Off";
  return `Value ${value}`;
}

/** The DevicePriority registry value in words. */
export function priorityLabel(value: number | null): string {
  if (value === null) return "Not set";
  const names = ["Undefined", "Low", "Normal", "High"];
  return names[value] ?? `Value ${value}`;
}

/** Case-insensitive match on name, class, service, manufacturer and id. An empty query matches all. */
export function matchesQuery(device: PciDevice, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (q === "") return true;
  return [device.name, device.class, device.service, device.manufacturer, device.id].some((v) =>
    (v ?? "").toLowerCase().includes(q),
  );
}

function byName(a: PciDevice, b: PciDevice): number {
  return a.name.toLowerCase().localeCompare(b.name.toLowerCase());
}

const MODE_ORDER: Record<string, number> = { msi: 0, lineBased: 1, none: 2, unknown: 3 };

/** Returns a sorted copy; ties fall back to the name, then the id. */
export function sortDevices(devices: PciDevice[], key: SortKey, desc: boolean): PciDevice[] {
  const primary = (a: PciDevice, b: PciDevice): number => {
    let cmp = 0;
    if (key === "name") cmp = byName(a, b);
    else if (key === "class") cmp = (a.class ?? "").toLowerCase().localeCompare((b.class ?? "").toLowerCase());
    else cmp = (MODE_ORDER[a.modeInUse] ?? 9) - (MODE_ORDER[b.modeInUse] ?? 9);
    return desc ? -cmp : cmp;
  };
  return [...devices].sort((a, b) => primary(a, b) || byName(a, b) || a.id.localeCompare(b.id));
}

/** Short name of an editable setting. */
export function fieldLabel(field: InterruptField): string {
  switch (field) {
    case "msiSupported":
      return "MSI mode";
    case "messageNumberLimit":
      return "Message limit";
    case "affinity":
      return "CPU affinity";
    default:
      return "Priority";
  }
}

/** CPU indexes set in a mask, as ranges ("0-7, 16"); masks stay below 2^53, so the number is exact. */
export function cpuList(mask: number): string {
  const bits = BigInt(mask);
  const parts: string[] = [];
  let start = -1;
  for (let i = 0; i <= 64; i++) {
    const on = i < 64 && ((bits >> BigInt(i)) & 1n) === 1n;
    if (on && start < 0) start = i;
    if (!on && start >= 0) {
      parts.push(start === i - 1 ? `${start}` : `${start}-${i - 1}`);
      start = -1;
    }
  }
  return parts.join(", ");
}

/** A planned or current value in words; null means the value is not set. */
export function valueLabel(field: InterruptField, value: number | null): string {
  if (value === null) return "Not set (Windows default)";
  if (field === "msiSupported") {
    if (value === 1) return "On (1)";
    if (value === 0) return "Off (0)";
    return `Value ${value}`;
  }
  if (field === "devicePriority") return priorityLabel(value);
  if (field === "affinity") return `CPUs ${cpuList(value)} (mask 0x${value.toString(16)})`;
  return String(value);
}

/** Key of one pending edit: a device id never contains a newline. */
export function editKey(id: string, field: InterruptField): string {
  return `${id}\n${field}`;
}

/** Parses the message limit box: empty means remove the value; otherwise an integer from 1 to 2048. */
export function parseLimit(text: string): number | null | "invalid" {
  const t = text.trim();
  if (t === "") return null;
  if (!/^\d+$/.test(t)) return "invalid";
  const n = Number(t);
  return n >= 1 && n <= 2048 ? n : "invalid";
}

/** Journal kinds written by the interrupt service. */
export function interruptKindLabel(kind: string): string {
  switch (kind) {
    case "interrupts.set":
      return "Changed";
    case "interrupts.undo":
      return "Undid";
    case "interrupts.restore_point":
      return "Restore point";
    default:
      return kind;
  }
}

/** Device name from a journal detail JSON, else the fallback (the target id). */
export function journalTargetName(detail: string, fallback: string): string {
  try {
    const parsed: unknown = JSON.parse(detail);
    if (typeof parsed === "object" && parsed !== null && "name" in parsed) {
      const name = (parsed as { name: unknown }).name;
      if (typeof name === "string" && name !== "") return name;
    }
  } catch {
    // Not JSON: use the fallback.
  }
  return fallback;
}
