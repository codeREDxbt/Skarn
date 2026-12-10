import type { BootstrapState } from '../../bridge/bridge';
import { WindowControls } from '../../layout/TitleBar';
import { SkarnMark } from '../../components/SkarnMark';
import {
  ArrowLeft2,
  ArrowRight2,
  CodeEditorGlyph,
  FolderOpen,
  GitBranch,
  Search,
  Setting2,
  SidebarLeft,
  SidebarRight,
  TerminalPromptGlyph,
} from '../../components/icons';
import type { TranscriptDensity } from './agents-workspace-store';

export type AgentsWorkspaceHeaderProps = {
  bootstrap: BootstrapState;
  title: string;
  canGoBack: boolean;
  canGoForward: boolean;
  historyBusy?: boolean;
  navigationOpen: boolean;
  contextOpen: boolean;
  transcriptDensity?: TranscriptDensity;
  terminalOpen?: boolean;
  onBack: () => void;
  onForward: () => void;
  onToggleNavigation: () => void;
  onToggleContext: () => void;
  onSetDensity?: (density: TranscriptDensity) => void;
  onCycleDensity?: () => void;
  onToggleTerminal?: () => void;
  onOpenPalette: () => void;
  onOpenFolder: () => void;
  onOpenSettings?: () => void;
  onOpenEditor?: () => void;
  onReturnEditor?: () => void;
};

const DENSITY_OPTIONS: Array<{ value: TranscriptDensity; label: string }> = [
  { value: 'normal', label: 'Normal' },
  { value: 'verbose', label: 'Verbose' },
  { value: 'summary', label: 'Summary' },
];

export function AgentsWorkspaceHeader(props: AgentsWorkspaceHeaderProps) {
  const workspace = props.bootstrap.workspace;
  const density = props.transcriptDensity ?? 'normal';
  return <header className="agents-workspace__header" aria-label="Agents workspace" data-tauri-drag-region="">
    <div className="agents-workspace__identity" data-tauri-drag-region=""><SkarnMark size={18} /><span>Agents</span></div>
    <button type="button" onClick={props.onToggleNavigation} aria-expanded={props.navigationOpen} aria-controls="agents-workspace-navigation" aria-label="Toggle Agents navigation" title="Toggle navigation (Ctrl+B)">
      <SidebarLeft size={15} aria-hidden="true" />
    </button>
    <nav className="agents-workspace__history" aria-label="Visit history">
      <button type="button" disabled={!props.canGoBack || props.historyBusy} onClick={props.onBack} aria-label="Go back" title="Go back">
        <ArrowLeft2 size={13} aria-hidden="true" />
      </button>
      <button type="button" disabled={!props.canGoForward || props.historyBusy} onClick={props.onForward} aria-label="Go forward" title="Go forward">
        <ArrowRight2 size={13} aria-hidden="true" />
      </button>
    </nav>
    <span className="agents-workspace__header-title" title={props.title} data-tauri-drag-region="">{props.title}</span>
    <div
      className="agents-workspace__density-group"
      role="group"
      aria-label="Transcript density"
      title="Cycle transcript density (Ctrl+O)"
    >
      {DENSITY_OPTIONS.map((option) => (
        <button
          key={option.value}
          type="button"
          className={`agents-workspace__density-btn${density === option.value ? ' is-active' : ''}`}
          aria-pressed={density === option.value}
          onClick={() => {
            if (props.onSetDensity) props.onSetDensity(option.value);
            else props.onCycleDensity?.();
          }}
        >
          {option.label}
        </button>
      ))}
      <kbd className="agents-workspace__header-kbd" aria-hidden="true">Ctrl+O</kbd>
    </div>
    <button type="button" className="agents-workspace__workspace" onClick={props.onOpenFolder} title={workspace.root ?? 'Open folder'} aria-label={`Open folder. Current workspace: ${workspace.display_name}`}>
      <FolderOpen size={13} aria-hidden="true" />
      <span>{workspace.display_name}</span>
    </button>
    {props.bootstrap.git.branch && <span className="agents-workspace__branch" title={`Branch: ${props.bootstrap.git.branch}`}><GitBranch size={13} aria-hidden="true" />{props.bootstrap.git.branch}</span>}
    <button
      type="button"
      className="agents-workspace__header-terminal"
      onClick={props.onToggleTerminal}
      aria-expanded={Boolean(props.terminalOpen)}
      aria-controls="agents-quick-terminal"
      aria-label="Toggle quick terminal"
      title="Toggle quick terminal (Ctrl+J)"
    >
      <TerminalPromptGlyph size={14} aria-hidden="true" />
      <span>Terminal</span>
      <kbd className="agents-workspace__header-kbd" aria-hidden="true">Ctrl+J</kbd>
    </button>
    <button type="button" onClick={props.onOpenPalette} title="Command Palette (Ctrl+Shift+P)" aria-label="Open Command Palette"><Search size={15} aria-hidden="true" /></button>
    {props.onOpenSettings && (
      <button type="button" className="agents-workspace__header-settings" onClick={props.onOpenSettings} title="Settings (Ctrl+,)" aria-label="Open Settings">
        <Setting2 size={14} aria-hidden="true" />
      </button>
    )}
    <button type="button" className="agents-workspace__header-context" onClick={props.onToggleContext} aria-expanded={props.contextOpen} aria-controls="agents-workspace-context" title="Toggle context (Ctrl+Alt+B)">
      <SidebarRight size={14} aria-hidden="true" />
      <span>Context</span>
    </button>
    <button type="button" className="agents-workspace__header-editor" onClick={() => (props.onOpenEditor ?? props.onReturnEditor)?.()} title="Open Code Editor window" aria-label="Open Editor">
      <CodeEditorGlyph size={14} aria-hidden="true" />
      <span>Open Editor</span>
    </button>
    <WindowControls />
  </header>;
}
