---
layout: home

hero:
  name: doktype
  text: Frappe-compatible, in Rust
  tagline: DocTypes as data. One binary. No Python, Redis or MariaDB at runtime.
  image:
    src: /logo.svg
    alt: doktype
  actions:
    - theme: brand
      text: Start building
      link: /getting-started
    - theme: alt
      text: GitHub
      link: https://github.com/Mohit-Panaliya/doktype

features:
  - title: DocTypes are data
    details: Define a DocType in the Desk and you get a table, a Frappe-shaped REST API, permissions, list/form pages and change history immediately — no recompile, no restart, no migration file.
  - title: Drop-in Frappe API
    details: Same DocType JSON, tab<DocType> tables, /api/resource, /api/method, sessions and CSRF, and Frappe error envelopes, so existing clients and scripts keep working.
  - title: One binary
    details: Engine, API, Desk UI and the Turso (MVCC) database embedded in a single process. Python, Redis, MariaDB, gunicorn and socket.io stay out of the runtime.
  - title: Batteries included
    details: Auth, roles and field-level permissions, files, comments and timeline, search, saved filters, workflows, CSV import/export, reports, Typst PDF, email queue, scheduler and job queue.
  - title: Realtime and background work
    details: SSE document updates, cron scheduling with persistent job queues, retries with exponential backoff, and audit/activity/access logs written by the engine.
  - title: Verified end to end
    details: A 296-check Frappe parity sweep, a smoke suite, all three editions, memory and size budgets, and a browser pass over the Desk on every run.
---

## Explore the docs

| If you want to… | Read |
| --- | --- |
| install and run doktype | [Getting started](getting-started.md) |
| understand how the pieces fit | [Architecture](architecture.md) |
| call the API | [HTTP API](api.md) |
| generate clients, ship apps, connect agents | [Integrations](integrations.md) |
| ship a landing page or 3D site at minimum RSS | [Static sites](static-sites.md) |
| deploy lite/full end to end (backend from UI, website forms, flags) | [Deployment](deployment.md) |
| learn Frappe from the ground up (ER diagram + start order) | [Frappe basics](frappe-basics.md) |
| understand Frappe itself, in full | [Frappe Framework](frappe-framework.md) |
| plan parity work from the deep audit | [Audit checklist](frappe-checklist.md) |
| know what Frappe features work | [Frappe compatibility](frappe-compat.md) |
| compare every tier/feature in one place (Rust Anything cross-check) | [All-tiers parity matrix](parity-matrix.md) |
| learn Frappe from its official docs, mapped to doktype | [Frappe knowledge base](frappe-kb.md) |
| see what is next | [Roadmap](roadmap.md) |
