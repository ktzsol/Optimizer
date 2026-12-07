// Run with `node ui/src/lib/usbModel.check.ts` (Node strips the types).
import {
  attachmentLabel,
  buildTree,
  classTriple,
  endpointLine,
  endpointsSummary,
  findConnector,
  groupEndpoints,
  interfaceClassLabel,
  intervalText,
  maxSpeedLabel,
  pollRateLabel,
  powerLabel,
  snapshotKey,
  speedHint,
  speedLabel,
  usbVersionLabel,
  vidPid,
} from "./usbModel.ts";

const eq = (a: unknown, b: unknown) => {
  if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
};

const dev = (over: Record<string, unknown> = {}) => ({
  name: "Device",
  manufacturer: null,
  vendorId: 0x46d,
  productId: 0xc52b,
  speed: "high",
  isHub: false,
  hubId: null,
  instanceId: null,
  service: null,
  problemCode: null,
  powerState: null,
  functions: [],
  ...over,
});

const port = (number: number, connectorId: string, over: Record<string, unknown> = {}) => ({
  number,
  connectorId,
  status: "noDevice",
  supportsUsb2: true,
  supportsUsb3: false,
  userConnectable: true,
  typeC: false,
  debugCapable: false,
  companion: null,
  device: null,
  ...over,
});

const ctrl = (rootHubId: string | null, over: Record<string, unknown> = {}) => ({
  id: "c1",
  name: "Host",
  location: null,
  rootHubId,
  error: null,
  attachment: "unknown",
  attachmentNote: null,
  pciId: null,
  ...over,
});
const topo = (rootHubId: string | null, hubs: any[]) => ({
  controllers: [ctrl(rootHubId)],
  hubs: hubs.map((h) => ({ controllerId: "c1", isRoot: false, ...h })),
  warnings: [] as string[],
});

// Same-hub companion pair merges; single port; usb2 half first.
{
  const t = topo("r", [
    {
      id: "r",
      isRoot: true,
      ports: [
        port(15, "k3", { supportsUsb2: false, supportsUsb3: true }),
        port(3, "k3"),
        port(4, "k4"),
      ],
    },
  ]);
  const [c] = buildTree(t as any);
  eq(c.connectors.length, 2);
  eq(c.connectors[0].label, "Port 3 / 15");
  eq(c.connectors[0].ports[0].number, 3);
  eq(c.connectors[0].supportsUsb3, true);
  eq(maxSpeedLabel(c.connectors[0]), "USB 3");
  eq(c.connectors[1].label, "Port 4");
  eq(maxSpeedLabel(c.connectors[1]), "USB 2");
  eq(c.connectors[1].state, "empty");
  eq(c.connectors[1].deviceAt, null);
}

// deviceAt: single hub, cross-hub companion pair, empty port.
{
  const t = topo("r", [
    { id: "r", isRoot: true, ports: [port(7, "a", { status: "connected", device: dev() }), port(8, "b")] },
  ]);
  const [c] = buildTree(t as any);
  eq(JSON.stringify(c.connectors[0].deviceAt), JSON.stringify({ hubId: "r", port: 7 }));
  eq(c.connectors[1].deviceAt, null);
}

// Internal flag and counts exclude internal.
{
  const t = topo("r", [
    {
      id: "r",
      isRoot: true,
      ports: [
        port(1, "a", { status: "connected", device: dev() }),
        port(2, "b"),
        port(3, "c", { userConnectable: false, status: "connected", device: dev() }),
      ],
    },
  ]);
  const [c] = buildTree(t as any);
  eq(c.connectors[2].internal, true);
  eq(c.connectors[0].internal, false);
  eq(c.total, 2);
  eq(c.inUse, 1);
}

