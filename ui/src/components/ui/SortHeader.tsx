type Props<K extends string> = {
  label: string;
  sortKey: K;
  activeKey: K;
  descending: boolean;
  onSort: (k: K) => void;
  className?: string;
};

/** A sortable column header: the active column shows an arrow and carries aria-sort. */
export function SortHeader<K extends string>({ label, sortKey, activeKey, descending, onSort, className }: Props<K>) {
  const active = sortKey === activeKey;
  return (
    <th className={className} aria-sort={active ? (descending ? "descending" : "ascending") : "none"}>
      <button type="button" className="th-button" onClick={() => onSort(sortKey)}>
        {label}
        {active ? (descending ? " ▼" : " ▲") : ""}
      </button>
    </th>
  );
}
