// The links of the shared header and footer, used by the marketing pages, the docs and the blog.
const base = import.meta.env.BASE_URL.replace(/\/$/, '');
export const url = (p: string) => `${base}${p}`;
export const repo = 'https://github.com/alephgrid/alephgrid';

export const main = [
  { href: url('/docs/getting-started/'), label: 'Docs', match: '/docs/' },
  { href: url('/releases/'), label: 'Releases', match: '/releases/' },
  { href: url('/blog/'), label: 'Blog', match: '/blog/' },
  { href: url('/contribute/'), label: 'Contribute', match: '/contribute/' },
];

/** 'page' on the page itself, 'true' anywhere below it. */
export const current = (pathname: string, match: string) => {
  const here = pathname.slice(base.length).replace(/\/?$/, '/');
  return here === match ? 'page' : here.startsWith(match) ? 'true' : undefined;
};

export const footer = [
  {
    heading: 'Product',
    links: [
      { href: url('/install/'), label: 'Install' },
      { href: url('/releases/'), label: 'Releases' },
      { href: url('/blog/'), label: 'Blog' },
      { href: repo, label: 'Source on GitHub' },
    ],
  },
  {
    heading: 'Documentation',
    links: [
      { href: url('/docs/getting-started/'), label: 'Getting started' },
      { href: url('/docs/agents-mcp/'), label: 'Connect an agent' },
      { href: url('/docs/self-hosting/'), label: 'Self-hosting' },
      { href: url('/docs/operations/'), label: 'Operations' },
    ],
  },
  {
    heading: 'Project',
    links: [
      { href: url('/contribute/'), label: 'Contribute' },
      { href: url('/support/'), label: 'Support the project' },
      { href: `${repo}/issues`, label: 'Report a problem' },
      { href: `${repo}/blob/main/SECURITY.md`, label: 'Security policy' },
      { href: `${repo}/blob/main/LICENSE`, label: 'Apache-2.0 licence' },
    ],
  },
  {
    heading: 'Machine-readable',
    links: [
      { href: url('/llms.txt'), label: 'llms.txt' },
      { href: url('/blog/rss.xml'), label: 'Blog RSS' },
    ],
  },
];
