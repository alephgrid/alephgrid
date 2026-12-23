// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import starlightBlog from 'starlight-blog';
import starlightLlmsTxt from 'starlight-llms-txt';

// Cloudflare Workers static hosting: the site serves at the root of
// https://alephgrid.dev (SITE_URL overrides for previews; SITE_BASE exists
// only for hosts that serve under a subpath, e.g. GitHub Pages project sites).
const site = process.env.SITE_URL || 'https://alephgrid.dev';
const base = process.env.SITE_BASE || '/';

/** @param {'dark' | 'light'} type */
const codeTheme = (type, bg, ink, soft, quiet, accent) => ({
  name: `alephgrid-${type}`,
  type,
  colors: { 'editor.background': bg, 'editor.foreground': ink },
  tokenColors: [
    { settings: { foreground: ink } },
    { scope: ['comment', 'punctuation.definition.comment'], settings: { foreground: quiet } },
    { scope: ['string', 'punctuation.definition.string'], settings: { foreground: accent } },
    { scope: ['string.unquoted'], settings: { foreground: ink } },
    { scope: ['punctuation', 'keyword.operator', 'meta.brace'], settings: { foreground: soft } },
    { scope: ['constant', 'variable.parameter', 'support.type.property-name'], settings: { foreground: soft } },
    { scope: ['keyword', 'storage', 'entity.name'], settings: { foreground: ink } },
  ],
});

