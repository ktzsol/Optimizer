import type { CpuCore, CpuTopology, PciDevice } from "../bindings";
import { cpuList } from "./interruptsText.ts";

// JS bitwise operators are 32-bit signed, but masks use bits up to 52: all math goes through BigInt.

export function maskToCpus(mask: number): number[] {
  const bits = BigInt(mask);
  const out: number[] = [];
  for (let i = 0; i < 64; i++) {
    if (((bits >> BigInt(i)) & 1n) === 1n) out.push(i);
  }
  return out;
}

export function cpusToMask(cpus: number[]): number {
  let bits = 0n;
  for (const c of cpus) bits |= 1n << BigInt(c);
  return Number(bits);
}

export function hasAll(mask: number, sub: number): boolean {
  const s = BigInt(sub);
  return (BigInt(mask) & s) === s;
}

/** If every given CPU is set, clears them; otherwise sets them all. */
export function toggleCpus(mask: number, cpus: number[]): number {
  const sub = BigInt(cpusToMask(cpus));
  const bits = BigInt(mask);
  return Number((bits & sub) === sub ? bits & ~sub : bits | sub);
}

export function groupTitle(t: CpuTopology, i: number): string {
  const g = t.l3Groups[i];
  const mb = g && g.sizeBytes > 0 ? `${Math.round(g.sizeBytes / (1024 * 1024))} MB L3` : "";
  if (t.l3Groups.length <= 1) return mb ? `All cores · ${mb}` : "All cores";
  return [`CCD ${i + 1}`, mb, g?.vCache ? "3D V-Cache" : ""].filter(Boolean).join(" · ");
}

export function coreKind(t: CpuTopology, core: CpuCore): "P" | "E" | null {
  const classes = t.cores.map((c) => c.efficiencyClass);
  const max = Math.max(...classes);
  if (classes.every((c) => c === max)) return null;
  return core.efficiencyClass === max ? "P" : "E";
}

export function currentAffinity(
  device: PciDevice,
):
  | { kind: "default" }
  | { kind: "mask"; mask: number }
  | { kind: "largeMask" }
  | { kind: "otherPolicy"; policy: number } {
  const { devicePolicy, assignmentSetOverride } = device.settings;
  if (devicePolicy === null || devicePolicy === undefined) return { kind: "default" };
  if (devicePolicy === 4 && assignmentSetOverride !== null && assignmentSetOverride !== undefined) {
    if (!Number.isSafeInteger(assignmentSetOverride)) return { kind: "largeMask" };
    return { kind: "mask", mask: assignmentSetOverride };
  }
  if (devicePolicy === 0) return { kind: "default" };
  return { kind: "otherPolicy", policy: devicePolicy };
}

export function describeMask(t: CpuTopology, mask: number): string {
  const i = t.l3Groups.findIndex((g) => g.mask === mask);
  if (i >= 0 && t.l3Groups.length > 1) {
    const g = t.l3Groups[i];
    return `CPUs ${cpuList(mask).replace(/-/g, "–")} (CCD ${i + 1}${g.vCache ? ", V-Cache" : ""})`;
  }
  return `CPUs ${cpuList(mask)}`;
}

export function findDevice(devices: PciDevice[], controllerId: string): PciDevice | undefined {
  const id = controllerId.toLowerCase();
  return devices.find((d) => d.id.toLowerCase() === id);
}
