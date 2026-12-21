import type { JSX, ReactNode } from "react";
import type { DiskDetail, DiskInfo, DiskSpecs } from "../../bindings";
import { Card, KeyValue, Notice, Pill } from "../../components/ui";
import {
  NOT_REPORTED,
  deviceInfoRows,
  diskOverview,
  isPending,
  nvmeAttributeGroups,
  readAtText,
  sataAttributeRows,
  type LiveRead,
} from "../../lib/hwDetailsModel";
import { HwTable, HwView, Readings } from "./HwParts";

const DISK_STATUS_NOTE: Record<DiskDetail["healthStatus"], string | null> = {
  ok: null,
  needsAdmin: "Run Optimizer as administrator to read drive health.",
  notReported: "This drive doesn't report health data (common for USB, RAID and virtual disks).",
  failed: "Drive health could not be read.",
};

const SMART_NOTE: Record<Exclude<DiskInfo["smartStatus"], "ok">, string> = {
  needsAdmin: "Run Optimizer as administrator to read SMART attributes.",
  failed: "SMART attributes could not be read.",
  notReported: "This drive doesn't report SMART attributes.",
  notApplicable: "This drive doesn't report SMART attributes.",
};

type Props = {
  /** Null while the specs are loading. */
  disk: DiskSpecs | null;
  /** The health entry of this disk; null until the health was read (or when the drive has no entry). */
  detail: DiskDetail | null;
  /** The device information of this disk; null until it was read (or when the drive has no entry). */
  info: DiskInfo | null;
  /** The health request (all disks). */
  health: LiveRead<DiskDetail[]>;
  /** The device information request (all disks). */
  infos: LiveRead<DiskInfo[]>;
  /** "Live" / "Read at …" of the live NVMe log laid over `info`; null before the first one (and for drives that are not polled). */
  liveText: string | null;
};

/** The note shown instead of the overview tiles when no source has any health data. */
function emptyNote(detail: DiskDetail | null, info: DiskInfo | null, healthLoaded: boolean): string | null {
  if (detail?.healthStatus === "needsAdmin" || info?.smartStatus === "needsAdmin") return DISK_STATUS_NOTE.needsAdmin;
  if (detail !== null) return DISK_STATUS_NOTE[detail.healthStatus];
  return healthLoaded ? DISK_STATUS_NOTE.notReported : null;
}

function Lines({ items }: { items: string[] }) {
  return (
    <>
      {items.map((x, i) => (
        <div key={i}>{x}</div>
      ))}
    </>
  );
}

function DeviceInformation({ disk, detail, info, pending }: { disk: DiskSpecs | null; detail: DiskDetail | null; info: DiskInfo | null; pending: boolean }) {
  // While the device information is still being read, "Not reported" would be a lie: show the reading dots instead.
  const rows = deviceInfoRows(disk, info, detail).map((r) => ({
    label: r.label,
    value: pending && r.value === NOT_REPORTED ? "…" : Array.isArray(r.value) ? <Lines items={r.value} /> : r.value,
  }));
  const split = rows.findIndex((r) => r.label === "Interface");
  return (
    <Card title="Device information" headingLevel={3} className="hw-wide" data-card="disk-info">
      {disk === null ? (
        <p className="muted">…</p>
      ) : (
        <div className="hw-stack">
          <div className="hw-blocks hw-blocks-roomy">
            <KeyValue rows={rows.slice(0, split)} />
            <KeyValue rows={rows.slice(split)} />
          </div>
          {detail !== null && detail.dram !== null && <p className="muted">DRAM verdict is inferred from the drive's host-memory-buffer request.</p>}
        </div>
      )}
    </Card>
  );
}

function SmartAttributes({ info, infos }: { info: DiskInfo | null; infos: LiveRead<DiskInfo[]> }) {
  let body: ReactNode;
  if (info === null) {
    body = (
      <p className="muted">
        {isPending(infos) ? "Reading SMART attributes…" : infos.data === null ? SMART_NOTE.failed : SMART_NOTE.notReported}
      </p>
    );
  } else if (info.nvmeLog !== null) {
    body = (
      <div className="hw-groups">
        {nvmeAttributeGroups(info.nvmeLog).map((g) => (
          <div key={g.title}>
            <h4 className="hw-group-title">{g.title}</h4>
            <table className="hw-attr-table">
              <thead>
                <tr>
                  <th scope="col">Attribute</th>
                  <th scope="col">Value</th>
                  <th scope="col">Raw</th>
                </tr>
              </thead>
              <tbody>
                {g.rows.map((r) => (
                  <tr key={r.name}>
                    <td>{r.name}</td>
                    <td>{r.value}</td>
                    <td>{r.raw}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ))}
      </div>
    );
  } else if (info.smartAttributes.length > 0) {
    const rows = sataAttributeRows(info.smartAttributes);
    body = (
      <HwTable
        columns={["ID", "Attribute", "Current", "Worst", "Threshold", "Raw"]}
        rows={rows.map((r) => [
          r.id,
          r.failing ? (
            <>
              {r.name} <Pill tone="warn">Below threshold</Pill>
            </>
          ) : (
            r.name
          ),
          r.current,
          r.worst,
          r.threshold,
          r.raw,
        ])}
        rowClassName={(i) => (rows[i].failing ? "hw-warn" : undefined)}
      />
    );
  } else {
    body = <p className="muted">{info.smartStatus === "ok" ? SMART_NOTE.notReported : SMART_NOTE[info.smartStatus]}</p>;
  }
  return (
    <Card title="SMART attributes" headingLevel={3} className="hw-wide" data-card="disk-smart">
      {body}
    </Card>
  );
}

export default function DiskView({ disk, detail, info, health, infos, liveText }: Props): JSX.Element {
  const healthPending = isPending(health);
  const infoPending = isPending(infos);
  const healthData = detail?.health ?? null;
  // SSD wear only (NVMe log, or a disk known to be an SSD / SCM): HDDs and disks of unknown media type report a meaningless 0 through the Windows counters.
  const wear = healthData?.source === "nvme" || disk?.mediaType === "SSD" || disk?.mediaType === "SCM";
  const overview = diskOverview(info, healthData, { wear });
  const viaInfo = info !== null && (info.nvmeLog !== null || info.smartAttributes.length > 0);
  const readAt = liveText ?? readAtText(viaInfo ? infos.at : health.at);
  const status =
    overview.source === null ? undefined : <span className="hw-status">{[overview.source, readAt].filter((x): x is string => x !== null).join(" · ")}</span>;
  const note = overview.empty && !healthPending && !infoPending ? emptyNote(detail, info, health.data !== null) : null;
  return (
    <HwView
      nowTitle="Health"
      nowStatus={status}
      now={
        <div className="hw-stack">
          {[health.error, infos.error].map((e, i) =>
            e === null ? null : (
              <Notice key={i} tone="error" role="alert">
                {e}
              </Notice>
            ),
          )}
          {overview.empty && (healthPending || infoPending) && <p className="muted">Reading health…</p>}
          {!overview.empty && (
            <>
              <Readings size="large" items={overview.headline} />
              {overview.totals.length > 0 && (
                <>
                  <hr className="hw-divider" />
                  <Readings items={overview.totals} />
                </>
              )}
            </>
          )}
          {note !== null && <p className="muted">{note}</p>}
        </div>
      }
      info={
        <>
          <DeviceInformation disk={disk} detail={detail} info={info} pending={infoPending} />
          <SmartAttributes info={info} infos={infos} />
        </>
      }
    />
  );
}
