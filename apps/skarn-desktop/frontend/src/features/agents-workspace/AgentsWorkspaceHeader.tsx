import type { BootstrapState } from '../../bridge/bridge';
import { WindowControls } from '../../layout/TitleBar';
import { SkarnMark } from '../../components/SkarnMark';
import {
  ArrowLeft2,
  ArrowRight2,
  CodeEditorGlyph,
  Search,
  Setting2,
  SidebarLeft,
  SidebarRight,
  TerminalPromptGlyph,
} from '../../components/icons';
import { agentsWorkspaceStore, type TranscriptDensity } from './agents-workspace-store';
import { TranscriptDensityDropdown } from './TranscriptDensityDropdown';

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
  onOpenFolder?: () => void;
  onOpenSettings?: () => void;
  onOpenEditor?: () => void;
  onReturnEditor?: () => void;
};

export function AgentsWorkspaceHeader(props: AgentsWorkspaceHeaderProps) {
  const density = props.transcriptDensity ?? 'normal';
  const handleSelectDensity = (next: TranscriptDensity) => {
    if (props.onSetDensity) props.onSetDensity(next);
    else agentsWorkspaceStore.setTranscriptDensity(next);
  };

  return (
    <header
      className="agents-workspace__header"
      aria-label="Agents workspace"
      data-tauri-drag-region=""
    >
      {/* Left Zone: Monochrome Skarn emblem + borderless 28x28 ghost navigation controls */}
      <div className="agents-workspace__header-left" data-tauri-drag-region="">
        <span
          className="agents-workspace__identity"
          title="Skarn Agents"
          data-tauri-drag-region=""
        >
          <SkarnMark size={17} />
        </span>
        <button
          type="button"
          className="studio-icon-btn"
          onClick={props.onToggleNavigation}
          aria-expanded={props.navigationOpen}
          aria-controls="agents-workspace-navigation"
          aria-label="Toggle Agents navigation"
          title="Toggle navigation (Ctrl+B)"
        >
          <SidebarLeft size={15} aria-hidden="true" />
        </button>
        <nav className="agents-workspace__history" aria-label="Visit history">
          <button
            type="button"
            className="studio-icon-btn"
            disabled={!props.canGoBack || props.historyBusy}
            onClick={props.onBack}
            aria-label="Go back"
            title="Go back"
          >
            <ArrowLeft2 size={13} aria-hidden="true" />
          </button>
          <button
            type="button"
            className="studio-icon-btn"
            disabled={!props.canGoForward || props.historyBusy}
            onClick={props.onForward}
            aria-label="Go forward"
            title="Go forward"
          >
            <ArrowRight2 size={13} aria-hidden="true" />
          </button>
        </nav>
      </div>

      {/* Center Zone: Borderless single-line active session title + generous matte drag space */}
      <div className="agents-workspace__header-center" data-tauri-drag-region="">
        <div className="agents-workspace__header-spacer" data-tauri-drag-region="" />
        <span
          className="agents-workspace__header-title"
          title={props.title}
          data-tauri-drag-region=""
        >
          {props.title}
        </span>
        <div className="agents-workspace__header-spacer" data-tauri-drag-region="" />
      </div>

      {/* Right Zone: Transcript view dropdown + uniform ghost utility buttons + Open Editor + Window controls */}
      <div className="agents-workspace__header-right">
        <TranscriptDensityDropdown
          density={density}
          onSelect={handleSelectDensity}
          align="right"
        />
        <button
          type="button"
          className="studio-icon-btn"
          onClick={props.onOpenPalette}
          title="Command Palette (Ctrl+Shift+P)"
          aria-label="Open Command Palette"
        >
          <Search size={15} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="studio-icon-btn"
          onClick={props.onToggleTerminal}
          aria-expanded={Boolean(props.terminalOpen)}
          aria-controls="agents-quick-terminal"
          aria-label="Toggle quick terminal"
          title="Toggle quick terminal (Ctrl+J)"
        >
          <TerminalPromptGlyph size={14} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="studio-icon-btn"
          onClick={props.onToggleContext}
          aria-expanded={props.contextOpen}
          aria-controls="agents-workspace-context"
          aria-label="Toggle context"
          title="Toggle context (Ctrl+Alt+B)"
        >
          <SidebarRight size={14} aria-hidden="true" />
        </button>
        {props.onOpenSettings && (
          <button
            type="button"
            className="studio-icon-btn"
            onClick={props.onOpenSettings}
            title="Settings (Ctrl+,)"
            aria-label="Open Settings"
          >
            <Setting2 size={14} aria-hidden="true" />
          </button>
        )}
        <button
          type="button"
          className="agents-workspace__header-editor"
          onClick={() => (props.onOpenEditor ?? props.onReturnEditor)?.()}
          title="Open Code Editor window"
          aria-label="Open Editor"
        >
          <CodeEditorGlyph size={14} aria-hidden="true" />
          <span className="agents-workspace__header-editor-label">Open Editor</span>
        </button>
        <span className="titlebar-divider" aria-hidden="true" />
        <WindowControls />
      </div>
    </header>
  );
}
