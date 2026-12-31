declare module "*.css" {}

// Virtual modules supplied by Wake Docs during site compilation.
declare module "@@wake/docs/runtime/defaults.tsx" {
  import type { ComponentType } from "@crab-dev/aot-dom";
  import type { PageProps } from "@crab-dev/wake/docs";
  export const DefaultPage: ComponentType<PageProps>;
}

declare module "@@wake/docs/runtime/search-dialog.tsx" {
  import type { ComponentType } from "@crab-dev/aot-dom";
  import type { SearchDialogProps } from "@crab-dev/wake/docs";
  const Dialog: ComponentType<SearchDialogProps>;
  export default Dialog;
}

declare module "@@wake/docs/registry.ts" {
  export const pages: readonly { slug: string; title: string; hidden?: boolean }[];
}

declare module "@@wake/docs/search-corpus.ts" {
  export const searchBySlug: Record<string, { description: string; text: string }>;
  export const apiDocs: Record<string, unknown>;
}

declare module "@@wake/docs/runtime/search.mjs" {
  import type { SearchResult } from "@crab-dev/wake/docs";
  export function createMatcher(
    pages: typeof import("@@wake/docs/registry.ts").pages,
    labels: { section: string; prop: string },
    href: (slug: string) => string,
    corpus?: typeof import("@@wake/docs/search-corpus.ts"),
  ): { find(query: string): SearchResult[] };
}
