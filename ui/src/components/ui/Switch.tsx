import { cx } from "./Button";

type Props = {
  checked: boolean;
  onChange: (next: boolean) => void;
  disabled?: boolean;
  loading?: boolean;
  "aria-label"?: string;
  "aria-labelledby"?: string;
  title?: string;
};

/** A toggle for a setting that takes effect at once. While `loading` it is inert and shows a pulsing track. */
export function Switch({ checked, onChange, disabled, loading, title, "aria-label": ariaLabel, "aria-labelledby": ariaLabelledBy }: Props) {
  return (
    <button
      type="button"
      role="switch"
      className={cx("switch", loading && "loading")}
      aria-checked={checked}
      aria-busy={loading ? true : undefined}
      aria-label={ariaLabel}
      aria-labelledby={ariaLabelledBy}
      title={title}
      disabled={disabled || loading}
      onClick={() => onChange(!checked)}
    />
  );
}
