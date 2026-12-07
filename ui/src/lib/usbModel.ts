import type {
  UsbAttachment,
  UsbController,
  UsbDevice,
  UsbDeviceDetails,
  UsbEndpoint,
  UsbPort,
  UsbPortStatus,
  UsbSpeed,
  UsbTopology,
} from "../bindings";

export type ConnectorState = "empty" | "inUse" | "busy" | "problem"; // busy = enumerating|reset

export interface PortRef {
  hubId: string;
  port: number;
}

export interface ConnectorNode {
  id: string;
  label: string;
  ports: UsbPort[];
  supportsUsb3: boolean;
  typeC: boolean;
  internal: boolean;
  state: ConnectorState;
  statusText: string | null;
  device: UsbDevice | null;
  /** Hub + port number of the port that holds `device`. */
  deviceAt: PortRef | null;
  children: ConnectorNode[];
  belowCapability: boolean;
}

export interface ControllerNode {
  controller: UsbController;
  connectors: ConnectorNode[];
  inUse: number;
  total: number;
}

const MAX_DEPTH = 8;

const PROBLEM_STATUS: Partial<Record<UsbPortStatus, string>> = {
  failedEnumeration: "Device failed to enumerate",
  generalFailure: "Port failure",
  overcurrent: "Overcurrent",
  notEnoughPower: "Not enough power",
  notEnoughBandwidth: "Not enough bandwidth",
  hubNestedTooDeeply: "Hub nested too deeply",
  inLegacyHub: "Behind a legacy hub",
  unknown: "Unknown status",
};

const BUSY_STATUS: Partial<Record<UsbPortStatus, string>> = {
  enumerating: "Enumerating",
  reset: "Resetting",
};

function connectorState(ports: UsbPort[]): { state: ConnectorState; statusText: string | null } {
  for (const p of ports) {
    const text = PROBLEM_STATUS[p.status];
    if (text) return { state: "problem", statusText: text };
  }
  for (const p of ports) {
    if (p.device && p.device.problemCode != null) {
      return { state: "problem", statusText: `Device error code ${p.device.problemCode}` };
    }
  }
  for (const p of ports) {
    const text = BUSY_STATUS[p.status];
    if (text) return { state: "busy", statusText: text };
  }
  if (ports.some((p) => p.status === "connected" || p.device)) return { state: "inUse", statusText: null };
  return { state: "empty", statusText: null };
}

function buildConnectors(
  hubIds: string[],
  hubs: Map<string, UsbTopology["hubs"][number]>,
  visited: Set<string>,
  depth: number,
): ConnectorNode[] {
  const groups = new Map<string, { port: UsbPort; hubId: string }[]>();
  for (const hubId of hubIds) {
    const hub = hubs.get(hubId);
    if (!hub) continue;
    for (const port of hub.ports) {
      const entry = { port, hubId };
      const g = groups.get(port.connectorId);
      if (g) g.push(entry);
      else groups.set(port.connectorId, [entry]);
    }
  }

  const nodes: ConnectorNode[] = [];
  for (const [id, raw] of groups) {
    const entries = [...raw].sort(
      (a, b) => Number(a.port.supportsUsb3) - Number(b.port.supportsUsb3) || a.port.number - b.port.number,
    );
    const ports = entries.map((e) => e.port);
    const numbers = [...new Set(ports.map((p) => p.number))].sort((a, b) => a - b);
    const occupiedEntry =
      entries.find((e) => e.port.device && e.port.status !== "noDevice") ?? entries.find((e) => e.port.device) ?? null;
    const occupied = occupiedEntry?.port ?? null;
    const device = occupied?.device ?? null;
    const { state, statusText } = connectorState(ports);

    let children: ConnectorNode[] = [];
    if (depth + 1 < MAX_DEPTH) {
      const down: string[] = [];
      for (const p of ports) {
        const h = p.device?.isHub ? p.device.hubId : null;
        if (h && !visited.has(h) && !down.includes(h)) down.push(h);
      }
      if (down.length > 0) {
        const nextVisited = new Set(visited);
        for (const h of down) nextVisited.add(h);
        children = buildConnectors(down, hubs, nextVisited, depth + 1);
      }
    }

    const supportsUsb3 = ports.some((p) => p.supportsUsb3);
    nodes.push({
      id,
      label: `Port ${numbers.join(" / ")}`,
      ports,
      supportsUsb3,
      typeC: ports.some((p) => p.typeC),
      internal: ports.every((p) => !p.userConnectable),
      state,
      statusText,
      device,
      deviceAt: occupiedEntry ? { hubId: occupiedEntry.hubId, port: occupiedEntry.port.number } : null,
      children,
      belowCapability:
        supportsUsb3 &&
        device != null &&
        !device.isHub &&
        (device.speed === "low" || device.speed === "full" || device.speed === "high"),
    });
  }

  const minPort = (n: ConnectorNode) => Math.min(...n.ports.map((p) => p.number));
  return nodes.sort((a, b) => minPort(a) - minPort(b));
}