// State precedence and statusText.
{
  const t = topo("r", [
    {
      id: "r",
      isRoot: true,
      ports: [
        port(1, "a", { status: "notEnoughPower" }),
        port(2, "b", { status: "enumerating" }),
        port(3, "c", { status: "connected", device: dev() }),
        port(4, "d", { status: "noDevice" }),
        port(5, "e", { status: "connected", device: dev({ problemCode: 10 }) }),
        port(6, "f", { status: "reset" }),
      ],
    },
  ]);
  const [c] = buildTree(t as any);
  const s = c.connectors.map((n) => n.state);
  eq(s.join(","), "problem,busy,inUse,empty,problem,busy");
  eq(c.connectors[0].statusText, "Not enough power");
  eq(c.connectors[2].statusText, null);
  eq(c.connectors[3].statusText, null);
}

// belowCapability.
{
  const t = topo("r", [
    {
      id: "r",
      isRoot: true,
      ports: [
        port(1, "a", { supportsUsb3: true, status: "connected", device: dev({ speed: "high" }) }),
        port(2, "b", { supportsUsb3: true, status: "connected", device: dev({ speed: "super" }) }),
        port(3, "c", { supportsUsb3: false, status: "connected", device: dev({ speed: "high" }) }),
        port(4, "d", { supportsUsb3: true, status: "connected", device: dev({ speed: "high", isHub: true }) }),
      ],
    },
  ]);
  const [c] = buildTree(t as any);
  eq(c.connectors[0].belowCapability, true);
  eq(c.connectors[1].belowCapability, false);
  eq(c.connectors[2].belowCapability, false);
  eq(c.connectors[3].belowCapability, false);
}

// External USB3 hub = two hub entries merged into one children list.
{
  const t = topo("r", [
    {
      id: "r",
      isRoot: true,
      ports: [
        port(1, "k1", { status: "connected", device: dev({ name: "Hub2", isHub: true, hubId: "h2" }) }),
        port(11, "k1", {
          supportsUsb2: false,
          supportsUsb3: true,
          status: "connected",
          device: dev({ name: "Hub3", isHub: true, hubId: "h3", speed: "super" }),
        }),
      ],
    },
    { id: "h2", ports: [port(1, "x1", { status: "connected", device: dev({ name: "Mouse" }) }), port(2, "x2")] },
    {
      id: "h3",
      ports: [
        port(3, "x1", { supportsUsb2: false, supportsUsb3: true }),
        port(4, "x2", { supportsUsb2: false, supportsUsb3: true, status: "connected", device: dev({ name: "Disk", speed: "super" }) }),
      ],
    },
  ]);
  const [c] = buildTree(t as any);
  eq(c.connectors.length, 1);
  const hub = c.connectors[0];
  eq(hub.children.length, 2);
  eq(hub.children[0].label, "Port 1 / 3");
  eq(hub.children[0].device?.name, "Mouse");
  eq(hub.children[1].device?.name, "Disk");
  const f = findConnector([c], "x2");
  eq(f?.path.join(" > "), "Host > Port 1 / 11 > Port 2 / 4");
  eq(findConnector([c], "nope"), null);
  // Companion pair across hubs: deviceAt uses the hub of the occupied port.
  eq(JSON.stringify(hub.children[0].deviceAt), JSON.stringify({ hubId: "h2", port: 1 }));
  eq(JSON.stringify(hub.children[1].deviceAt), JSON.stringify({ hubId: "h3", port: 4 }));
}

// Dangling ids and null root do not throw.
{
  const [a] = buildTree(topo(null, []) as any);
  eq(a.connectors.length, 0);
  eq(a.total, 0);
  const [b] = buildTree(topo("missing", []) as any);
  eq(b.connectors.length, 0);
  const t = topo("r", [
    { id: "r", isRoot: true, ports: [port(1, "a", { status: "connected", device: dev({ isHub: true, hubId: "ghost" }) })] },
  ]);
  const [d] = buildTree(t as any);
  eq(d.connectors[0].children.length, 0);
}

// Cycle guard.
{
  const t = topo("r", [
    { id: "r", isRoot: true, ports: [port(1, "a", { status: "connected", device: dev({ isHub: true, hubId: "h" }) })] },
    { id: "h", ports: [port(1, "b", { status: "connected", device: dev({ isHub: true, hubId: "r" }) })] },
  ]);
  const [c] = buildTree(t as any);
  eq(c.connectors[0].children.length, 1);
  eq(c.connectors[0].children[0].children.length, 0);
}

