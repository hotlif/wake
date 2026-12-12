import type { DOMChild } from "@crab-dev/aot-dom";

export default function Preview({ children }: { children: DOMChild }) {
  return <div className="wake-preview">{children}</div>;
}
