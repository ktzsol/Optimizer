import ContextMenu, { type MenuItem } from "../ContextMenu";
import { useMenuButton } from "./useMenuButton";

type Props<T extends string> = {
  value: T;
  options: { value: T; label: string }[];
  onChange: (v: T) => void;
  "aria-label": string;
  disabled?: boolean;
};

/** A select for short option lists: a button showing the current label that opens the shared context menu below itself. */
export function SelectMenu<T extends string>({ value, options, onChange, "aria-label": ariaLabel, disabled }: Props<T>) {
  const { anchor, close, buttonProps } = useMenuButton();
  const current = options.find((o) => o.value === value);
  const items: MenuItem[] = options.map((o) => ({
    kind: "radio",
    label: o.label,
    checked: o.value === value,
    onSelect: () => {
      if (o.value !== value) onChange(o.value);
    },
  }));
  return (
    <>
      <button type="button" className="select-button" aria-label={ariaLabel} disabled={disabled} {...buttonProps}>
        <span className="select-button-label">{current?.label ?? ""}</span>
        <span className="select-button-chevron" aria-hidden="true">
          ⌄
        </span>
      </button>
      {anchor && <ContextMenu x={anchor.x} y={anchor.y} items={items} onClose={close} label={ariaLabel} />}
    </>
  );
}
