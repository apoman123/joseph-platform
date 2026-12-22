/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Left vertical drawing toolbar built from the tool registry.
 *
 * Every control is a labelled button; armed tools and toggles report their
 * state through `aria-pressed`. Pressing a group icon with several tools
 * (`aria-haspopup="menu"`, `aria-expanded`) opens a `role="menu"` of
 * `menuitemradio` entries; Escape or a press outside closes it. Tooltips
 * name a tool's shortcut from the keymap when it has one. The eraser,
 * measure and zoom buttons arm the pointer modes of the same names; a
 * second press returns to the pointer.
 */

'use client';
import {
  ERASER_MODE,
  MEASURE_MODE,
  ZOOM_MODE,
  type ToolGroup,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {
  Eraser,
  Eye,
  EyeOff,
  Lock,
  LockOpen,
  Magnet,
  PencilLine,
  Trash2,
  MousePointer2,
  LayoutGrid,
  Redo2,
  Ruler,
  Undo2,
  Star,
  ZoomIn,
  type LucideIcon,
} from 'lucide-react';
import {useEffect, useRef, useState, type ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import {Icon} from './icons';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';
import {DRAWING_FAVORITES, favoriteDrawings} from './drawing-favorites';
import {TOOLBAR_FIRST_PARTY_IDS} from '@joseph/drawing-tools';
import {useShortcutLabels, withShortcut} from './shortcuts';

/**
 * Subscribes the component to the tool registry.
 * @return Registered tools in registration order.
 */
function useTools(): ToolPlugin[] {
  const runtime = useRuntime();
  const [tools, setTools] = useState(() => runtime.tools.list());
  useEffect(() => {
    setTools(runtime.tools.list());
    return runtime.tools.subscribe(() => void setTools(runtime.tools.list()));
  }, [runtime]);
  return tools;
}

/** Group names used in flyout labels. */
const GROUP_NAMES: Readonly<Record<ToolGroup, string>> = {
  lines: 'Lines',
  shapes: 'Shapes',
  fibonacci: 'Fibonacci',
  gann: 'Gann',
  patterns: 'Patterns',
  trading: 'Positions',
  measure: 'Measure',
  studies: 'Engine studies',
  annotation: 'Annotations',
};

/** Pointer mode buttons: mode, label and icon. */
const POINTER_MODE_BUTTONS: Readonly<
  Record<string, {label: string; icon: LucideIcon}>
> = {
  [ERASER_MODE]: {label: 'Eraser', icon: Eraser},
  [MEASURE_MODE]: {label: 'Measure', icon: Ruler},
  [ZOOM_MODE]: {label: 'Zoom in', icon: ZoomIn},
};

/** Storage key of the last tool picked per group (JSON object). */
const GROUP_STORAGE_KEY = 'joseph.drawbar.groups';

/**
 * Groups tools by their category, preserving first registration order.
 * @param tools Registered tools.
 * @return Groups with their tools.
 */
export function groupTools(
  tools: readonly ToolPlugin[]
): Array<{group: ToolGroup; tools: ToolPlugin[]}> {
  const groups: Array<{group: ToolGroup; tools: ToolPlugin[]}> = [];
  for (const tool of tools) {
    const existing = groups.find(entry => entry.group === tool.manifest.group);
    if (existing) existing.tools.push(tool);
    else groups.push({group: tool.manifest.group, tools: [tool]});
  }
  return groups;
}

/**
 * Returns the command that arms a tool.
 * @param tool Tool plugin.
 * @return Command id, `drawing.tool.<tool id>`.
 */
function toolCommand(tool: ToolPlugin): string {
  return `drawing.tool.${tool.manifest.id}`;
}

/** Flyout of one tool group. */
interface FlyoutProps {
  /** Group. */
  group: ToolGroup;
  /** Tools of the group. */
  tools: readonly ToolPlugin[];
  /** Armed tool id, or null for the pointer. */
  activeTool: string | null;
  /** Tool displayed on the group button. */
  selectedTool: ToolPlugin;
  /** User-selected stable favorite tool IDs. */
  favorites: readonly string[];
  /** Toggles a favorite without arming the tool or closing the menu. */
  onFavorite: (toolId: string) => void;
  /** Arms a tool. */
  onPick: (tool: ToolPlugin) => void;
}

/**
 * Renders the group icon that opens its tool list beside the toolbar.
 * @param props Props.
 * @return Flyout trigger and panel.
 */
function GroupFlyout({
  group,
  tools,
  activeTool,
  selectedTool,
  favorites,
  onFavorite,
  onPick,
}: FlyoutProps): ReactElement {
  const {t} = useTranslation('shell');
  const shortcut = useShortcutLabels();
  const [position, setPosition] = useState<{left: number; top: number} | null>(
    null
  );
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!position) return;
    const close = (event: Event) => {
      if (event instanceof KeyboardEvent && event.key !== 'Escape') return;
      // Presses on the panel or its trigger (which toggles) keep it open.
      if (
        event instanceof PointerEvent &&
        (panel.current?.contains(event.target as Node) ||
          trigger.current?.contains(event.target as Node))
      ) {
        return;
      }
      setPosition(null);
    };
    document.addEventListener('pointerdown', close);
    document.addEventListener('keydown', close);
    return () => {
      document.removeEventListener('pointerdown', close);
      document.removeEventListener('keydown', close);
    };
  }, [position]);
  return (
    <>
      <button
        ref={trigger}
        type="button"
        className="drawbar__btn"
        aria-label={t('{{group}} drawing tools', {
          group: t(GROUP_NAMES[group]),
        })}
        title={t('Choose {{group}} drawing tool', {
          group: t(GROUP_NAMES[group]).toLowerCase(),
        })}
        aria-pressed={activeTool === selectedTool.manifest.id}
        aria-haspopup="menu"
        aria-expanded={position !== null}
        data-testid={`tool-group-${group}`}
        onClick={() => {
          // The flyout is fixed-positioned beside the trigger, so the
          // scrolling toolbar cannot clip it.
          const rect = trigger.current?.getBoundingClientRect();
          setPosition(
            position || !rect ? null : {left: rect.right + 6, top: rect.top - 4}
          );
        }}
      >
        <Icon name={selectedTool.manifest.icon} />
      </button>
      {position && (
        <div
          ref={panel}
          className="drawbar__flyout j-menu"
          role="menu"
          aria-label={t('{{group}} tools', {group: t(GROUP_NAMES[group])})}
          style={{left: position.left, top: position.top}}
        >
          {tools.map(tool => (
            <div
              key={tool.manifest.id}
              role="none"
              className="drawbar__favorite-row"
            >
              <button
                type="button"
                role="menuitemradio"
                aria-checked={activeTool === tool.manifest.id}
                className="j-menu__item drawbar__option"
                data-testid={`tool-option-${tool.manifest.id}`}
                onClick={() => {
                  onPick(tool);
                  setPosition(null);
                }}
              >
                <Icon name={tool.manifest.icon} size={16} />
                <span>{tool.manifest.displayName}</span>
                {shortcut(toolCommand(tool)) && (
                  <kbd>{shortcut(toolCommand(tool))}</kbd>
                )}
              </button>
              <button
                type="button"
                role="menuitemcheckbox"
                aria-label={t('Favorite {{name}}', {
                  name: tool.manifest.displayName,
                })}
                aria-checked={favorites.includes(tool.manifest.id)}
                className="j-btn j-btn--ghost j-btn--icon"
                onClick={() => void onFavorite(tool.manifest.id)}
              >
                <Star
                  size={15}
                  aria-hidden="true"
                  fill={
                    favorites.includes(tool.manifest.id)
                      ? 'currentColor'
                      : 'none'
                  }
                />
              </button>
            </div>
          ))}
        </div>
      )}
    </>
  );
}

