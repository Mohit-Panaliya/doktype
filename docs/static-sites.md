# Static sites (web edition)

The **web edition** (`doktype-web`) is doktype's static-site framework: one
tiny binary that serves a prebuilt site directory as fast as possible at the
lowest possible memory cost. It is built for landing pages and
client-rendered experiences — including WebGL/Three.js scenes — where the
server's whole job is to get HTML, JS, WASM and 3D assets to the browser
instantly and get out of the way.

Measured on Linux (release `tiny` profile, 200-connection load):

| | |
| --- | --- |
| Binary | 487 KiB (single file, no runtime deps) |
| Idle RSS | **2.1 MiB** |
| Peak RSS under load | 7.1 MiB |
| Boot to first response | ~5 ms |

For scale: that idle footprint is below the bare hello-world servers in
[Stack comparison](stack-comparison.md); the full doktype server idles at
~57 MiB because it also carries the DocType engine and database.

## Quick start

Build your site with whatever you already use (Vite, esbuild, plain files —
doktype-web serves the output directory as-is), then:

```bash
cargo build -p doktype-web --profile tiny
./target/tiny/doktype-web dist --port=8080
# …or by env: DOKTYPE_WEB_ROOT=dist PORT=8080 doktype-web
```

Seamless deployment is deliberately boring: copy the one binary and the site
directory anywhere (a $4 VPS, a container volume, CI artifact), run it, put
a TLS-terminating proxy (Caddy/nginx/Cloudflare) in front if you need HTTPS.
No config files, no database to provision or back up, no Node at runtime.

| Option | CLI | Env | Default |
| --- | --- | --- | --- |
| Site root | positional `ROOT` | `DOKTYPE_WEB_ROOT` | `sites` |
| Port | `--port=N` | `PORT` | `8080` |
| Bind address | `--host=ADDR` | `BINDING` | `0.0.0.0` |
| SPA fallback | `--spa` | `DOKTYPE_WEB_SPA=1` | off |
| COOP/COEP headers | `--coop-coep` | `DOKTYPE_WEB_COOP_COEP=1` | off |
| Help | `--help` | — | — |

CLI flags win over env vars. `doktype-web --help` prints the same table.

## Built for fast first paint

Landing pages and 3D scenes are won or lost on asset delivery, so the web
edition is optimized around how browsers actually load them:

- **Streamed bodies, `Range` support.** Files are streamed from disk (never
  loaded whole into memory) with `Accept-Ranges: bytes` and proper
  `206`/`416` handling — a 50 MB GLB or video resumes and seeks instead of
  re-downloading or spiking server memory.
- **Precompressed sidecars.** If `app.js.gz` or `app.js.br` sits next to
  `app.js` (your bundler's compression plugin emits these), doktype-web
  serves the best variant the client accepts (`br` preferred) with
  `Content-Encoding` + `Vary: Accept-Encoding`. No on-the-fly compression
  CPU or dependency — compression is a build step, delivery is free.
- **Caching that matches fingerprints.** HTML gets `no-cache` (always
  revalidate — ETags make that a cheap 304), fingerprinted assets
  (`app.Bd1Emp9h.js`, `index-DLMekTo5.js`) get
  `public, max-age=31536000, immutable`, everything else one hour. Repeat
  visits to a Three.js scene typically re-download only the HTML.
- **3D/WASM-ready MIME types.** Correct types for `glb`/`gltf`, `hdr`,
  `ktx2`, `exr`, `wasm`, `mjs`, fonts and media — loaders that sniff
  `Content-Type` (Three.js' GLTFLoader among them) work without server
  config. Enable `--coop-coep` when your scene uses multithreaded WASM or
  `SharedArrayBuffer` (cross-origin isolation):
  `Cross-Origin-Opener-Policy: same-origin` +
  `Cross-Origin-Embedder-Policy: require-corp`. Opt-in because COEP can
  block cross-origin embeds you may want.
- **HTTP basics done right.** Keep-alive, `HEAD`, `ETag`/`If-None-Match`
  304s, `X-Content-Type-Options: nosniff`, and `GET /healthz` → `ok` for
  deployment-platform probes (a real `/healthz` file in your site wins).
  `--spa` adds history-API fallback to `index.html`.

## What it deliberately is not

No SSR, no API, no database, no templating — rendering happens in the
browser or at build time, which is exactly why it can be this small and
fast. When a site grows server state (forms with persistence, auth,
per-user data), graduate it to the [lite server edition](architecture.md#editions):
same site directory serves as the Desk-embedded frontend there, and the
DocType API takes over where static files end.

## Example: a Three.js landing page

```bash
npm run build            # your toolchain emits dist/ (+ .gz/.br sidecars)
./target/tiny/doktype-web dist --port=8080 --coop-coep
curl -I localhost:8080/models/scene.glb
# HTTP/1.1 206 … (with a Range probe) — model/gltf-binary, Accept-Ranges: bytes
curl -I localhost:8080/assets/index-DLMekTo5.js
# Cache-Control: public, max-age=31536000, immutable
```

Pair with hashed output filenames (Vite/esbuild default) and precompressed
sidecars in CI, and the deployment is: ship `dist/` + one 487 KiB binary.
