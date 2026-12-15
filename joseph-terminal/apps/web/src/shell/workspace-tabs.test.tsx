/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests of the workspace tab row: activation,
 * renaming, closing (button, middle click, Delete, never the last one),
 * adding, keyboard navigation, the context menu, drag reordering and
 * sideways wheel scrolling (jsdom).
 */

import {fireEvent, render, screen, waitFor} from '@testing-library/react';
import {describe, expect, it} from 'vitest';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {RuntimeProvider} from './runtime-context';
import {WorkspaceTabs} from './workspace-tabs';

/** DEMO configuration. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/**
 * Creates and activates a DEMO runtime.
 * @return Runtime.
 */
async function demoRuntime(): Promise<TerminalRuntime> {
  window.localStorage.clear();
  const runtime = createRuntime(composeFeatures, DEMO);
  await runtime.registry.activateAll();
  return runtime;
}

/**
 * Renders the tab row above a runtime.
 * @param runtime Runtime.
 * @return Render result.
 */
function renderTabs(runtime: TerminalRuntime) {
  return render(
    <RuntimeProvider runtime={runtime}>
      <WorkspaceTabs />
    </RuntimeProvider>
  );
}

/**
 * Appends a workspace with the given id and shows it.
 * @param runtime Runtime.
 * @param workspaceId New workspace id.
 */
function addWorkspace(runtime: TerminalRuntime, workspaceId: string): void {
  runtime.dispatchWorkspaces({type: 'new', workspaceId});
}

/**
 * Builds the minimal data transfer object the drag handlers touch.
 * @return Data transfer mock.
 */
function dataTransfer(): {
  setData: (format: string, value: string) => void;
  effectAllowed: string;
  dropEffect: string;
} {
  return {
    setData: () => undefined,
    effectAllowed: 'none',
    dropEffect: 'none',
  };
}