const ATTACH_ORDER: Record<UsbAttachment, number> = { cpu: 0, chipset: 1, addOn: 2, virtual: 3, unknown: 4 };

export function attachmentLabel(a: UsbAttachment): string {
  switch (a) {
    case "cpu":
      return "CPU direct";
    case "chipset":
      return "Chipset";
    case "addOn":
      return "Add-on controller";
    case "virtual":
      return "Virtual";
    default:
      return "Unclassified";
  }
}

export function buildTree(t: UsbTopology): ControllerNode[] {
  const hubs = new Map(t.hubs.map((h) => [h.id, h] as const));
  const ordered = [...t.controllers].sort(
    (a, b) => ATTACH_ORDER[a.attachment] - ATTACH_ORDER[b.attachment] || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0),
  );
  return ordered.map((controller) => {
    const connectors =
      controller.rootHubId && hubs.has(controller.rootHubId)
        ? buildConnectors([controller.rootHubId], hubs, new Set([controller.rootHubId]), 0)
        : [];
    const real = connectors.filter((c) => !c.internal);
    return {
      controller,
      connectors,
      inUse: real.filter((c) => c.state !== "empty").length,
      total: real.length,
    };
  });
}

export function speedLabel(s: UsbSpeed): string {
  switch (s) {
    case "low":
      return "1.5 Mbps";
    case "full":
      return "12 Mbps";
    case "high":
      return "480 Mbps";
    case "super":
      return "5 Gbps";
    case "superPlus":
      return "10 Gbps+";
    default:
      return "Unknown speed";
  }
}

export function maxSpeedLabel(c: ConnectorNode): string {
  return c.supportsUsb3 ? "USB 3" : "USB 2";
}

export function vidPid(d: UsbDevice): string {
  const h = (n: number) => n.toString(16).toUpperCase().padStart(4, "0");
  return `${h(d.vendorId)}:${h(d.productId)}`;
}

export function pollRateLabel(us: number): string {
  const hz = Number((1e6 / us).toFixed(1));
  const ms = Number((us / 1000).toFixed(3));
  return `${hz} Hz (${ms} ms)`;
}

export function powerLabel(d: UsbDeviceDetails): string | null {
  if (d.maxPowerMa == null) return null;
  if (d.selfPowered) return d.maxPowerMa > 0 ? `Self-powered, up to ${d.maxPowerMa} mA from USB` : "Self-powered";
  return `${d.maxPowerMa} mA (bus-powered)`;
}

export function speedHint(device: UsbDevice, d: UsbDeviceDetails, portSupportsUsb3: boolean): string | null {
  if (device.isHub || device.speed === "unknown") return null;
  if (d.superspeedPlusCapable && device.speed === "super") {
    return "The device supports 10 Gbps or more but is running at 5 Gbps. Check the port and cable.";
  }
  if ((d.superspeedCapable || d.superspeedPlusCapable) && ["low", "full", "high"].includes(device.speed)) {
    return portSupportsUsb3
      ? "The device supports USB 3 but is connected at USB 2 speed. Try another cable."
      : "The device supports USB 3 but this port is USB 2 only. Plug it into a USB 3 port.";
  }
  return null;
}

export function usbVersionLabel(v: string): string {
  return `USB ${v}`;
}

const hex2 = (n: number) => n.toString(16).toUpperCase().padStart(2, "0");

export function interfaceClassLabel(cls: number, sub: number, proto: number): string {
  switch (cls) {
    case 0x01:
      return sub === 1 ? "Audio control" : sub === 2 ? "Audio streaming" : sub === 3 ? "MIDI streaming" : "Audio";
    case 0x02:
      return "CDC control";
    case 0x03:
      return proto === 1 ? "HID boot keyboard" : proto === 2 ? "HID boot mouse" : "HID";
    case 0x05:
      return "Physical";
    case 0x06:
      return "Image";
    case 0x07:
      return "Printer";
    case 0x08:
      return "Mass storage";
    case 0x09:
      return "Hub";
    case 0x0a:
      return "CDC data";
    case 0x0b:
      return "Smart card";
    case 0x0d:
      return "Content security";
    case 0x0e:
      return sub === 1 ? "Video control" : sub === 2 ? "Video streaming" : "Video";
    case 0x0f:
      return "Personal healthcare";
    case 0x10:
      return "Audio/Video";
    case 0x11:
      return "Billboard";
    case 0x12:
      return "USB-C bridge";
    case 0xdc:
      return "Diagnostic";
    case 0xe0:
      return sub === 1 && proto === 1 ? "Bluetooth" : "Wireless controller";
    case 0xef:
      return "Miscellaneous";
    case 0xfe:
      return sub === 1 ? "DFU" : "Application specific";
    case 0xff:
      return "Vendor specific";
    default:
      return `Class 0x${hex2(cls)}`;
  }
}