export default defineConfig({
  site,
  base,
  // Astro 7 defaults to 'jsx' whitespace rules, which drop line breaks between
  // inline elements in the .astro pages ("the <a>releases page</a>" becomes
  // "thereleases page"). Keep the pre-7 HTML compression.
  compressHTML: true,
  integrations: [
    starlight({
      title: 'Alephgrid',
      description:
        'An open-source spreadsheet for data that doesn’t fit in a spreadsheet. Big tables stream from DuckDB instead of loading into memory; sheets use Excel formulas; SQL when you want it. Runs on your machine; your data never leaves it.',
      logo: {
        light: './src/assets/alephgrid-horizontal-primary.svg',
        dark: './src/assets/alephgrid-horizontal-inverse.svg',
        replacesTitle: true,
      },
      favicon: '/favicon.svg',
      locales: { root: { label: 'English', lang: 'en-GB' } }, // dates as on the other pages: 9 November 2026
      disable404Route: true, // src/pages/404.astro
      customCss: ['./src/styles/custom.css'],
      components: {
        PageFrame: './src/components/docs/PageFrame.astro',
        Header: './src/components/docs/Header.astro',
        ThemeProvider: './src/components/docs/ThemeProvider.astro',
        MobileMenuFooter: './src/components/docs/MobileMenuFooter.astro',
        MobileMenuToggle: './src/components/docs/MobileMenuToggle.astro',
        TableOfContents: './src/components/docs/TableOfContents.astro',
      },
      // Code boxes match the marketing pages: one panel tone, hairlines, and a black and white
      // syntax theme whose only colour is the accent on strings.
      expressiveCode: {
        // Long lines wrap on small screens. Copy still copies the line as written.
        defaultProps: { wrap: true, preserveIndent: true },
        themes: [codeTheme('dark', '#0d0e0f', '#f4f5f5', '#a8aeb5', '#8b929a', '#34c38f'), codeTheme('light', '#f7f8f8', '#0b0d0e', '#454c53', '#5f666d', '#0a7a53')],
        styleOverrides: {
          borderRadius: 'var(--r-lg)',
          borderColor: 'var(--line-2)',
          codeBackground: 'var(--raise)',
          codeFontSize: '0.8125rem',
          codeLineHeight: '1.7',
          codePaddingBlock: '1rem',
          codePaddingInline: '1rem',
          frames: {
            frameBoxShadowCssValue: 'none',
            editorBackground: 'var(--raise)',
            editorTabBarBackground: 'var(--raise)',
            editorActiveTabBackground: 'var(--raise)',
            editorActiveTabIndicatorTopColor: 'transparent',
            editorTabBarBorderBottomColor: 'var(--line)',
            terminalBackground: 'var(--raise)',
            terminalTitlebarBackground: 'var(--raise)',
            terminalTitlebarBorderBottomColor: 'var(--line)',
            inlineButtonBorder: 'var(--line-2)',
          },
        },
      },
      social: [
        { icon: 'github', label: 'GitHub', href: 'https://github.com/alephgrid/alephgrid' },
      ],
      editLink: {
        baseUrl: 'https://github.com/alephgrid/alephgrid/edit/main/site/',
      },
      lastUpdated: true,
      plugins: [
        starlightLlmsTxt({
          projectName: 'Alephgrid',
          description:
            'An open-source, self-hosted spreadsheet for data that does not fit in a spreadsheet: big tables stored in DuckDB and streamed to the grid a screen at a time (measured on a 20-million-row table), Excel-compatible formulas, optional SQL, teams, and read-only agent access over MCP. Version 0.1.0; install with npx, uvx or Docker, download a binary, or build from source.',
          details:
            'The documentation below describes shipped behavior of the current release, 0.1.0. Canonical site: https://alephgrid.dev — source: https://github.com/alephgrid/alephgrid',
          optionalLinks: [
            {
              label: 'GitHub repository',
              url: 'https://github.com/alephgrid/alephgrid',
              description: 'Source code, issues and full in-repo documentation',
            },
            {
              label: 'MCP server manifest',
              url: 'https://alephgrid.dev/.well-known/mcp/server.json',
              description:
                'MCP Registry server.json describing read-only agent access to self-hosted Alephgrid workbooks',
            },
          ],
        }),
        starlightBlog({
          title: 'Blog',
          navigation: 'none', // the shared header links the blog
          authors: {
            alephgrid: {
              name: 'The Alephgrid maintainers',
              url: 'https://github.com/alephgrid/alephgrid',
            },
          },
        }),
      ],
      sidebar: [
        {
          label: 'Getting started',
          items: [
            { label: 'Install and first workbook', slug: 'docs/getting-started' },
            { label: 'Importing and exporting', slug: 'docs/importing-data' },
          ],
        },
        {
          label: 'Spreadsheets',
          items: [
            { label: 'Spreadsheets and formulas', slug: 'docs/spreadsheets' },
            { label: 'Table formulas', slug: 'docs/table-formulas' },
            { label: 'Your own functions', slug: 'docs/functions' },
          ],
        },
        {
          label: 'Data',
          items: [
            { label: 'Big tables', slug: 'docs/big-tables' },
            { label: 'Analyze without SQL', slug: 'docs/analyze' },
            { label: 'The SQL workspace', slug: 'docs/sql-workspace' },
          ],
        },
        {
          label: 'Running Alephgrid',
          items: [
            { label: 'Self-hosting', slug: 'docs/self-hosting' },
            { label: 'Collaboration and teams', slug: 'docs/teams' },
            { label: 'Operations', slug: 'docs/operations' },
            { label: 'Agents over MCP', slug: 'docs/agents-mcp' },
          ],
        },
        {
          label: 'Reference',
          items: [
            { label: 'CLI and configuration', slug: 'docs/reference/cli' },
            { label: 'Formula compatibility', slug: 'docs/reference/formulas' },
            { label: 'Keyboard shortcuts', slug: 'docs/reference/keyboard' },
            { label: 'File compatibility', slug: 'docs/reference/files' },
            { label: 'Versioning policy', slug: 'docs/reference/versioning' },
          ],
        },
      ],
      head: [
        { tag: 'meta', attrs: { property: 'og:image', content: `${site}${base === '/' ? '' : base}/opengraph.png` } },
        { tag: 'meta', attrs: { property: 'og:image:width', content: '1200' } },
        { tag: 'meta', attrs: { property: 'og:image:height', content: '630' } },
        { tag: 'meta', attrs: { name: 'theme-color', content: '#000000' } },
        { tag: 'meta', attrs: { name: 'twitter:card', content: 'summary_large_image' } },
      ],
    }),
  ],
});
