// Skarn — Phase Z2 command registry.
//
// The canonical keyboard + palette command set (ARCHITECTURE §7.1). The
// palette lists every command except openCommandPalette (the chord that
// opens the palette, not an entry inside it). The rebindable
// pair resolves from `bootstrap.settings`; an unparseable stored string
// falls back to the default and logs a console warning — never throws.
import { canonicalKeybind, parseKeybind, type Keybind } from './keybind';
import type { Layout, SettingsView, SurfaceId } from '../../bridge/bridge';
import type { EditorCommand } from '../editor/editor-commands';
import { toastStore } from '../toasts/toast-store';

export type CommandScope = 'editor' | 'agents';
export type AgentsCommand =
  | 'toggle-navigation'
  | 'toggle-context'
  | 'show-files'
  | 'show-changes'
  | 'return-editor'
  | 'new-session'
  | 'next-session'
  | 'prev-session'
  | 'cycle-density'
  | 'toggle-terminal';

export type CommandId =
  | 'skarn.openAgentsWindow'
  | 'skarn.openEditorWindow'
  | 'skarn.agentsToggleNavigation' | 'skarn.agentsToggleContext'
  | 'skarn.agentsShowFiles' | 'skarn.agentsShowChanges'
  | 'skarn.agentsReturnEditor' | 'skarn.agentsNewSession'
  | 'skarn.agentsNextSession' | 'skarn.agentsPrevSession'
  | 'skarn.agentsCycleDensity' | 'skarn.agentsToggleTerminal'
  | 'skarn.togglePrimarySidebar'
  | 'skarn.toggleAgentDock'
  | 'skarn.toggleAgentThreadHistory'
  | 'skarn.toggleBottomDock'
  | 'skarn.toggleLiveBrowser'
  | 'skarn.showFiles'
  | 'skarn.showSearch'
  | 'skarn.showGit'
  | 'skarn.showProblems'
  | 'skarn.showSettings'
  | 'skarn.showTerminal'
  | 'skarn.showDecisions'
  | 'skarn.openCommandPalette'
  | 'skarn.showKeyboardShortcuts'
  | 'skarn.about'
  | 'skarn.saveLayout'
  | 'skarn.fileOpenFolder'
  | 'skarn.fileSave'
  | 'skarn.fileCloseEditor'
  | 'skarn.fileCloseWindow'
  | 'skarn.editUndo' | 'skarn.editRedo' | 'skarn.editCut' | 'skarn.editCopy' | 'skarn.editPaste'
  | 'skarn.editFind' | 'skarn.editReplace' | 'skarn.editSelectAll' | 'skarn.editGoToLine'
  | 'skarn.editFindInFiles'
  | 'skarn.editCommandPalette'
  | 'skarn.helpDocumentation';

const LEGACY_COMMAND_ID_PREFIX = 'selora.'; // skarn-v1-migration-compat

/** Map legacy persisted command IDs to `skarn.*` on read. */
export function normalizeCommandId(id: string): CommandId | string {
  if (id.startsWith(LEGACY_COMMAND_ID_PREFIX)) { // skarn-v1-migration-compat
    return `skarn.${id.slice(LEGACY_COMMAND_ID_PREFIX.length)}`;
  }
  return id;
}

export type CommandAction =
  | { kind: 'open-agents-window' }
  | { kind: 'open-editor-window' }
  | { kind: 'agents-command'; command: AgentsCommand }
  | { kind: 'toggle-surface'; surface: SurfaceId }
  | { kind: 'toggle-live-browser' }
  | { kind: 'toggle-agent-thread-history' }
  /** Ctrl+B: ToggleSurface{surface: current activity_view} (ARCHITECTURE §7.1). */
  | { kind: 'toggle-activity-view' }
  /** Ctrl+J: ToggleSurface{surface: current bottom_view}. */
  | { kind: 'toggle-bottom-view' }
  | { kind: 'open-settings' }
  | { kind: 'save-layout' }
  | { kind: 'open-palette' }
  /** Z5c: Help → Keyboard Shortcuts (open the cheat-sheet dialog). */
  | { kind: 'open-cheatsheet' }
  /** Z5c: Help → About Skarn (dispatch `skarn:about`). */
  | { kind: 'about' }
  | { kind: 'open-folder' }
  | { kind: 'save-active' }
  | { kind: 'close-active' }
  | { kind: 'close-window' }
  | { kind: 'editor-command'; command: EditorCommand }
  /** Help → Documentation (an allowlisted external URL). */
  | { kind: 'open-documentation' };

