import type { DOMChild } from "@crab-dev/aot-dom";

export default function Preview({ children }: { children: DOMChild }) {
  return <div style={{ display: "grid", placeItems: "center", minHeight: "calc(100vh - 2px)", padding: "24px" }}>{children}</div>;
}
