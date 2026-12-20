import type { JSX } from "react";
import type { DiskDetail, DiskSpecs } from "../../bindings";
import { Card, KeyValue, Notice } from "../../components/ui";
import { kvRows } from "../../lib/hardwareModel";
import { diskHealthRows, formatBytes } from "../../lib/specsText";

const DASH = "—";

const DISK_STATUS_NOTE: Record<DiskDetail["healthStatus"], string | null> = {
  ok: null,
  needsAdmin: "Run Optimizer as administrator to read drive health.",
  notReported: "This drive doesn't report health data (common for USB, RAID and virtual disks).",
  failed: "Drive health could not be read.",
};

type Props = {
  /** Null while the specs are loading. */
  disk: DiskSpecs | null;
  /** The health entry of this disk; null until the health was read (or when the drive has no entry). */
  detail: DiskDetail | null;
  /** The health request finished at least once with data. */
  healthLoaded: boolean;
  healthError: string | null;
};

function Health({ detail, healthLoaded, healthError }: Omit<Props, "disk">) {
  const rows = detail === null ? [] : diskHealthRows(detail);
  const note = detail === null ? (healthLoaded ? DISK_STATUS_NOTE.notReported : null) : DISK_STATUS_NOTE[detail.healthStatus];
  const reading = !healthLoaded && healthError === null;
  return (
    <div className="hw-stack">
      {healthError !== null && (
        <Notice tone="error" role="alert">
          {healthError}
        </Notice>
      )}
      {reading && <p className="muted">Reading health…</p>}
      {rows.length > 0 && <KeyValue rows={kvRows(rows)} />}
      {note !== null && <p className="muted">{note}</p>}
      {detail !== null && detail.dram !== null && <p className="muted">DRAM verdict is inferred from the drive's host-memory-buffer request.</p>}
    </div>
  );
}

export default function DiskView({ disk, detail, healthLoaded, healthError }: Props): JSX.Element {
  const drive =
    disk === null
      ? null
      : kvRows([
          ["Model", disk.model ?? DASH],
          ["Size", disk.sizeBytes === null ? DASH : formatBytes(disk.sizeBytes)],
          ["Type", disk.mediaType ?? DASH],
          ["Bus", disk.busType ?? DASH],
          ["Firmware", disk.firmware ?? DASH],
        ]);
  return (
    <>
      <Card title="Drive" headingLevel={3}>
        {drive === null ? <p className="muted">…</p> : <KeyValue rows={drive} />}
      </Card>
      <Card title="Health" headingLevel={3}>
        <Health detail={detail} healthLoaded={healthLoaded} healthError={healthError} />
      </Card>
    </>
  );
}
