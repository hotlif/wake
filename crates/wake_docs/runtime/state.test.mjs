import { test, expect } from '@crab-dev/wake/test';
import { navigationGroups, pageInfo, searchStatus } from './state.mjs';

test('search reports no matches only when the full index is ready', () => {
  const search = { loading: true, error: null, results: [] };
  const titleMatch = { title: 'Install' };
  expect(searchStatus(search)).toBe('loading');
  expect(searchStatus({ ...search, results: [titleMatch] })).toBe('loading');
  expect(searchStatus({ ...search, error: 'Offline' })).toBe('error');
  search.loading = false;
  expect(searchStatus({ ...search, error: 'Offline' })).toBe('error');
  expect(searchStatus(search)).toBe('empty');
  expect(searchStatus({ ...search, results: [titleMatch] })).toBe('ready');
});

const pages = [
  { slug: '/', title: 'Home', group_id: 'g', group: 'Guide', section_id: '', headings: [] },
  { slug: '/a', title: 'A', group_id: 'g', group: 'Guide', section_id: 's', section: 'Start', headings: [{ id: 'one', title: 'One', depth: 2 }], load() {}, file: 'private/file' },
  { slug: '/b', title: 'B', group_id: 'g', group: 'Guide', section_id: 't', section: 'More', headings: [] },
  { slug: '/hidden', title: 'Hidden', hidden: true, group_id: 'g', section_id: 's' },
];
const href = slug => '/docs' + slug;
test('only the active route receives the loaded headings, without changing the registry', () => {
  const next = { ...pages[2], headings: undefined };
  const loaded = { slug: next.slug, description: 'Loaded B', headings: [{ id: '章节-1', title: '章节', depth: 2 }] };
  expect(pageInfo(next, href, pages[1]).headings).toEqual([]);
  expect(pageInfo(next, href).description).toBe('');
  expect(pageInfo(next, href, loaded).description).toBe('Loaded B');
  expect(pageInfo(pages[1], href, loaded).description).toBe('');
  expect(pageInfo(next, href, loaded).headings[0]?.href).toBe('/docs/b#' + encodeURIComponent('章节-1'));
  expect(pageInfo(pages[1], href, loaded).headings[0].id).toBe('one');
  expect(pageInfo(null, href, loaded)).toBeNull();
  expect(next.headings).toBeUndefined();
});
test('shared navigation keeps sections scoped to their group and preserves page order', () => {
  const group = { group_id: 'a', group: 'Alpha' };
  const section = { ...group, section_id: 'intro', section: 'Start' };
  const other = { group_id: 'b', group: 'Beta', section_id: 'intro', section: 'Begin' };
  const routes = [
    { slug: '/', title: 'Home', nav: group },
    { slug: '/a', title: 'A', nav: section },
    { slug: '/b', title: 'B', nav: section },
    { slug: '/c', title: 'C', nav: other },
    { slug: '/hidden', title: 'Hidden', hidden: true },
  ];
  const groups = navigationGroups(routes, new Set(), '/b', href);
  expect(groups.map(g => g.title)).toEqual(['Alpha', 'Beta']);
  expect(groups[0].pages[0].href).toBe('/docs/');
  expect(groups[0].sections[0].pages.map(p => p.slug)).toEqual(['/a', '/b']);
  expect(groups[0].sections[0].expanded).toBe(true);
  expect(groups[1].sections[0].expanded).toBe(false);
  expect(groups[1].sections[0].id).toBe('b/intro');
  expect(pageInfo(routes[0], href).status).toBe('stable');
  expect(pageInfo(routes[0], href).draft).toBe(false);
});
test('active navigation is derived without persisting it as a user preference', () => {
  const preference = new Set(['g/t']);
  const first = navigationGroups(pages, preference, '/a', href);
  expect(first[0].sections.map(section => section.expanded)).toEqual([true, true]);
  expect(first[0].sections[0].pages.map(page => page.slug)).toEqual(['/a']);
  const second = navigationGroups(pages, preference, '/b', href);
  expect(second[0].sections.map(section => section.expanded)).toEqual([false, true]);
  expect([...preference]).toEqual(['g/t']);
});
test('public page metadata has deploy-aware URLs and excludes loaders and source paths', () => {
  const info = pageInfo(pages[1], href);
  expect(info.href).toBe('/docs/a');
  expect(info.headings[0].href).toBe('/docs/a#one');
  expect(info.file).toBeUndefined();
  expect(info.load).toBeUndefined();
});