/**
 * Renders the drawing toolbar for the active chart.
 * @return Navigation element.
 */
export function DrawingToolbar(): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const shortcut = useShortcutLabels();
  const registered = useTools().filter(tool => !tool.manifest.hidden);
  // With the reference tools installed the toolbar offers them, the
  // first-party tools that replaced reference kinds and the engine-backed
  // tools; the other first-party tools stay reachable by shortcut.
  const tools = registered.some(tool =>
    tool.manifest.id.startsWith('reference.')
  )
    ? registered.filter(
        tool =>
          tool.manifest.id.startsWith('reference.') ||
          TOOLBAR_FIRST_PARTY_IDS.has(tool.manifest.id) ||
          tool.seriesRequest !== undefined
      )
    : registered;
  const activeTool = useStore(runtime.drawing.activeTool);
  const magnet = useStore(runtime.drawing.magnet);
  const hideAll = useStore(runtime.drawing.hideAll);
  const lockAll = useStore(runtime.drawing.lockAll);
  const stayInDrawing = useStore(runtime.drawing.stayInDrawing);
  const [removeMenu, setRemoveMenu] = useState(false);
  const [removePosition, setRemovePosition] = useState({left: 0, top: 0});
  useStore(runtime.drawing.revision);
  const selection = useStore(runtime.selection);
  const workspace = useStore(runtime.workspace);
  const favorites = favoriteDrawings(
    (workspace.panels as Record<string, unknown> | undefined)?.[
      DRAWING_FAVORITES
    ]
  );
  const toggleFavorite = (id: string) =>
    void runtime.dispatch({
      type: 'setPanel',
      featureId: DRAWING_FAVORITES,
      state: {
        ...favorites,
        tools: favorites.tools.includes(id)
          ? favorites.tools.filter(tool => tool !== id)
          : [...favorites.tools, id],
      },
    });
  const store = runtime.drawing.stores.get(selection.chartId);
  const drawings = store?.get().drawings ?? [];
  const run = (id: string) =>
    void runtime.commands.execute(id).catch(() => undefined);
  useEffect(() => {
    if (!removeMenu) return;
    const close = (event: Event) => {
      if (event instanceof KeyboardEvent && event.key !== 'Escape') return;
      if (
        event instanceof PointerEvent &&
        (event.target as Element | null)?.closest?.('.drawbar__remove')
      ) {
        return;
      }
      setRemoveMenu(false);
    };
    document.addEventListener('pointerdown', close);
    document.addEventListener('keydown', close);
    return () => {
      document.removeEventListener('pointerdown', close);
      document.removeEventListener('keydown', close);
    };
  }, [removeMenu]);
  const [chosen, setChosen] = useState<Record<string, string>>(() => {
    try {
      const raw = runtime.storage.getItem(GROUP_STORAGE_KEY);
      const parsed: unknown = raw ? JSON.parse(raw) : {};
      // Values are only compared with tool ids, so a wrong saved value
      // matches nothing.
      return parsed && typeof parsed === 'object'
        ? (parsed as Record<string, string>)
        : {};
    } catch {
      // Unreadable saved state: start with each group's first tool.
      return {};
    }
  });
  const pick = (tool: ToolPlugin) => {
    const next = {...chosen, [tool.manifest.group]: tool.manifest.id};
    setChosen(next);
    runtime.storage.setItem(GROUP_STORAGE_KEY, JSON.stringify(next));
    run(`drawing.tool.${tool.manifest.id}`);
  };
  /**
   * Renders the button of a pointer mode.
   * @param mode Pointer mode id.
   * @return Button.
   */
  const modeButton = (mode: string) => {
    const {label, icon: ModeIcon} = POINTER_MODE_BUTTONS[mode] ?? {
      label: mode,
      icon: Ruler,
    };
    return (
      <button
        type="button"
        className="drawbar__btn"
        aria-label={t(label)}
        title={withShortcut(t(label), shortcut(`drawing.tool.${mode}`))}
        aria-pressed={activeTool === mode}
        data-testid={`tool-${mode}`}
        onClick={() => void run(`drawing.tool.${mode}`)}
      >
        <ModeIcon size={18} aria-hidden="true" />
      </button>
    );
  };
  if (
    workspace.charts.find(chart => chart.chart_id === selection.chartId)
      ?.view_type === 'heatmap'
  ) {
    return (
      <nav className="drawbar" aria-label={t('Heatmap controls')}>
        <span title={t('Select a stock tile to open its candle chart')}>
          <LayoutGrid size={18} aria-hidden="true" />
        </span>
      </nav>
    );
  }
  return (
    <nav className="drawbar" aria-label={t('Drawing tools')}>
      <button
        type="button"
        className="drawbar__btn"
        aria-label={t('Pointer')}
        title={t('Pointer (Esc)')}
        aria-pressed={activeTool === null}
        onClick={() => void run('drawing.pointer')}
      >
        <MousePointer2 size={18} aria-hidden="true" />
      </button>
      {modeButton(ERASER_MODE)}
      {groupTools(tools)
        .sort(
          (a, b) =>
            [
              'lines',
              'fibonacci',
              'gann',
              'patterns',
              'shapes',
              'annotation',
              'trading',
              'measure',
              'studies',
            ].indexOf(a.group) -
            [
              'lines',
              'fibonacci',
              'gann',
              'patterns',
              'shapes',
              'annotation',
              'trading',
              'measure',
              'studies',
            ].indexOf(b.group)
        )
        .map(({group, tools: members}) => {
          const armed = members.find(t => t.manifest.id === activeTool);
          const tool =
            armed ??
            members.find(t => t.manifest.id === chosen[group]) ??
            members[0];
          if (!tool) return null;
          return (
            <div key={group} className="drawbar__group">
              <span className="drawbar__sep" aria-hidden="true" />
              <div className="drawbar__slot">
                {members.length === 1 ? (
                  <button
                    type="button"
                    className="drawbar__btn"
                    aria-label={tool.manifest.displayName}
                    title={withShortcut(
                      tool.manifest.displayName,
                      shortcut(toolCommand(tool))
                    )}
                    aria-pressed={activeTool === tool.manifest.id}
                    data-testid={`tool-${tool.manifest.id}`}
                    onClick={() => void pick(tool)}
                  >
                    <Icon name={tool.manifest.icon} />
                  </button>
                ) : (
                  <GroupFlyout
                    group={group}
                    tools={members}
                    activeTool={activeTool}
                    selectedTool={tool}
                    favorites={favorites.tools}
                    onFavorite={toggleFavorite}
                    onPick={pick}
                  />
                )}
              </div>
            </div>
          );
        })}
      <span className="drawbar__sep" aria-hidden="true" />
      {modeButton(MEASURE_MODE)}
      {modeButton(ZOOM_MODE)}
      <span className="drawbar__sep" aria-hidden="true" />
      <button
        type="button"
        className="drawbar__btn"
        aria-label={t('Undo')}
        title={t('Undo (Ctrl + Z)')}
        disabled={!store?.canUndo()}
        data-testid="undo"
        onClick={() => void run('drawing.undo')}
      >
        <Undo2 size={18} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="drawbar__btn"
        aria-label={t('Redo')}
        title={t('Redo (Ctrl + Shift + Z)')}
        disabled={!store?.canRedo()}
        data-testid="redo"
        onClick={() => void run('drawing.redo')}
      >
        <Redo2 size={18} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="drawbar__btn"
        aria-label={t('Magnet snapping to candles')}
        title={t(
          'Magnet: snap to open, high, low or close (hold Alt to invert)'
        )}
        aria-pressed={magnet}
        onClick={() => void run('drawing.magnet')}
      >
        <Magnet size={18} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="drawbar__btn"
        aria-label={t('Stay in drawing mode')}
        title={t('Stay in drawing mode: keep the tool after each drawing')}
        aria-pressed={stayInDrawing}
        data-testid="stay-in-drawing"
        onClick={() => void run('drawing.stay-in-drawing.toggle')}
      >
        <PencilLine size={18} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="drawbar__btn"
        aria-label={t('Lock all drawings')}
        title={
          lockAll
            ? t('Unlock all drawings (each keeps its own lock)')
            : t('Lock all drawings')
        }
        aria-pressed={lockAll}
        data-testid="lock-all"
        onClick={() => void run('drawing.lock-all.toggle')}
      >
        {lockAll ? (
          <Lock size={18} aria-hidden="true" />
        ) : (
          <LockOpen size={18} aria-hidden="true" />
        )}
      </button>
      <button
        type="button"
        className="drawbar__btn"
        aria-label={t('Hide all drawings')}
        title={withShortcut(
          hideAll
            ? t('Show all drawings (each keeps its own visibility)')
            : t('Hide all drawings'),
          shortcut('drawing.hide-all.toggle')
        )}
        aria-pressed={hideAll}
        data-testid="hide-all"
        onClick={() => void run('drawing.hide-all.toggle')}
      >
        {hideAll ? (
          <EyeOff size={18} aria-hidden="true" />
        ) : (
          <Eye size={18} aria-hidden="true" />
        )}
      </button>
      <div className="drawbar__remove">
        <button
          type="button"
          className="drawbar__btn"
          aria-label={t('Remove drawings')}
          title={t('Remove drawings')}
          aria-haspopup="menu"
          aria-expanded={removeMenu}
          data-testid="remove-drawings"
          onClick={event => {
            const rect = event.currentTarget.getBoundingClientRect();
            setRemovePosition({left: rect.right + 6, top: rect.top - 4});
            setRemoveMenu(open => !open);
          }}
        >
          <Trash2 size={18} aria-hidden="true" />
        </button>
        {removeMenu && (
          <div
            className="drawbar__flyout j-menu"
            role="menu"
            aria-label={t('Remove')}
            style={removePosition}
          >
            <button
              type="button"
              role="menuitem"
              className="j-menu__item"
              disabled={drawings.length === 0}
              data-testid="remove-all-drawings"
              onClick={() => {
                setRemoveMenu(false);
                run('drawing.remove-all');
              }}
            >
              {drawings.length === 1
                ? t('Remove {{count}} drawing', {count: drawings.length})
                : t('Remove {{count}} drawings', {count: drawings.length})}
            </button>
          </div>
        )}
      </div>
    </nav>
  );
}
