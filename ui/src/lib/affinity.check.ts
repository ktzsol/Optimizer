// Run with `node ui/src/lib/affinity.check.ts` (Node strips the types).
import {
  coreKind,
  cpusToMask,
  currentAffinity,
  describeMask,
  findDevice,
  groupTitle,
  hasAll,
  maskToCpus,
  toggleCpus,
} from "./affinity.ts";
import { cpuList } from "./interruptsText.ts";

const eq = (a: unknown, b: unknown) => {
  if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`expected ${JSON.stringify(b)}, got ${JSON.stringify(a)}`);
};

const MB = 1024 * 1024;
const x3d: any = {
  logicalCount: 32,
  groupCount: 1,
  activeMask: 2 ** 32 - 1,
  supported: true,
  l3Groups: [
    { mask: 0xffff, sizeBytes: 96 * MB, vCache: true },
    { mask: 0xffff0000, sizeBytes: 32 * MB, vCache: false },
  ],
  cores: [
    { mask: 3, efficiencyClass: 0 },
    { mask: 0xc, efficiencyClass: 0 },
  ],
};
const single: any = { ...x3d, l3Groups: [{ mask: 0xffff, sizeBytes: 32 * MB, vCache: false }] };
const hybrid: any = { ...x3d, cores: [{ mask: 3, efficiencyClass: 1 }, { mask: 4, efficiencyClass: 0 }] };

// Round trips across the 32-bit boundary.
for (const cpus of [[0], [31], [32], [47], [0, 31, 32, 47], [52]]) {
  eq(maskToCpus(cpusToMask(cpus)), cpus);
}
eq(cpusToMask([31]), 2147483648);
eq(cpusToMask([32]), 4294967296);
eq(cpusToMask([47]), 2 ** 47);
eq(maskToCpus(2 ** 48 - 1).length, 48);

// toggle
eq(toggleCpus(0, [31, 32]), 2 ** 31 + 2 ** 32);
eq(toggleCpus(2 ** 31 + 2 ** 32, [31, 32]), 0);
eq(toggleCpus(2 ** 31, [31, 32]), 2 ** 31 + 2 ** 32);
eq(toggleCpus(2 ** 47 + 1, [47]), 1);

// hasAll
eq(hasAll(2 ** 48 - 1, 2 ** 47), true);
eq(hasAll(2 ** 31, 2 ** 31 + 1), false);
eq(hasAll(5, 0), true);

// cpuList over wide masks
eq(cpuList(2 ** 48 - 1), "0-47");
eq(cpuList(2 ** 31 + 2 ** 32 + 2 ** 47), "31-32, 47");

// titles
eq(groupTitle(x3d, 0), "CCD 1 · 96 MB L3 · 3D V-Cache");
eq(groupTitle(x3d, 1), "CCD 2 · 32 MB L3");
eq(groupTitle(single, 0), "All cores · 32 MB L3");
const noSize: any = { l3Groups: [{ sizeBytes: 0, vCache: false }, { sizeBytes: 0, vCache: false }] };
eq(groupTitle(noSize, 0), "CCD 1");
eq(groupTitle({ l3Groups: [{ sizeBytes: 0, vCache: true }, { sizeBytes: 0, vCache: false }] } as any, 0), "CCD 1 · 3D V-Cache");
eq(groupTitle({ l3Groups: [{ sizeBytes: 0, vCache: false }] } as any, 0), "All cores");

// core kinds
eq(coreKind(x3d, x3d.cores[0]), null);
eq(coreKind(hybrid, hybrid.cores[0]), "P");
eq(coreKind(hybrid, hybrid.cores[1]), "E");

// current affinity
const dev = (policy: number | null, mask: number | null, id = "PCI\\VEN_1022&DEV_43EE\\4&1") =>
  ({ id, settings: { devicePolicy: policy, assignmentSetOverride: mask } }) as any;
eq(currentAffinity(dev(null, null)), { kind: "default" });
eq(currentAffinity(dev(4, 2 ** 32)), { kind: "mask", mask: 2 ** 32 });
eq(currentAffinity(dev(5, null)), { kind: "otherPolicy", policy: 5 });
eq(currentAffinity(dev(4, 2 ** 60)), { kind: "largeMask" });

// describeMask
eq(describeMask(x3d, 0xffff), "CPUs 0–15 (CCD 1, V-Cache)");
eq(describeMask(x3d, 0xffff0000), "CPUs 16–31 (CCD 2)");
eq(describeMask(x3d, 12), "CPUs 2-3");
eq(describeMask(single, 0xffff), "CPUs 0-15");

// findDevice
const list = [dev(null, null, "PCI\\VEN_1022&DEV_43EE\\4&1")];
eq(findDevice(list, "pci\\ven_1022&dev_43ee\\4&1")?.id, "PCI\\VEN_1022&DEV_43EE\\4&1");
eq(findDevice(list, "PCI\\other"), undefined);

console.log("affinity checks passed");
