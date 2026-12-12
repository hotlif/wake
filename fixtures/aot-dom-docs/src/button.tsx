import type { DOMChild } from "@crab-dev/aot-dom";

/** 文档站公开展示的 AOT DOM 按钮属性子集。 */
export interface ButtonProps {
  /** 按钮内显示的内容。 */
  children: DOMChild;
  /**
   * 按钮的视觉样式。
   * @default "subtle"
   * @since 1.0.0
   */
  appearance?: "primary" | "subtle" | "dashed" | "text" | "link" | "danger";
  /** 按钮尺寸，默认为中等尺寸。 */
  size?: "large" | "middle" | "small";
  /** 是否显示加载状态。 */
  loading?: boolean;
  /** 是否禁用按钮。 */
  disabled?: boolean;
}

/** 使用 AOT DOM 的原生按钮，供 MDX API 文档引用。 */
export function Button(props: ButtonProps) {
  return <button type="button" data-appearance={props.appearance} data-size={props.size}
    aria-busy={props.loading} disabled={props.disabled || props.loading}>{props.children}</button>;
}