export type KeymapConflict = {
  shortcut: string;
  commands: Array<{ id: CommandId; title: string }>;
};

export type CommandSpec = {
  id: CommandId;
  title: string;
  shortcut: string | null;
  action: CommandAction;
};

/** Every SurfaceId must appear in at least one command (ARCHITECTURE §10). */
export const SURFACE_IDS: SurfaceId[] = [
  'files', 'search', 'git', 'workflows', 'problems', 'terminal', 'decisions', 'agent',
];

const DEFAULT_COMMAND_PALETTE = 'Ctrl+Shift+P';
const DEFAULT_TOGGLE_CHAT = 'Ctrl+L';
const DEFAULT_FUZZY_FIND = 'Ctrl+P';
const DEFAULT_SAVE = 'Ctrl+S';

type CommandEntry = {
  scope?: CommandScope;
  id: CommandId;
  title: string;
  action: CommandAction;
  /** null = no shortcut (the palette-only commands). */
  fixedBinding: string | null;
  rebindable: 'command_palette' | 'toggle_chat' | 'fuzzy_find' | 'save' | null;
};

const COMMANDS: CommandEntry[] = [
  { id: 'skarn.openAgentsWindow', title: 'Open Agents Window', action: { kind: 'open-agents-window' }, fixedBinding: 'Ctrl+Shift+Alt+A', rebindable: null },
  { id: 'skarn.openEditorWindow', title: 'Open Code Editor Window', action: { kind: 'open-editor-window' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.agentsToggleNavigation', title: 'Agents: Toggle Navigation', action: { kind: 'agents-command', command: 'toggle-navigation' }, fixedBinding: 'Ctrl+B', rebindable: null, scope: 'agents' },
  { id: 'skarn.agentsToggleContext', title: 'Agents: Toggle Context', action: { kind: 'agents-command', command: 'toggle-context' }, fixedBinding: 'Ctrl+Alt+B', rebindable: null, scope: 'agents' },
  { id: 'skarn.agentsShowFiles', title: 'Agents: Show Files', action: { kind: 'agents-command', command: 'show-files' }, fixedBinding: null, rebindable: null, scope: 'agents' },
  { id: 'skarn.agentsShowChanges', title: 'Agents: Show Changes', action: { kind: 'agents-command', command: 'show-changes' }, fixedBinding: null, rebindable: null, scope: 'agents' },
  { id: 'skarn.agentsReturnEditor', title: 'Return to Editor', action: { kind: 'agents-command', command: 'return-editor' }, fixedBinding: null, rebindable: null, scope: 'agents' },
  { id: 'skarn.agentsNewSession', title: 'Agents: New Session', action: { kind: 'agents-command', command: 'new-session' }, fixedBinding: 'Ctrl+N', rebindable: null, scope: 'agents' },
  { id: 'skarn.agentsNextSession', title: 'Agents: Next Session', action: { kind: 'agents-command', command: 'next-session' }, fixedBinding: 'Ctrl+Tab', rebindable: null, scope: 'agents' },
  { id: 'skarn.agentsPrevSession', title: 'Agents: Previous Session', action: { kind: 'agents-command', command: 'prev-session' }, fixedBinding: 'Ctrl+Shift+Tab', rebindable: null, scope: 'agents' },
  { id: 'skarn.agentsCycleDensity', title: 'Agents: Cycle Transcript Density', action: { kind: 'agents-command', command: 'cycle-density' }, fixedBinding: 'Ctrl+O', rebindable: null, scope: 'agents' },
  { id: 'skarn.agentsToggleTerminal', title: 'Agents: Toggle Quick Terminal', action: { kind: 'agents-command', command: 'toggle-terminal' }, fixedBinding: 'Ctrl+J', rebindable: null, scope: 'agents' },
  { id: 'skarn.togglePrimarySidebar', title: 'Toggle Primary Sidebar', action: { kind: 'toggle-activity-view' }, fixedBinding: 'Ctrl+B', rebindable: null },
  { id: 'skarn.toggleAgentDock', title: 'Toggle Agent Dock', action: { kind: 'toggle-surface', surface: 'agent' }, fixedBinding: null, rebindable: 'toggle_chat' },
  { id: 'skarn.toggleAgentThreadHistory', title: 'Agent: Toggle Thread History', action: { kind: 'toggle-agent-thread-history' }, fixedBinding: 'Ctrl+Shift+H', rebindable: null },
  { id: 'skarn.toggleBottomDock', title: 'Toggle Bottom Dock', action: { kind: 'toggle-bottom-view' }, fixedBinding: 'Ctrl+J', rebindable: null },
  { id: 'skarn.toggleLiveBrowser', title: 'Toggle Live Browser', action: { kind: 'toggle-live-browser' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.showFiles', title: 'Show Files', action: { kind: 'toggle-surface', surface: 'files' }, fixedBinding: 'Ctrl+Shift+E', rebindable: null },
  { id: 'skarn.showSearch', title: 'Show Search', action: { kind: 'toggle-surface', surface: 'search' }, fixedBinding: 'Ctrl+Shift+F', rebindable: null },
  { id: 'skarn.showGit', title: 'Show Git', action: { kind: 'toggle-surface', surface: 'git' }, fixedBinding: 'Ctrl+Shift+G', rebindable: null },
  { id: 'skarn.showProblems', title: 'Show Problems', action: { kind: 'toggle-surface', surface: 'problems' }, fixedBinding: 'Ctrl+Shift+M', rebindable: null },
  { id: 'skarn.showSettings', title: 'Show Settings', action: { kind: 'open-settings' }, fixedBinding: 'Ctrl+Comma', rebindable: null },
  { id: 'skarn.showTerminal', title: 'Show Terminal', action: { kind: 'toggle-surface', surface: 'terminal' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.showDecisions', title: 'Show Decisions', action: { kind: 'toggle-surface', surface: 'decisions' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.openCommandPalette', title: 'Open Command Palette', action: { kind: 'open-palette' }, fixedBinding: null, rebindable: 'command_palette' },
  { id: 'skarn.showKeyboardShortcuts', title: 'Keyboard Shortcuts', action: { kind: 'open-cheatsheet' }, fixedBinding: 'Ctrl+/', rebindable: null },
  { id: 'skarn.about', title: 'About Skarn', action: { kind: 'about' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.saveLayout', title: 'Save Layout', action: { kind: 'save-layout' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.fileOpenFolder', title: 'Open Folder…', action: { kind: 'open-folder' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.fileSave', title: 'Save', action: { kind: 'save-active' }, fixedBinding: null, rebindable: 'save' },
  { id: 'skarn.fileCloseEditor', title: 'Close Editor', action: { kind: 'close-active' }, fixedBinding: 'Ctrl+F4', rebindable: null },
  { id: 'skarn.fileCloseWindow', title: 'Exit Skarn', action: { kind: 'close-window' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.editUndo', title: 'Undo', action: { kind: 'editor-command', command: 'undo' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.editRedo', title: 'Redo', action: { kind: 'editor-command', command: 'redo' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.editCut', title: 'Cut', action: { kind: 'editor-command', command: 'cut' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.editCopy', title: 'Copy', action: { kind: 'editor-command', command: 'copy' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.editPaste', title: 'Paste', action: { kind: 'editor-command', command: 'paste' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.editFind', title: 'Find', action: { kind: 'editor-command', command: 'find' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.editReplace', title: 'Replace', action: { kind: 'editor-command', command: 'replace' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.editSelectAll', title: 'Select All', action: { kind: 'editor-command', command: 'select-all' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.editGoToLine', title: 'Go to Line…', action: { kind: 'editor-command', command: 'go-to-line' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.editFindInFiles', title: 'Find in Files', action: { kind: 'toggle-surface', surface: 'search' }, fixedBinding: null, rebindable: 'fuzzy_find' },
  { id: 'skarn.editCommandPalette', title: 'Command Palette', action: { kind: 'open-palette' }, fixedBinding: null, rebindable: null },
  { id: 'skarn.helpDocumentation', title: 'Documentation', action: { kind: 'open-documentation' }, fixedBinding: null, rebindable: null },
];

/** Explicit File/Edit/Help menu grouping; View lists the palette's view commands. */
export const MENU_COMMAND_IDS: Record<'file' | 'edit' | 'help', CommandId[]> = {
  file: [
    'skarn.fileOpenFolder',
    'skarn.fileSave',
    'skarn.fileCloseEditor',
    'skarn.saveLayout',
    'skarn.fileCloseWindow',
  ],
  edit: [
    'skarn.editUndo', 'skarn.editRedo', 'skarn.editCut', 'skarn.editCopy', 'skarn.editPaste',
    'skarn.editFind', 'skarn.editReplace', 'skarn.editSelectAll', 'skarn.editGoToLine',
    'skarn.editFindInFiles',
    'skarn.editCommandPalette',
    'skarn.showKeyboardShortcuts',
  ],
  help: [
    'skarn.helpDocumentation',
    'skarn.showKeyboardShortcuts',
    'skarn.about',
  ],
};

/**
 * Z5c — the cheat sheet's grouping. Categories mirror the palette's tabs so
 * a command reads the same everywhere (UI_SPEC §5); Help is new for the two
 * Z5 entries. The map is exhaustive over CommandId by construction.
 */
export type CommandCategory = 'View & Layout' | 'File Actions' | 'Agent Tools' | 'Help';

export const COMMAND_CATEGORY_ORDER: CommandCategory[] = [
  'View & Layout',
  'File Actions',
  'Agent Tools',
  'Help',
];

const COMMAND_CATEGORIES: Record<CommandId, CommandCategory> = {
  'skarn.openAgentsWindow': 'Agent Tools',
  'skarn.openEditorWindow': 'View & Layout',
  'skarn.agentsToggleNavigation': 'View & Layout',
  'skarn.agentsToggleContext': 'View & Layout',
  'skarn.agentsShowFiles': 'Agent Tools',
  'skarn.agentsShowChanges': 'Agent Tools',
  'skarn.agentsReturnEditor': 'View & Layout',
  'skarn.agentsNewSession': 'Agent Tools',
  'skarn.agentsNextSession': 'Agent Tools',
  'skarn.agentsPrevSession': 'Agent Tools',
  'skarn.agentsCycleDensity': 'View & Layout',
  'skarn.agentsToggleTerminal': 'View & Layout',
  'skarn.togglePrimarySidebar': 'View & Layout',
  'skarn.toggleAgentDock': 'Agent Tools',
  'skarn.toggleAgentThreadHistory': 'Agent Tools',
  'skarn.toggleBottomDock': 'View & Layout',
  'skarn.toggleLiveBrowser': 'View & Layout',
  'skarn.showFiles': 'File Actions',
  'skarn.showSearch': 'File Actions',
  'skarn.showGit': 'File Actions',
  'skarn.showProblems': 'Agent Tools',
  'skarn.showSettings': 'View & Layout',
  'skarn.showTerminal': 'View & Layout',
  'skarn.showDecisions': 'Agent Tools',
  'skarn.openCommandPalette': 'View & Layout',
  'skarn.showKeyboardShortcuts': 'Help',
  'skarn.about': 'Help',
  'skarn.saveLayout': 'View & Layout',
  'skarn.fileOpenFolder': 'File Actions',
  'skarn.fileSave': 'File Actions',
  'skarn.fileCloseEditor': 'File Actions',
  'skarn.fileCloseWindow': 'File Actions',
  'skarn.editUndo': 'File Actions',
  'skarn.editRedo': 'File Actions',
  'skarn.editCut': 'File Actions',
  'skarn.editCopy': 'File Actions',
  'skarn.editPaste': 'File Actions',
  'skarn.editFind': 'File Actions',
  'skarn.editReplace': 'File Actions',
  'skarn.editSelectAll': 'File Actions',
  'skarn.editGoToLine': 'File Actions',
  'skarn.editFindInFiles': 'File Actions',
  'skarn.editCommandPalette': 'View & Layout',
  'skarn.helpDocumentation': 'Help',
};

export function commandCategory(id: CommandId | string): CommandCategory {
  const canonical = normalizeCommandId(id) as CommandId;
  return COMMAND_CATEGORIES[canonical];
}

/** The palette's entries: every command except the chord that opens it (§7.2). */
export function paletteCommands(commands: CommandSpec[]): CommandSpec[] {
  return commands.filter((command) => command.action.kind !== 'open-palette');
}

function rebindableKeybind(stored: string, fallback: string, label: string): Keybind {
  const parsed = parseKeybind(stored);
  if (parsed) return parsed;
  console.warn(`Skarn: settings keybind "${stored}" for ${label} is unparseable; using ${fallback}`);
  return parseKeybind(fallback)!;
}

/**
 * Resolve the keymap: fixed bindings plus the rebindable pair from
 * `bootstrap.settings` (ARCHITECTURE §5.1/§7.1). Insertion order follows the
 * registry, so a user rebind that collides with a fixed chord resolves to the
 * first registry entry at dispatch time (the fixed table wins — §7.1's
 * no-conflict rule preserved).
 */
export function resolveKeymap(settings: SettingsView | null, scope: CommandScope = 'editor'): Map<CommandId, Keybind> {
  const map = new Map<CommandId, Keybind>();
  const palette = rebindableKeybind(
    settings?.keybind_command_palette ?? DEFAULT_COMMAND_PALETTE,
    DEFAULT_COMMAND_PALETTE,
    'command_palette',
  );
  const toggleChat = rebindableKeybind(
    settings?.keybind_toggle_chat ?? DEFAULT_TOGGLE_CHAT,
    DEFAULT_TOGGLE_CHAT,
    'toggle_chat',
  );
  const fuzzyFind = rebindableKeybind(
    settings?.keybind_fuzzy_find ?? DEFAULT_FUZZY_FIND,
    DEFAULT_FUZZY_FIND,
    'fuzzy_find',
  );
  const save = rebindableKeybind(
    settings?.keybind_save ?? DEFAULT_SAVE,
    DEFAULT_SAVE,
    'save',
  );
  for (const entry of COMMANDS) {
    if (!commandInScope(entry, scope)) continue;
    let keybind: Keybind | null = null;
    if (entry.rebindable === 'command_palette') {
      keybind = palette;
    } else if (entry.rebindable === 'toggle_chat') {
      keybind = toggleChat;
    } else if (entry.rebindable === 'fuzzy_find') {
      keybind = fuzzyFind;
    } else if (entry.rebindable === 'save') {
      keybind = save;
    } else if (entry.fixedBinding) {
      keybind = parseKeybind(entry.fixedBinding);
    }
    if (keybind) map.set(entry.id, keybind);
  }
  return map;
}

/**
 * Build the display list with shortcut labels — the rebindable pair
 * canonicalized so "ctrl + l" displays as "Ctrl+L".
 */
export function buildCommandList(settings: SettingsView | null, scope: CommandScope = 'editor'): CommandSpec[] {
  const keymap = resolveKeymap(settings, scope);
  return COMMANDS.filter((entry) => commandInScope(entry, scope)).map((entry) => ({
    id: entry.id,
    title: entry.title,
    shortcut: keymap.has(entry.id) ? canonicalKeybind(keymap.get(entry.id)!) : null,
    action: entry.action,
  }));
}

function collectScopeConflicts(settings: SettingsView | null, scope: CommandScope): KeymapConflict[] {
  const grouped = new Map<string, Array<{ id: CommandId; title: string }>>();
  for (const command of buildCommandList(settings, scope)) {
    if (!command.shortcut) continue;
    const entries = grouped.get(command.shortcut) ?? [];
    entries.push({ id: command.id, title: command.title });
    grouped.set(command.shortcut, entries);
  }
  return [...grouped.entries()]
    .filter(([, entries]) => entries.length > 1)
    .map(([shortcut, entries]) => ({ shortcut, commands: entries }));
}

/** Validate shortcut conflicts per-scope so editor and agents scopes never cross-collide. */
export function validateKeymapConflicts(
  settings: SettingsView | null,
  scope?: CommandScope | 'all',
): KeymapConflict[] {
  if (scope === 'editor' || scope === 'agents') {
    return collectScopeConflicts(settings, scope);
  }
  const seen = new Set<string>();
  const conflicts: KeymapConflict[] = [];
  for (const targetScope of ['editor', 'agents'] as const) {
    for (const conflict of collectScopeConflicts(settings, targetScope)) {
      const signature = `${conflict.shortcut}::${conflict.commands.map((c) => c.id).join(',')}`;
      if (seen.has(signature)) continue;
      seen.add(signature);
      conflicts.push(conflict);
    }
  }
  return conflicts;
}

export function filterCommands(commands: CommandSpec[], query: string): CommandSpec[] {
  const q = query.trim().toLowerCase();
  if (!q) return commands;
  const scored: Array<{ command: CommandSpec; index: number; score: number }> = [];
  commands.forEach((command, index) => {
    const score = scoreTitle(command.title.toLowerCase(), q);
    if (score > 0) scored.push({ command, index, score });
  });
  return scored
    .sort((a, b) => b.score - a.score || a.index - b.index)
    .map((entry) => entry.command);
}

// --- Execution ---------------------------------------------------------------

export type CommandDeps = {
  openAgentsWindow?: () => void;
  openEditorWindow?: () => void;
  agentsCommand?: (command: AgentsCommand) => void;
  toggleAgentThreadHistory?: () => void;
  toggleLiveBrowser?: () => void;
  layout: () => Layout | null;
  toggle: (surface: SurfaceId) => void;
  saveLayout: () => void;
  openPalette: () => void;
  /** Z5c: open the keyboard cheat sheet (falls back to its window event). */
  openCheatsheet?: () => void;
  openSettings?: () => void;
  /** Z5c: show About (falls back to dispatching `skarn:about`). */
  showAbout?: () => void;
  /** File menu: the shell owns the picker and workspace command. */
  openFolder?: () => void;
  saveActive?: () => void;
  closeActive?: () => void;
  closeWindow?: () => void;
  /** Help → Documentation; the shell validates the allowlisted URL. */
  openDocumentation?: () => void;
};

/**
 * Execute a command by id. The id→action mapping lives here (the registry),
 * never in a component. Region toggles deliberately route through the
 * protocol's toggle semantics (§2.2): Ctrl+B on an open sidebar showing Files
 * closes it; on a closed sidebar it opens the last active view.
 */
export function runCommandAction(id: CommandId | string, deps: CommandDeps): void {
  const canonical = normalizeCommandId(id);
  const entry = COMMANDS.find((command) => command.id === canonical);
  if (!entry) return;
  const action = entry.action;
  switch (action.kind) {
    case 'open-agents-window':
      if (deps.openAgentsWindow) deps.openAgentsWindow();
      else void openActiveAgentsWindow();
      return;
    case 'open-editor-window':
      if (deps.openEditorWindow) deps.openEditorWindow();
      else void openActiveEditorWindow();
      return;
    case 'agents-command':
      deps.agentsCommand?.(action.command);
      return;
    case 'toggle-agent-thread-history':
      if (deps.toggleAgentThreadHistory) deps.toggleAgentThreadHistory();
      else window.dispatchEvent(new CustomEvent('skarn:toggle-agent-thread-history'));
      return;
    case 'toggle-live-browser':
      if (deps.toggleLiveBrowser) deps.toggleLiveBrowser();
      else window.dispatchEvent(new CustomEvent('skarn:toggle-live-browser'));
      return;
    case 'open-palette':
      deps.openPalette();
      return;
    case 'open-cheatsheet':
      if (deps.openCheatsheet) deps.openCheatsheet();
      else window.dispatchEvent(new CustomEvent('skarn:open-cheatsheet'));
      return;
    case 'open-settings':
      if (deps.openSettings) deps.openSettings();
      else window.dispatchEvent(new CustomEvent('skarn:open-settings'));
      return;
    case 'about':
      if (deps.showAbout) deps.showAbout();
      else window.dispatchEvent(new CustomEvent('skarn:about'));
      return;
    case 'save-layout':
      deps.saveLayout();
      return;
    case 'open-folder':
      deps.openFolder?.();
      return;
    case 'save-active':
      deps.saveActive?.();
      return;
    case 'close-active':
      deps.closeActive?.();
      return;
    case 'close-window':
      deps.closeWindow?.();
      return;
    case 'editor-command':
      window.dispatchEvent(new CustomEvent('skarn:editor-command', { detail: action.command }));
      return;
    case 'open-documentation':
      deps.openDocumentation?.();
      return;
    case 'toggle-surface':
      deps.toggle(action.surface);
      return;
    case 'toggle-activity-view': {
      const layout = deps.layout();
      if (!layout) return;
      deps.toggle(layout.activity_view);
      return;
    }
    case 'toggle-bottom-view': {
      const layout = deps.layout();
      if (!layout) return;
      deps.toggle(layout.bottom_view);
      return;
    }
  }
}

function commandInScope(entry: CommandEntry, scope: CommandScope): boolean {
  if (entry.scope) return entry.scope === scope;
  if (scope === 'editor') return true;
  return [
    'skarn.openAgentsWindow',
    'skarn.openEditorWindow',
    'skarn.showSettings',
    'skarn.openCommandPalette',
    'skarn.editCommandPalette',
    'skarn.fileOpenFolder',
    'skarn.fileCloseWindow',
    'skarn.helpDocumentation',
  ].includes(entry.id);
}

/** Open the current parent/child selection without changing the editor sidebar. */
export async function openActiveAgentsWindow(): Promise<void> {
  try {
    const [{ openAgentsWindow }, { agentStore }, { getAppSnapshot }] = await Promise.all([
      import('../../bridge/bridge'), import('../agent/agent-store'), import('../../app/app-store'),
    ]);
    const agent = agentStore.getSnapshot();
    await openAgentsWindow({
      sessionId: agent.activeSessionId || undefined,
      childId: agent.activeSubagentId ?? undefined,
      workspaceId: getAppSnapshot().bootstrap?.workspace.id,
    });
  } catch (error) {
    toastStore.pushLocal('error', `Could not open Agents window: ${error instanceof Error ? error.message : String(error)}`);
  }
}

/** Open or focus the Code Editor window with the active workspace project path. */
export async function openActiveEditorWindow(): Promise<void> {
  try {
    const { openEditorWindow } = await import('../../app/app-store');
    await openEditorWindow();
  } catch (error) {
    toastStore.pushLocal('error', `Could not open Code Editor window: ${error instanceof Error ? error.message : String(error)}`);
  }
}

function scoreTitle(title: string, q: string): number {
  const direct = title.indexOf(q);
  if (direct === 0) return 100;
  if (direct > 0) return title[direct - 1] === ' ' ? 80 : 60;
  // Subsequence: every query character in order.
  let cursor = 0;
  for (const ch of q) {
    const found = title.indexOf(ch, cursor);
    if (found === -1) return 0;
    cursor = found + 1;
  }
  return 40;
}
