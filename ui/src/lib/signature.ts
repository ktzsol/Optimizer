import type { SignatureInfo } from "../bindings";

export function signatureLabel({ status, publisher }: SignatureInfo): string {
  switch (status) {
    case "signed":
      return publisher ?? "Signed";
    case "packaged":
      return "Store app";
    case "unsigned":
      return "Unsigned";
    case "invalid":
      return "Invalid signature";
    case "pending":
      return "Checking...";
    case "unknown":
      return "Unknown";
  }
}