// Attachment labels, controller ordering, findConnector returns the controller.
{
  eq(attachmentLabel("cpu"), "CPU direct");
  eq(attachmentLabel("chipset"), "Chipset");
  eq(attachmentLabel("addOn"), "Add-on controller");
  eq(attachmentLabel("virtual"), "Virtual");
  eq(attachmentLabel("unknown"), "Unclassified");
  const t = {
    controllers: [
      ctrl("r5", { id: "e", attachment: "unknown" }),
      ctrl("r4", { id: "d", attachment: "virtual" }),
      ctrl("r3", { id: "c", attachment: "addOn" }),
      ctrl("r2b", { id: "b2", attachment: "chipset" }),
      ctrl("r2", { id: "b1", attachment: "chipset" }),
      ctrl("r1", { id: "a", attachment: "cpu", name: "Cpu ctl" }),
    ],
    hubs: [
      { id: "r1", controllerId: "a", isRoot: true, ports: [port(1, "z1")] },
    ],
    warnings: [] as string[],
  };
  const nodes = buildTree(t as any);
  eq(nodes.map((n) => n.controller.id).join(","), "a,b1,b2,c,d,e");
  const f = findConnector(nodes, "z1");
  eq(f?.controller.id, "a");
  eq(f?.controller.name, "Cpu ctl");
}

// Formatting.
eq(speedLabel("low"), "1.5 Mbps");
eq(speedLabel("full"), "12 Mbps");
eq(speedLabel("high"), "480 Mbps");
eq(speedLabel("super"), "5 Gbps");
eq(speedLabel("superPlus"), "10 Gbps+");
eq(speedLabel("unknown"), "Unknown speed");
eq(vidPid(dev({ vendorId: 0x46d, productId: 0xc52b }) as any), "046D:C52B");
eq(vidPid(dev({ vendorId: 1, productId: 0xa }) as any), "0001:000A");

// Details helpers.
{
  eq(pollRateLabel(1000), "1000 Hz (1 ms)");
  eq(pollRateLabel(125), "8000 Hz (0.125 ms)");
  eq(pollRateLabel(8000), "125 Hz (8 ms)");
  eq(pollRateLabel(250), "4000 Hz (0.25 ms)");
  eq(pollRateLabel(16000), "62.5 Hz (16 ms)");
  eq(usbVersionLabel("2.0"), "USB 2.0");
  const det = (over: Record<string, unknown> = {}) => ({
    vendorId: 1,
    productId: 2,
    usbVersion: "2.0",
    maxPowerMa: 500,
    selfPowered: false,
    superspeedCapable: false,
    superspeedPlusCapable: false,
    pollIntervalUs: 1000,
    maxPacket0: 64,
    endpoints: [],
    ...over,
  });
  eq(powerLabel(det({ maxPowerMa: null }) as any), null);
  eq(powerLabel(det({ selfPowered: true, maxPowerMa: 100 }) as any), "Self-powered, up to 100 mA from USB");
  eq(powerLabel(det({ selfPowered: true, maxPowerMa: 0 }) as any), "Self-powered");
  eq(powerLabel(det() as any), "500 mA (bus-powered)");
  const d = (over: Record<string, unknown> = {}) => dev(over) as any;
  eq(speedHint(d({ isHub: true }), det({ superspeedCapable: true }) as any, true), null);
  eq(speedHint(d({ speed: "unknown" }), det({ superspeedCapable: true }) as any, true), null);
  eq(
    speedHint(d({ speed: "super" }), det({ superspeedPlusCapable: true }) as any, true),
    "The device supports 10 Gbps or more but is running at 5 Gbps. Check the port and cable.",
  );
  eq(
    speedHint(d({ speed: "high" }), det({ superspeedCapable: true }) as any, true),
    "The device supports USB 3 but is connected at USB 2 speed. Try another cable.",
  );
  eq(
    speedHint(d({ speed: "full" }), det({ superspeedPlusCapable: true }) as any, false),
    "The device supports USB 3 but this port is USB 2 only. Plug it into a USB 3 port.",
  );
  eq(speedHint(d({ speed: "high" }), det() as any, true), null);
  eq(speedHint(d({ speed: "super" }), det({ superspeedCapable: true }) as any, true), null);
}

