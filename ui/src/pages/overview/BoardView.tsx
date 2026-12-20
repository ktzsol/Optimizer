import type { JSX } from "react";
import type { SystemSpecs } from "../../bindings";
import { Card, KeyValue } from "../../components/ui";
import { kvRows } from "../../lib/hardwareModel";
import { boardRows, osRows, type Row } from "../../lib/specsText";
import { HwView } from "./HwParts";

function pick(rows: Row[], labels: string[]): Row[] {
  return rows.filter(([label]) => labels.includes(label));
}

function Section({ title, rows, specs }: { title: string; rows: Row[]; specs: SystemSpecs | null }) {
  return (
    <Card title={title} headingLevel={3}>
      {specs === null ? <p className="muted">…</p> : rows.length === 0 ? <p className="muted">Nothing reported.</p> : <KeyValue rows={kvRows(rows)} />}
    </Card>
  );
}

export default function BoardView({ specs }: { specs: SystemSpecs | null }): JSX.Element {
  const board = specs === null ? [] : boardRows(specs);
  const os = specs === null ? [] : osRows(specs);
  return (
    <HwView
      info={
        <>
          <Section title="System" specs={specs} rows={pick(board, ["System manufacturer", "System product"])} />
          <Section title="Motherboard" specs={specs} rows={pick(board, ["Board manufacturer", "Board product", "Board version"])} />
          <Section title="Firmware" specs={specs} rows={pick(board, ["BIOS vendor", "BIOS version", "BIOS date", "SMBIOS version"])} />
          <Section title="Windows" specs={specs} rows={os} />
        </>
      }
    />
  );
}
