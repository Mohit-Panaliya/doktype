import { defineConfig } from 'vitepress'

export default defineConfig({
  title: 'doktype',
  description: 'A Frappe-compatible web framework in Rust — DocTypes as data, one binary.',
  base: '/rweb/',
  lastUpdated: true,
  // The install guide links to the server you just started, not to site pages.
  ignoreDeadLinks: [/^http:\/\/localhost/],
  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: '/rweb/logo.svg' }],
    ['meta', { property: 'og:image', content: 'https://mohit-panaliya.github.io/rweb/logo.svg' }],
  ],
  sitemap: {
    hostname: 'https://mohit-panaliya.github.io/rweb/',
  },
  themeConfig: {
    logo: { src: '/logo.svg', width: 26, height: 26 },
    nav: [
      { text: 'Guide', link: '/getting-started' },
      { text: 'Reference', link: '/api' },
      { text: 'Project', link: '/roadmap' },
      {
        text: 'GitHub',
        link: 'https://github.com/Mohit-Panaliya/rweb',
      },
    ],
    sidebar: [
      {
        text: 'Start here',
        items: [
          { text: 'What is doktype?', link: '/' },
          { text: 'Getting started', link: '/getting-started' },
          { text: 'Architecture', link: '/architecture' },
        ],
      },
      {
        text: 'Reference',
        items: [
          { text: 'HTTP API', link: '/api' },
          { text: 'Frappe compatibility', link: '/frappe-compat' },
          { text: 'Stack comparison', link: '/stack-comparison' },
        ],
      },
      {
        text: 'Project',
        items: [
          { text: 'Roadmap', link: '/roadmap' },
          { text: 'Status & handoff', link: '/handoff' },
        ],
      },
    ],
    socialLinks: [
      { icon: 'github', link: 'https://github.com/Mohit-Panaliya/rweb' },
    ],
    search: {
      provider: 'local',
    },
    outline: {
      level: [2, 3],
      label: 'On this page',
    },
    editLink: {
      pattern: 'https://github.com/Mohit-Panaliya/rweb/edit/main/docs/:path',
      text: 'Edit this page on GitHub',
    },
    footer: {
      message: 'Released under the MIT license, like Frappe',
      copyright: 'doktype — a Frappe replica on Rust + Loco + Turso',
    },
    docFooter: {
      prev: 'Previous',
      next: 'Next',
    },
  },
})
