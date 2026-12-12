import type { DOMChild } from "@crab-dev/aot-dom";
export default function Badge({ children }: { children: DOMChild }) {
  return <span style={{ display: "inline-flex", padding: "2px 8px", borderRadius: "999px", color: "var(--wake-accent)", background: "color-mix(in srgb, var(--wake-accent) 10%, transparent)" }}>{children}</span>;
}