// Endpoint helpers.
{
  eq(interfaceClassLabel(1, 1, 0), "Audio control");
  eq(interfaceClassLabel(1, 2, 0), "Audio streaming");
  eq(interfaceClassLabel(3, 1, 2), "HID boot mouse");
  eq(interfaceClassLabel(0xe0, 1, 1), "Bluetooth");
  eq(interfaceClassLabel(0xe0, 1, 2), "Wireless controller");
  eq(interfaceClassLabel(0xff, 0, 0), "Vendor specific");
  eq(interfaceClassLabel(0x42, 0, 0), "Class 0x42");
  eq(classTriple(3, 1, 2), "03/01/02");
  eq(intervalText(125), "125 µs");
  eq(intervalText(1000), "1 ms");
  eq(intervalText(1500), "1.5 ms");
  eq(intervalText(16000), "16 ms");
  const ep = (over: Record<string, unknown> = {}) =>
    ({
      interface: 0,
      class: 3,
      subclass: 0,
      protocol: 0,
      address: 0x81,
      attributes: 3,
      maxPacketRaw: 64,
      packetBytes: 64,
      bInterval: 1,
      intervalUs: null,
      open: false,
      altSetting: null,
      altSettings: [0],
      packetBytesMin: 64,
      packetBytesMax: 64,
      ssMaxBurst: null,
      ssBytesPerInterval: null,
      ...over,
    }) as any;
  eq(
    endpointLine(
      ep({
        address: 0x02,
        attributes: 0x0d,
        maxPacketRaw: 288,
        packetBytes: 288,
        bInterval: 1,
        intervalUs: 1000,
        open: true,
        altSetting: 1,
        altSettings: [1, 2, 3, 4],
        packetBytesMin: 192,
        packetBytesMax: 576,
      }),
    ),
    "0x02 OUT · Isochronous sync · 288 B · bInterval 1 → 1 ms · alt 1 of 1,2,3,4 (192–576 B)",
  );
  eq(
    endpointLine(ep({ address: 0x83, bInterval: 16, intervalUs: 16000 })),
    "0x83 IN · Interrupt · 64 B · bInterval 16 → 16 ms (62.5 Hz)",
  );
  eq(
    endpointLine(ep({ attributes: 0x15 })),
    "0x81 IN · Isochronous async feedback · 64 B",
  );
  eq(
    endpointLine(ep({ attributes: 5, open: true, altSetting: null, altSettings: [1, 2] })).includes("alts 1,2"),
    true,
  );
  eq(
    endpointLine(ep({ attributes: 5, maxPacketRaw: 0x1400, packetBytes: 3072 })).includes("3072 B (wMaxPacketSize 0x1400)"),
    true,
  );
  eq(endpointLine(ep({ attributes: 2, ssMaxBurst: 3 })), "0x81 IN · Bulk · 64 B · burst 4");
  eq(endpointLine(ep({ attributes: 2 })).includes("bInterval"), false);
  const g = groupEndpoints([ep({ interface: 2 }), ep({ interface: 0 }), ep({ interface: 2, address: 0x02 })]);
  eq(g.length, 2);
  eq(g[0].interface, 2);
  eq(g[0].endpoints.length, 2);
  eq(g[1].interface, 0);
  eq(endpointsSummary([ep()]), "1 endpoint");
  eq(endpointsSummary([ep(), ep()]), "2 endpoints");
}

// snapshotKey.
{
  const a = topo("r", []);
  const b = topo("r", []);
  eq(snapshotKey(a as any), snapshotKey(b as any));
  b.warnings.push("x");
  eq(snapshotKey(a as any) === snapshotKey(b as any), false);
}

console.log("usbModel.check ok");
