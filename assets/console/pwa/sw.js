// The Console's service worker, served as /admin/sw.js. It only installs and takes over: it handles no requests and
// stores nothing, so every page, API call and stream goes to the Host as without it, and no conversation stays on
// the device. Web Push handlers (`push`, `notificationclick`) belong here.
self.addEventListener("install", (event) => { event.waitUntil(self.skipWaiting()); });
self.addEventListener("activate", (event) => { event.waitUntil(self.clients.claim()); });
