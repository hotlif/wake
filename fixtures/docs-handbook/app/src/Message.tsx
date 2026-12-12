import type { DOMChild } from "@crab-dev/aot-dom";

export interface MessageProps {
  title: string;
  children?: DOMChild;
}

export function Message({ title, children }: MessageProps) {
  return <section><h2>{title}</h2>{children}</section>;
}
