export const EXPIRED_MESSAGE = "This review has expired. Review the changes again.";

export function isExpired(e: unknown): boolean {
  return (
    typeof e === "object" &&
    e !== null &&
    "kind" in e &&
    "message" in e &&
    e.kind === "refused" &&
    e.message === EXPIRED_MESSAGE
  );
}
