type Props<T extends string> = {
  value: T;
  options: { value: T; label: string }[];
  onChange: (v: T) => void;
  "aria-label": string;
  /** Disables every option (the group keeps its look). */
  disabled?: boolean;
};

/** A row of mutually exclusive toggle buttons. */
export function Segmented<T extends string>({ value, options, onChange, "aria-label": ariaLabel, disabled }: Props<T>) {
  return (
    <div className="segmented" role="group" aria-label={ariaLabel}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          className={o.value === value ? "button on" : "button"}
          aria-pressed={o.value === value}
          disabled={disabled}
          onClick={() => {
            if (o.value !== value) onChange(o.value);
          }}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}
