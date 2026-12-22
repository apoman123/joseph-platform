// SPDX-License-Identifier: MIT
/**
 * @fileoverview The desktop panel: calls the shell's commands through the
 * Tauri global API (`withGlobalTauri`) for handoff, workspace import,
 * updates, background mode and the local agent bridge.
 */

'use strict';

const {invoke} = window.__TAURI__.core;
const {listen} = window.__TAURI__.event;

/**
 * Returns the element with `id`.
 * @param {string} id Element id.
 * @return {!HTMLElement} The element.
 */
function $(id) {
  return /** @type {!HTMLElement} */ (document.getElementById(id));
}

/**
 * Shows `message` in the status line `id`, styled as an error if `isError`.
 * @param {string} id Status element id.
 * @param {string} message Text to show.
 * @param {boolean=} isError Whether the message reports a failure.
 */
function status(id, message, isError = false) {
  const element = $(id);
  element.textContent = message;
  element.classList.toggle('error', isError);
}

/**
 * Fills the settings controls from `settings`.
 * @param {!Object} settings Desktop settings from the shell.
 */
function showSettings(settings) {
  /** @type {!HTMLInputElement} */ ($('background')).checked =
    settings.background_on_close;
  /** @type {!HTMLInputElement} */ ($('auto-check')).checked =
    settings.updates.check_automatically;
  /** @type {!HTMLSelectElement} */ ($('agent-kind')).value = settings.agent.kind;
  /** @type {!HTMLInputElement} */ ($('agent-hermes-profile')).value =
    settings.agent.hermes_profile || '';
  /** @type {!HTMLInputElement} */ ($('agent-binary')).value =
    settings.agent.binary || '';
  /** @type {!HTMLInputElement} */ ($('agent-enabled')).checked =
    settings.agent.enabled;
  toggleProfileRow();
}

/**
 * Shows the Hermes profile controls only while Hermes is the tool.
 */
function toggleProfileRow() {
  const hermes = /** @type {!HTMLSelectElement} */ ($('agent-kind')).value ===
    'hermes';
  $('agent-profile-row').hidden = !hermes;
  $('agent-profile-hint').hidden = !hermes;
}

/**
 * Returns whether `name` is a valid Hermes profile name: the CLI's own
 * rule (`hermes_constants.py`'s `PROFILE_ID_RE`), checked here so a bad
 * name is reported before it is saved or passed as `-p`.
 * @param {string} name Profile name to check.
 * @return {boolean} Whether the name is valid.
 */
function isValidHermesProfile(name) {
  return /^[a-z0-9][a-z0-9_-]{0,63}$/.test(name);
}

/**
 * Returns the agent settings entered in the panel.
 * @return {!Object} Agent settings without the enabled flag.
 */
function agentSettings() {
  const binary = /** @type {!HTMLInputElement} */ ($('agent-binary')).value.trim();
  const kind = /** @type {!HTMLSelectElement} */ ($('agent-kind')).value;
  const profile = /** @type {!HTMLInputElement} */ ($('agent-hermes-profile')).value.trim();
  return {
    enabled: false,
    kind: kind,
    binary: binary || null,
    // The profile belongs to Hermes alone; other tools ignore it.
    hermes_profile: kind === 'hermes' && profile ? profile : null,
    timeout_secs: 300,
  };
}

/**
 * Saves the agent settings entered in the panel. An invalid Hermes
 * profile name blocks the save (with an error shown) instead of silently
 * dropping or keeping a different name; the shell rejects such a name at
 * run time as well.
 * @return {!Promise<void>} Resolves once the new settings are shown.
 */
async function saveAgentSettings() {
  const kind = /** @type {!HTMLSelectElement} */ ($('agent-kind')).value;
  const profile = /** @type {!HTMLInputElement} */ ($('agent-hermes-profile')).value.trim();
  if (kind === 'hermes' && profile && !isValidHermesProfile(profile)) {
    status('agent-status', 'A Hermes profile name is 1 to 64 characters: a lowercase letter or digit, then lowercase letters, digits, hyphens or underscores. Run `hermes profile list` to see your profiles.', true);
    return;
  }
  status('agent-status', '');
  showSettings(await invoke('settings_update', {agent: agentSettings()}));
}

$('send-choose').addEventListener('click', async () => {
  try {
    const file = await invoke('workspace_import');
    if (!file) return;
    const ticket = await invoke('handoff_offer', {text: file.text});
    $('send-address').textContent = ticket.address;
    $('send-code').textContent = ticket.code;
    $('send-ticket').hidden = false;
    status('send-status', 'Waiting for the other computer…');
  } catch (error) {
    status('send-status', String(error), true);
  }
});

