/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Displays background alerts with a Stop button; it never
 * caches market data. Stop, clearing the notification or opening it tells
 * every open Joseph window to stop its alert sound.
 */

/* global self -- Browser service worker global scope. */

/** Message the app's alert host listens for (alert-host.tsx). */
const STOP_MESSAGE = 'joseph-alert-sound-stop';

/**
 * Tells every open window of this origin to stop its alert sound.
 * @return {Promise<void>} Resolves once the messages are posted.
 */
async function stopSounds() {
  const windows = await self.clients.matchAll({
    type: 'window',
    includeUncontrolled: true,
  });
  for (const client of windows) {
    client.postMessage?.({type: STOP_MESSAGE});
  }
}

self.addEventListener('install', event => {
  event.waitUntil(self.skipWaiting());
});

self.addEventListener('activate', event => {
  event.waitUntil(self.clients.claim());
});

self.addEventListener('push', event => {
  let data;
  try {
    data = event.data?.json() ?? {};
  } catch {
    data = {};
  }
  event.waitUntil(
    self.registration.showNotification(String(data.title ?? 'Joseph alert'), {
      body: String(data.body ?? 'Open Joseph to view the alert.').slice(
        0,
        1500
      ),
      tag: String(data.tag ?? 'joseph-alert'),
      icon: '/icon.svg',
      data: {url: '/'},
      actions: [{action: 'stop', title: 'Stop sound'}],
    })
  );
});

self.addEventListener('notificationclose', event => {
  event.waitUntil(stopSounds());
});

self.addEventListener('notificationclick', event => {
  event.notification.close();
  if (event.action === 'stop') {
    event.waitUntil(stopSounds());
    return;
  }
  event.waitUntil(
    (async () => {
      await stopSounds();
      const windows = await self.clients.matchAll({
        type: 'window',
        includeUncontrolled: true,
      });
      const client = windows.find(
        item => new URL(item.url).origin === self.location.origin
      );
      if (client) return client.focus();
      return self.clients.openWindow('/');
    })()
  );
});
