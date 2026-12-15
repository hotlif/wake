export function searchStatus(search) {
  if (search.error) return 'error';
  if (search.loading) return 'loading';
  return search.results.length ? 'ready' : 'empty';
}

export function pageLink(page, href) {
  return { slug: page.slug, title: page.title, href: href(page.slug) };
}
export function pageInfo(page, href, loadedMeta) {
  if (!page) return null;
  const meta = loadedMeta?.slug === page.slug ? loadedMeta : page;
  return {
    ...pageLink(page, href), description: meta.description || '', status: page.status || 'stable',
    draft: Boolean(page.draft),
    headings: (meta.headings || []).map(({ id, title, depth }) => ({ id, title, depth, href: href(page.slug) + '#' + encodeURIComponent(id) })),
  };
}
export function navigationGroups(pages, expanded, current, href) {
  const groups = [];
  for (const page of pages) {
    if (page.hidden) continue;
    const nav = page.nav ?? page;
    let group = groups.find(item => item.id === nav.group_id);
    if (!group) groups.push(group = { id: nav.group_id, title: nav.group, pages: [], sections: [] });
    if (!nav.section_id) group.pages.push(pageLink(page, href));
    else {
      const id = nav.group_id + '/' + nav.section_id;
      let section = group.sections.find(item => item.id === id);
      if (!section) group.sections.push(section = { id, title: nav.section, pages: [], expanded: expanded.has(id), active: false });
      section.pages.push(pageLink(page, href));
      if (page.slug === current) { section.active = true; section.expanded = true; }
    }
  }
  return groups;
}
