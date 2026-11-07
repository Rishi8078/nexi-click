/* ═══════════════════════════════════════════════════════════════
   Nexi Click — Service Worker
   Network-first for static assets, network-only for WS & API.
   Bump CACHE_VERSION to invalidate all cached assets.
   ═══════════════════════════════════════════════════════════════ */

const CACHE_VERSION = 'nexi-click-v29';

/**
 * Static assets to pre-cache on install.
 * These are the core files needed for the remote to render.
 */
const PRECACHE_ASSETS = [
  '/',
  '/index.html',
  '/controller.css',
  '/help.js',
  '/controller.js',
  '/gestures/one-finger.png',
  '/gestures/two-fingers.png',
  '/manifest.json',
  '/icons/icon-192.png',
  '/icons/icon-512.png',
  '/icons/apple-touch-icon.png',
];

/* ── Install: pre-cache core assets ── */

self.addEventListener('install', (event) => {
  event.waitUntil(
    caches.open(CACHE_VERSION).then((cache) => {
      return cache.addAll(PRECACHE_ASSETS.map((url) => new Request(url, { cache: 'reload' })));
    })
  );
  // Activate immediately without waiting for existing clients to close
  self.skipWaiting();
});

/* ── Activate: purge old caches ── */

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches.keys().then((keys) => {
      return Promise.all(
        keys
          .filter((key) => key !== CACHE_VERSION)
          .map((key) => caches.delete(key))
      );
    })
  );
  // Take control of all clients immediately
  self.clients.claim();
});

/* ── Fetch: network-first for static, network-only for API/WS ── */

self.addEventListener('fetch', (event) => {
  const { request } = event;
  const url = new URL(request.url);

  // Skip non-GET requests (POST /api/switch-mode, etc.)
  if (request.method !== 'GET') return;

  // Skip WebSocket upgrade requests
  if (url.pathname === '/ws') return;

  // Skip the health endpoint — always live
  if (url.pathname === '/health') return;

  // Skip cross-origin requests (Google Fonts, etc.) — let them go to network
  if (url.origin !== self.location.origin) return;

  // Network-first: the PC is on the LAN, so fresh code is one hop away. The cache is
  // only a fallback so the app shell still opens while the PC is unreachable.
  event.respondWith(
    fetch(request, { cache: 'no-cache' })
      .then((response) => {
        if (response && response.ok) {
          const clone = response.clone();
          caches.open(CACHE_VERSION).then((cache) => cache.put(request, clone));
        }
        return response;
      })
      .catch(() => caches.match(request).then((cached) => cached || Response.error()))
  );
});
