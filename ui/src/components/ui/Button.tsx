import { forwardRef, type ButtonHTMLAttributes } from "react";

/** Joins class names, skipping empty parts. */
export function cx(...parts: (string | false | null | undefined)[]): string {
  return parts.filter(Boolean).join(" ");
}

export type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: "default" | "primary" | "danger" | "plain";
  size?: "regular" | "small";
};

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  { variant = "default", size = "regular", type = "button", className, ...rest },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type}
      className={cx("button", variant !== "default" && variant, size === "small" && "small", className)}
      {...rest}
    />
  );
});