export function classTriple(cls: number, sub: number, proto: number): string {
  return `${hex2(cls)}/${hex2(sub)}/${hex2(proto)}`;
}

export function intervalText(us: number): string {
  if (us < 1000) return `${us} µs`;
  return `${Number((us / 1000).toFixed(3))} ms`;
}

export function endpointLine(ep: UsbEndpoint): string {
  const parts: string[] = [];
  parts.push(`0x${hex2(ep.address)} ${ep.address & 0x80 ? "IN" : "OUT"}`);

  const transfer = ep.attributes & 3;
  const names = ["Control", "Isochronous", "Bulk", "Interrupt"];
  let t = names[transfer];
  if (transfer === 1) {
    const sync = ["", "async", "adaptive", "sync"][(ep.attributes >> 2) & 3];
    const usage = ["", "feedback", "implicit feedback", ""][(ep.attributes >> 4) & 3];
    t = [t, sync, usage].filter(Boolean).join(" ");
  }
  parts.push(t);

  let pkt = `${ep.packetBytes} B`;
  if (ep.packetBytes !== (ep.maxPacketRaw & 0x7ff)) {
    pkt += ` (wMaxPacketSize 0x${ep.maxPacketRaw.toString(16).toUpperCase().padStart(4, "0")})`;
  }
  parts.push(pkt);
  if (ep.ssMaxBurst != null && ep.ssMaxBurst > 0) parts.push(`burst ${ep.ssMaxBurst + 1}`);

  if (ep.intervalUs != null) {
    let iv = `bInterval ${ep.bInterval} → ${intervalText(ep.intervalUs)}`;
    if (transfer === 3 && ep.address & 0x80) iv += ` (${Number((1e6 / ep.intervalUs).toFixed(1))} Hz)`;
    parts.push(iv);
  }

  const alts = ep.altSettings;
  if (alts.length > 1 || (alts[0] ?? 0) !== 0) {
    const list = alts.join(",");
    let a = ep.open && ep.altSetting != null ? `alt ${ep.altSetting} of ${list}` : `alts ${list}`;
    if (ep.packetBytesMin !== ep.packetBytesMax) a += ` (${ep.packetBytesMin}–${ep.packetBytesMax} B)`;
    parts.push(a);
  }
  return parts.join(" · ");
}

export interface EndpointGroup {
  interface: number;
  class: number;
  subclass: number;
  protocol: number;
  endpoints: UsbEndpoint[];
}

export function groupEndpoints(eps: UsbEndpoint[]): EndpointGroup[] {
  const groups: EndpointGroup[] = [];
  for (const ep of eps) {
    let g = groups.find((x) => x.interface === ep.interface);
    if (!g) {
      g = { interface: ep.interface, class: ep.class, subclass: ep.subclass, protocol: ep.protocol, endpoints: [] };
      groups.push(g);
    }
    g.endpoints.push(ep);
  }
  return groups;
}

export function endpointsSummary(eps: UsbEndpoint[]): string {
  return `${eps.length} ${eps.length === 1 ? "endpoint" : "endpoints"}`;
}

export interface ConnectorHit {
  node: ConnectorNode;
  path: string[];
  controller: UsbController;
}

export function findConnector(nodes: ControllerNode[], id: string): ConnectorHit | null {
  const walk = (list: ConnectorNode[], path: string[]): { node: ConnectorNode; path: string[] } | null => {
    for (const n of list) {
      const here = [...path, n.label];
      if (n.id === id) return { node: n, path: here };
      const hit = walk(n.children, here);
      if (hit) return hit;
    }
    return null;
  };
  for (const c of nodes) {
    const hit = walk(c.connectors, [c.controller.name]);
    if (hit) return { ...hit, controller: c.controller };
  }
  return null;
}

export function snapshotKey(t: UsbTopology): string {
  return JSON.stringify(t);
}
