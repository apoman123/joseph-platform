/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The workspace row above the top bar: one tab per
 * workspace, each its own charts, intervals, indicators and grid layout.
 *
 * A click shows a workspace; a double-click (or F2) renames it; a middle
 * click, the close button or Delete closes it (never the last one);
 * dragging a tab moves it. The context menu also duplicates, closes the
 * others and reopens the last closed one. Arrow keys, Home and End move
 * between tabs. The `+` button opens a new workspace.
 */

'use client';
import {
  MAX_WORKSPACE_NAME,
  NUMBERED_WORKSPACES,
  type WorkspaceSetAction,
} from '@joseph/terminal-shell';
import {Plus, X} from 'lucide-react';
import {
  useEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactElement,
} from 'react';
import {useTranslation} from 'react-i18next';
import {newWorkspaceId} from '../features/shell/workspaces-feature';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';
import {useShortcutLabels, withShortcut} from './shortcuts';

/** An open workspace context menu. */
interface TabMenu {
  /** Workspace the menu acts on. */
  workspaceId: string;
  /** Left edge in viewport pixels. */
  x: number;
  /** Top edge in viewport pixels. */
  y: number;
}

/**
 * Renders the workspace row.
 * @return Toolbar with the workspace tab list.
 */
export function WorkspaceTabs(): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const {set, closed} = useStore(runtime.workspaces);
  const shortcut = useShortcutLabels();
  const [renaming, setRenaming] = useState<string | null>(null);
  const [menu, setMenu] = useState<TabMenu | null>(null);
  const dragged = useRef<number | null>(null);
  const [dropAt, setDropAt] = useState<number | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const activeTab = useRef<HTMLButtonElement>(null);
  const act = (action: WorkspaceSetAction) =>
    void runtime.dispatchWorkspaces(action);
  const count = set.workspaces.length;

  useEffect(() => {
    activeTab.current?.scrollIntoView?.({block: 'nearest', inline: 'nearest'});
  }, [set.active_workspace_id]);

  useEffect(() => {
    if (!menu) return;
    menuRef.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    const close = (event: Event) => {
      if (event instanceof KeyboardEvent && event.key !== 'Escape') return;
      if (
        event instanceof PointerEvent &&
        menuRef.current?.contains(event.target as Node)
      ) {
        return;
      }
      setMenu(null);
    };
    window.addEventListener('keydown', close);
    window.addEventListener('pointerdown', close);
    return () => {
      window.removeEventListener('keydown', close);
      window.removeEventListener('pointerdown', close);
    };
  }, [menu]);

  /**
   * Moves keyboard focus to a tab and shows its workspace.
   * @param index Index of the tab.
   */
  const focusTab = (index: number) => {
    const target = set.workspaces[index];
    if (!target) return;
    act({type: 'activate', workspaceId: target.workspace_id});
    document.getElementById(`workspace-tab-${target.workspace_id}`)?.focus();
  };

  /**
   * Handles the tab list keys.
   * @param event Key event on a tab.
   * @param index Index of the tab.
   * @param workspaceId Workspace of the tab.
   */
  const onTabKey = (
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
    workspaceId: string
  ) => {
    let target: number | null = null;
    if (event.key === 'ArrowRight') target = (index + 1) % count;
    else if (event.key === 'ArrowLeft') target = (index - 1 + count) % count;
    else if (event.key === 'Home') target = 0;
    else if (event.key === 'End') target = count - 1;
    else if (event.key === 'F2') setRenaming(workspaceId);
    else if (event.key === 'Delete') act({type: 'close', workspaceId});
    else return;
    event.preventDefault();
    event.stopPropagation();
    if (target !== null) focusTab(target);
  };

  const menuFor = menu
    ? set.workspaces.find(w => w.workspace_id === menu.workspaceId)
    : undefined;
  return (
    <div className="workspace-bar" data-testid="workspace-bar">
      <div
        className="workspace-bar__scroll"
        style={{gridTemplateColumns: `repeat(${count}, max-content)`}}
        onWheel={event => {
          // A vertical wheel scrolls the row sideways.
          if (event.deltaY !== 0) {
            event.currentTarget.scrollLeft += event.deltaY;
          }
        }}
      >
        <div
          className="workspace-bar__list"
          role="tablist"
          aria-label={t('Workspaces')}
        >
          {set.workspaces.map((workspace, index) => {
            const active = workspace.workspace_id === set.active_workspace_id;
            const key =
              index < NUMBERED_WORKSPACES
                ? shortcut(`workspace.switch.${index + 1}`)
                : undefined;
            return (
              <button
                key={workspace.workspace_id}
                ref={active ? activeTab : undefined}
                id={`workspace-tab-${workspace.workspace_id}`}
                type="button"
                role="tab"
                className={`workspace-bar__tab ${active ? 'workspace-bar__tab--active' : ''} ${dropAt === index ? 'workspace-bar__tab--drop' : ''}`}
                style={{gridColumn: index + 1, gridRow: 1}}
                aria-selected={active}
                tabIndex={active ? 0 : -1}
                title={withShortcut(workspace.name, key)}
                data-testid={`workspace-tab-${index}`}
                draggable={renaming === null}
                onClick={() =>
                  void act({
                    type: 'activate',
                    workspaceId: workspace.workspace_id,
                  })
                }
                onDoubleClick={() => void setRenaming(workspace.workspace_id)}
                onMouseDown={event => {
                  // A middle press would start autoscroll.
                  if (event.button === 1) event.preventDefault();
                }}
                onAuxClick={event => {
                  if (event.button !== 1) return;
                  event.preventDefault();
                  act({type: 'close', workspaceId: workspace.workspace_id});
                }}
                onContextMenu={event => {
                  event.preventDefault();
                  setMenu({
                    workspaceId: workspace.workspace_id,
                    x: event.clientX,
                    y: event.clientY,
                  });
                }}
                onKeyDown={event =>
                  void onTabKey(event, index, workspace.workspace_id)
                }
                onDragStart={event => {
                  dragged.current = index;
                  event.dataTransfer.effectAllowed = 'move';
                  event.dataTransfer.setData('text/plain', String(index));
                }}
                onDragOver={event => {
                  if (dragged.current === null) return;
                  event.preventDefault();
                  event.dataTransfer.dropEffect = 'move';
                  setDropAt(index);
                }}
                onDragLeave={() =>
                  void setDropAt(current =>
                    current === index ? null : current
                  )
                }
                onDrop={event => {
                  event.preventDefault();
                  const from = dragged.current;
                  dragged.current = null;
                  setDropAt(null);
                  if (from !== null) act({type: 'move', from, to: index});
                }}
                onDragEnd={() => {
                  dragged.current = null;
                  setDropAt(null);
                }}
              >
                <span>{workspace.name}</span>
              </button>
            );
          })}
        </div>
        {/* Close buttons and the rename field share the tabs' grid cells
            but stay outside the ARIA tab list. */}
        {set.workspaces.map((workspace, index) => (
          <button
            key={workspace.workspace_id}
            type="button"
            className="workspace-bar__close"
            style={{gridColumn: index + 1, gridRow: 1}}
            aria-label={t('Close workspace {{name}}', {name: workspace.name})}
            title={t('Close {{name}}', {name: workspace.name})}
            disabled={count === 1}
            onClick={() =>
              void act({type: 'close', workspaceId: workspace.workspace_id})
            }
          >
            <X size={12} aria-hidden="true" />
          </button>
        ))}
        {set.workspaces.map((workspace, index) =>
          renaming === workspace.workspace_id ? (
            <RenameField
              key={workspace.workspace_id}
              column={index + 1}
              name={workspace.name}
              onDone={name => {
                setRenaming(null);
                if (name !== null) {
                  act({
                    type: 'rename',
                    workspaceId: workspace.workspace_id,
                    name,
                  });
                }
                document
                  .getElementById(`workspace-tab-${workspace.workspace_id}`)
                  ?.focus();
              }}
            />
          ) : null
        )}
      </div>
      <button
        type="button"
        className="j-btn j-btn--ghost j-btn--icon workspace-bar__add"
        aria-label={t('New workspace')}
        title={withShortcut(t('New workspace'), shortcut('workspace.new'))}
        onClick={() => void act({type: 'new', workspaceId: newWorkspaceId()})}
      >
        <Plus size={15} aria-hidden="true" />
      </button>
      {menu && menuFor && (
        <div
          ref={menuRef}
          className="j-menu workspace-bar__menu"
          role="menu"
          aria-label={t('Workspace {{name}}', {name: menuFor.name})}
          style={{left: menu.x, top: menu.y}}
        >
          {(
            [
              ['Rename', () => void setRenaming(menuFor.workspace_id), false],
              [
                'Duplicate',
                () =>
                  void act({
                    type: 'duplicate',
                    workspaceId: menuFor.workspace_id,
                    newId: newWorkspaceId(),
                  }),
                false,
              ],
              [
                'Close',
                () =>
                  void act({type: 'close', workspaceId: menuFor.workspace_id}),
                count === 1,
              ],
              [
                'Close others',
                () =>
                  void act({
                    type: 'closeOthers',
                    workspaceId: menuFor.workspace_id,
                  }),
                count === 1,
              ],
              [
                'Reopen closed workspace',
                () => void act({type: 'reopen'}),
                closed.length === 0,
              ],
            ] as const
          ).map(([label, run, disabled]) => (
            <button
              key={label}
              type="button"
              role="menuitem"
              className="j-menu__item"
              disabled={disabled}
              onClick={() => {
                setMenu(null);
                run();
              }}
            >
              {t(label)}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/**
 * Renders the name field that replaces a tab while it is renamed: Enter
 * or leaving the field keeps the name, Escape cancels.
 * @param props Grid column, current name and the done callback (null when
 *     cancelled).
 * @return Input element.
 */
function RenameField({
  column,
  name,
  onDone,
}: {
  column: number;
  name: string;
  onDone: (name: string | null) => void;
}): ReactElement {
  const {t} = useTranslation('shell');
  const field = useRef<HTMLInputElement>(null);
  const done = useRef(false);
  useEffect(() => {
    field.current?.focus();
    field.current?.select();
  }, []);
  const finish = (value: string | null) => {
    if (done.current) return;
    done.current = true;
    onDone(value);
  };
  return (
    <input
      ref={field}
      className="j-input workspace-bar__rename"
      style={{gridColumn: column, gridRow: 1}}
      aria-label={t('Workspace name')}
      defaultValue={name}
      maxLength={MAX_WORKSPACE_NAME}
      onKeyDown={event => {
        event.stopPropagation();
        if (event.key === 'Enter') finish(event.currentTarget.value);
        else if (event.key === 'Escape') finish(null);
      }}
      onBlur={event => void finish(event.currentTarget.value)}
    />
  );
}