listen('joseph-desktop://handoff-finished', event => {
  const result = event.payload;
  $('send-ticket').hidden = true;
  if (result && 'Ok' in result) {
    status('send-status', `Sent to ${result.Ok}.`);
  } else {
    status('send-status', String(result && result.Err), true);
  }
});

$('receive-form').addEventListener('submit', async event => {
  event.preventDefault();
  status('receive-status', 'Connecting…');
  try {
    const file = await invoke('handoff_receive', {
      address: /** @type {!HTMLInputElement} */ ($('receive-address')).value,
      code: /** @type {!HTMLInputElement} */ ($('receive-code')).value,
    });
    await invoke('deliver_workspace', {text: file.text});
    status('receive-status', 'Workspace received and opened in the Terminal.');
  } catch (error) {
    status('receive-status', String(error), true);
  }
});

$('import-file').addEventListener('click', async () => {
  try {
    const imported = await invoke('workspace_import_file');
    if (imported) status('import-status', 'Opened in the Terminal.');
  } catch (error) {
    status('import-status', String(error), true);
  }
});

/** Holds the version currently offered, if any. */
let offeredVersion = null;

/**
 * Shows the verified update `offer`.
 * @param {!Object} offer Update offer from the shell.
 */
function showOffer(offer) {
  offeredVersion = offer.version;
  $('update-text').textContent =
    `Version ${offer.version} is available. ${offer.notes}`;
  $('update-offer').hidden = false;
  status('update-status', 'The update is signed and verified.');
}

$('update-check').addEventListener('click', async () => {
  status('update-status', 'Checking…');
  $('update-offer').hidden = true;
  try {
    const result = await invoke('update_check');
    switch (result.status) {
      case 'not_configured':
        status('update-status', 'This build has no signed update feed.');
        break;
      case 'up_to_date':
        status('update-status', `Joseph Terminal is up to date (${result.latest}).`);
        break;
      case 'skipped':
        status('update-status', `Version ${result.version} was skipped.`);
        break;
      case 'available':
        showOffer(result.offer);
        break;
    }
  } catch (error) {
    status('update-status', String(error), true);
  }
});

$('update-install').addEventListener('click', async () => {
  try {
    const message = await invoke('update_install', {version: offeredVersion});
    status('update-status', message);
  } catch (error) {
    status('update-status', String(error), true);
  }
});

$('update-decline').addEventListener('click', async () => {
  try {
    await invoke('update_decline', {version: offeredVersion});
    $('update-offer').hidden = true;
    status('update-status', `Version ${offeredVersion} will not be offered again.`);
  } catch (error) {
    status('update-status', String(error), true);
  }
});

$('auto-check').addEventListener('change', async event => {
  const checked = /** @type {!HTMLInputElement} */ (event.target).checked;
  showSettings(
    await invoke('settings_update', {checkUpdatesAutomatically: checked})
  );
});

$('background').addEventListener('change', async event => {
  const checked = /** @type {!HTMLInputElement} */ (event.target).checked;
  showSettings(await invoke('settings_update', {backgroundOnClose: checked}));
});

for (const id of ['agent-kind', 'agent-binary']) {
  $(id).addEventListener('change', async () => {
    toggleProfileRow();
    await saveAgentSettings();
  });
}

$('agent-hermes-profile').addEventListener('change', saveAgentSettings);

$('agent-enabled').addEventListener('change', async event => {
  const checked = /** @type {!HTMLInputElement} */ (event.target).checked;
  showSettings(await invoke('agent_enable', {enabled: checked}));
});

$('agent-form').addEventListener('submit', async event => {
  event.preventDefault();
  const output = $('agent-output');
  output.textContent = 'Running…';
  try {
    const result = await invoke('agent_run', {
      prompt: /** @type {!HTMLTextAreaElement} */ ($('agent-prompt')).value,
    });
    output.textContent =
      result.stdout + (result.stderr ? `\n${result.stderr}` : '');
  } catch (error) {
    output.textContent = String(error);
  }
});

// The start-up check (automatic checks on) opens this panel with its offer.
listen('joseph-desktop://update-available', event => showOffer(event.payload));

invoke('settings_get').then(showSettings);
invoke('update_offered').then(offer => {
  if (offer) showOffer(offer);
});
