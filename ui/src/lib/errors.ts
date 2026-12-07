/**
 * Commands use tauri-specta's `Throw` mode: a failed call rejects with an `AppError`
 * object, but framework-level failures (bad arguments, capability denials) reject with a
 * plain string. Narrow before reading fields.
 */
export function describeError(error: unknown): string {
  if (typeof error === "string") return error;
  if (typeof error === "object" && error !== null && "kind" in error && "message" in error) {
    return `${String(error.kind)}: ${String(error.message)}`;
  }
  return String(error);
}