describe('WorkspaceTabs', () => {
  it('shows one tab per workspace and marks the active one', async () => {
    const runtime = await demoRuntime();
    renderTabs(runtime);
    const tabs = screen.getAllByRole('tab');
    const {set} = runtime.workspaces.get();
    expect(tabs).toHaveLength(set.workspaces.length);
    const active = tabs.find(
      tab => tab.getAttribute('aria-selected') === 'true'
    );
    expect(active?.id).toBe(`workspace-tab-${set.active_workspace_id}`);
  });

  it('activates another workspace on click', async () => {
    const runtime = await demoRuntime();
    addWorkspace(runtime, 'ws-b');
    renderTabs(runtime);
    const tabs = screen.getAllByRole('tab');
    fireEvent.click(tabs[0] as HTMLElement);
    expect(runtime.workspaces.get().set.active_workspace_id).toBe(
      runtime.workspaces.get().set.workspaces[0]?.workspace_id
    );
    fireEvent.click(tabs[1] as HTMLElement);
    await waitFor(
      () =>
        void expect(runtime.workspaces.get().set.active_workspace_id).toBe(
          'ws-b'
        )
    );
  });

  it('renames with F2 and Enter, Escape and double click', async () => {
    const runtime = await demoRuntime();
    renderTabs(runtime);
    const first = screen.getAllByRole('tab')[0] as HTMLElement;
    const original = runtime.workspaces.get().set.workspaces[0]?.name;
    fireEvent.keyDown(first, {key: 'F2'});
    const field = screen.getByLabelText('Workspace name');
    fireEvent.change(field, {target: {value: 'Renamed'}});
    fireEvent.keyDown(field, {key: 'Enter'});
    await waitFor(
      () =>
        void expect(runtime.workspaces.get().set.workspaces[0]?.name).toBe(
          'Renamed'
        )
    );
    fireEvent.keyDown(first, {key: 'F2'});
    const cancel = screen.getByLabelText('Workspace name');
    fireEvent.change(cancel, {target: {value: 'Nope'}});
    fireEvent.keyDown(cancel, {key: 'Escape'});
    await waitFor(
      () => void expect(screen.queryByLabelText('Workspace name')).toBeNull()
    );
    expect(runtime.workspaces.get().set.workspaces[0]?.name).toBe('Renamed');
    fireEvent.doubleClick(screen.getAllByRole('tab')[0] as HTMLElement);
    const blurred = screen.getByLabelText('Workspace name');
    fireEvent.change(blurred, {target: {value: 'Blurred'}});
    fireEvent.blur(blurred);
    await waitFor(
      () =>
        void expect(runtime.workspaces.get().set.workspaces[0]?.name).toBe(
          'Blurred'
        )
    );
    expect(original).toBeTruthy();
  });

  it('adds a workspace with the plus button', async () => {
    const runtime = await demoRuntime();
    renderTabs(runtime);
    const before = screen.getAllByRole('tab').length;
    fireEvent.click(screen.getByLabelText('New workspace'));
    await waitFor(
      () => void expect(screen.getAllByRole('tab')).toHaveLength(before + 1)
    );
  });

  it('closes by button, middle click and Delete, never the last one', async () => {
    const runtime = await demoRuntime();
    addWorkspace(runtime, 'ws-b');
    renderTabs(runtime);
    const names = runtime.workspaces.get().set.workspaces.map(row => row.name);
    fireEvent.click(screen.getByLabelText(`Close workspace ${names[1]}`));
    await waitFor(
      () => void expect(screen.getAllByRole('tab')).toHaveLength(1)
    );
    expect(screen.getByLabelText(`Close workspace ${names[0]}`)).toBeDisabled();
    // The last workspace survives a Delete key press.
    fireEvent.keyDown(screen.getAllByRole('tab')[0] as HTMLElement, {
      key: 'Delete',
    });
    expect(screen.getAllByRole('tab')).toHaveLength(1);
    addWorkspace(runtime, 'ws-c');
    await waitFor(
      () => void expect(screen.getAllByRole('tab')).toHaveLength(2)
    );
    const second = screen.getAllByRole('tab')[1] as HTMLElement;
    fireEvent(second, new MouseEvent('auxclick', {bubbles: true, button: 1}));
    await waitFor(
      () => void expect(screen.getAllByRole('tab')).toHaveLength(1)
    );
  });

  it('moves between tabs with the arrow keys, Home and End', async () => {
    const runtime = await demoRuntime();
    addWorkspace(runtime, 'ws-b');
    addWorkspace(runtime, 'ws-c');
    renderTabs(runtime);
    const tabs = screen.getAllByRole('tab');
    const ids = runtime.workspaces
      .get()
      .set.workspaces.map(row => row.workspace_id);
    fireEvent.keyDown(tabs[0] as HTMLElement, {key: 'ArrowRight'});
    expect(runtime.workspaces.get().set.active_workspace_id).toBe(ids[1]);
    fireEvent.keyDown(tabs[1] as HTMLElement, {key: 'ArrowLeft'});
    expect(runtime.workspaces.get().set.active_workspace_id).toBe(ids[0]);
    fireEvent.keyDown(tabs[0] as HTMLElement, {key: 'End'});
    expect(runtime.workspaces.get().set.active_workspace_id).toBe(ids[2]);
    fireEvent.keyDown(tabs[2] as HTMLElement, {key: 'Home'});
    expect(runtime.workspaces.get().set.active_workspace_id).toBe(ids[0]);
  });

  it('duplicates, closes others and reopens from the context menu', async () => {
    const runtime = await demoRuntime();
    addWorkspace(runtime, 'ws-b');
    renderTabs(runtime);
    const first = screen.getAllByRole('tab')[0] as HTMLElement;
    fireEvent.contextMenu(first, {clientX: 10, clientY: 20});
    fireEvent.click(screen.getByRole('menuitem', {name: 'Duplicate'}));
    await waitFor(
      () => void expect(screen.getAllByRole('tab')).toHaveLength(3)
    );
    fireEvent.contextMenu(screen.getAllByRole('tab')[0] as HTMLElement, {
      clientX: 10,
      clientY: 20,
    });
    fireEvent.click(screen.getByRole('menuitem', {name: 'Close others'}));
    await waitFor(
      () => void expect(screen.getAllByRole('tab')).toHaveLength(1)
    );
    expect(runtime.workspaces.get().closed).toHaveLength(2);
    fireEvent.contextMenu(screen.getAllByRole('tab')[0] as HTMLElement, {
      clientX: 10,
      clientY: 20,
    });
    fireEvent.click(
      screen.getByRole('menuitem', {name: 'Reopen closed workspace'})
    );
    await waitFor(
      () => void expect(screen.getAllByRole('tab')).toHaveLength(2)
    );
  });

  it('reorders tabs by dragging', async () => {
    const runtime = await demoRuntime();
    addWorkspace(runtime, 'ws-b');
    addWorkspace(runtime, 'ws-c');
    renderTabs(runtime);
    const before = runtime.workspaces
      .get()
      .set.workspaces.map(row => row.workspace_id);
    const tabs = screen.getAllByRole('tab');
    fireEvent.dragStart(tabs[0] as HTMLElement, {dataTransfer: dataTransfer()});
    fireEvent.dragOver(tabs[2] as HTMLElement, {dataTransfer: dataTransfer()});
    fireEvent.drop(tabs[2] as HTMLElement, {dataTransfer: dataTransfer()});
    await waitFor(() => {
      const after = runtime.workspaces
        .get()
        .set.workspaces.map(row => row.workspace_id);
      expect(after).toEqual([before[1], before[2], before[0]]);
    });
  });

  it('scrolls the row sideways with a vertical wheel', async () => {
    const runtime = await demoRuntime();
    renderTabs(runtime);
    const scroller = document.querySelector('.workspace-bar__scroll');
    expect(scroller).not.toBeNull();
    fireEvent.wheel(scroller as Element, {deltaY: 40});
    expect((scroller as HTMLElement).scrollLeft).toBe(40);
  });
});
