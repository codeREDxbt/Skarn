// Skarn — ZCode Parity Hero Composer Card (REVAMP_SPEC §2.1, PHASE_Z §8.1, ZCode v4 parity)
//
// Sacred behavior:
// - Enter submits (when trimmed is non-empty).
// - Shift+Enter inserts newline.
// - Up/Down recalls prompt history on a single-line or empty buffer.
// - Smooth auto-expanding multiline input up to 8 rows.
// - BorderBeam rides perimeter during in-flight runs with dual-beam aurora glow.
// - Toolbar with Iconsax icons: permission mode dropdown, model switcher,
//   reasoning effort, Send/Stop.
//
// Honesty rules:
// - The model list is exactly the backend catalog (bootstrap.models /
//   models_changed). No fallback catalog, no invented context windows or
//   latencies. With no catalog we show a "Choose a provider to start" empty
//   state and disable send.
// - No workspace from Rust means the agent cannot read/write; the composer
//   explains that and disables send instead of inventing a folder.
// - Permission mode labels describe real session behavior: full = auto-apply
//   writes (bash still asks), ask = every write/bash asks, plan = read-only.
import React, { useState, useRef, useEffect, useCallback, useMemo, useSyncExternalStore } from 'react';
import {
  Plus,
  ReadOnlyEyeGlyph,
  AskShieldGlyph,
  AutoEditBoltGlyph,
  FullAccessCoreGlyph,
  RulesScrollGlyph,
  AttachPinGlyph,
  SendArrowGlyph,
  StopSquareGlyph,
  ChevronDown,
  Zap,
  X,
  Check,
  DirectSend,
  FileText,
  FileTsGlyph,
  FileRsGlyph,
  FileCssGlyph,
  FileJsonGlyph,
  FileMdGlyph,
  VerifiedCheckGlyph,
  ProblemsDiagGlyph,
  ToggleOffGlyph,
  ToggleOnGlyph,
} from '../../../components/icons';
import { VoiceBeam } from '../presence/VoiceBeam';
import { ContextWindowIndicator } from './ContextWindowIndicator';
import {
  ALLOWED_IMAGE_MIMES,
  MAX_IMAGE_BYTES,
  MAX_IMAGES_PER_MESSAGE,
  searchMentions,
  type AllowedImageMime,
  type AttachmentDto,
  type ContextMentionDto,
  type ContextWindowUsageDto,
  type FileTreeNode,
  type MentionSearchResultDto,
} from '../../../bridge/bridge';
import type { PermissionMode, ReasoningEffort } from '../types';
import { agentStore, estimateSessionTokens, findCatalogModel, getComposerGate, resolveModelId } from '../agent-store';
import {
  formatReasoningLevelLabel,
  getReasoningLevelOptions,
  isReasoningControlVisible,
  modelReasoningCapability,
  resolveEffectiveReasoningEffort,
} from '../reasoning';
import { activeEditorContext, editorStore } from '../../editor/editor-store';
import { currentEnvelopeContext, getAppSnapshot, subscribeApp } from '../../../app/app-store';
import { liveBrowserStore } from '../../browser/live-browser-store';
import { toastStore } from '../../toasts/toast-store';
import { safeWorkspaceRelativePath } from './chat-safety';
import { ModelPickerPopover } from './ModelPickerPopover';
import {
  ComposerMentionPopover,
  orderMentionItems,
  type MentionPopoverItem,
} from './ComposerMentionPopover';
import {
  ComposerSlashPopover,
  buildSlashCommands,
  type SlashCommandItem,
} from './ComposerSlashPopover';
import {
  readAgentDraft,
  writeAgentDraft,
  clearAgentDraft,
  type AgentDraft,
  type DraftImageAttachment,
} from '../draft-store';
import './agent-attachments.css';

export type AgentComposerProps = {
  surface?: 'main' | 'agents';
  compact?: boolean;
  onPreviewAttachment?: (path: string) => void;
  inFlight: boolean;
  streamingActivityLevel: number;
  permissionMode: PermissionMode;
  reasoningEffort: ReasoningEffort;
  promptHistory: string[];
};

function shortModelSlug(value: string): string {
  const trimmed = value.trim();
  const slashIdx = trimmed.lastIndexOf('/');
  return slashIdx >= 0 && slashIdx < trimmed.length - 1 ? trimmed.slice(slashIdx + 1) : trimmed;
}

type MenuType = 'mode' | 'model' | 'effort' | null;

const MODE_OPTIONS: Array<{
  id: PermissionMode;
  label: string;
  description: string;
  icon: typeof AskShieldGlyph;
  colorClass: string;
}> = [
  {
    id: 'read_only',
    label: 'Read-only',
    description: 'Explores and plans without writing any files.',
    icon: ReadOnlyEyeGlyph,
    colorClass: 'mode-icon-plan',
  },
  {
    id: 'ask_before_changes',
    label: 'Ask before changes',
    description: 'Every file write and bash command pauses for your approval.',
    icon: AskShieldGlyph,
    colorClass: 'mode-icon-ask',
  },
  {
    id: 'auto_edit',
    label: 'Auto-edit',
    description:
      'File writes, edits and deletes apply immediately for this session. Bash commands still ask for approval.',
    icon: AutoEditBoltGlyph,
    colorClass: 'mode-icon-auto',
  },
  {
    id: 'full_access',
    label: 'Full access',
    description:
      'File edits and trusted workspace commands run without pausing (high-risk actions still ask).',
    icon: FullAccessCoreGlyph,
    colorClass: 'mode-icon-full',
  },
];

/**
 * Attachments are typed workspace-relative references (`AttachmentDto[]`) and
 * bounded image payloads (`kind: 'image'`) sent directly in
 * `AgentRequestDto.attachments` without mutating user prompt prose.
 */
const MAX_ATTACHMENTS = 8;

function isAllowedImageMime(mime: string): mime is AllowedImageMime {
  return (ALLOWED_IMAGE_MIMES as readonly string[]).includes(mime);
}

function bytesToBase64(bytes: Uint8Array): string {
  const chunkSize = 0x8000;
  const parts: string[] = [];
  for (let offset = 0; offset < bytes.length; offset += chunkSize) {
    const slice = bytes.subarray(offset, offset + chunkSize);
    parts.push(String.fromCharCode(...slice));
  }
  return btoa(parts.join(''));
}

async function readFileBytes(file: File): Promise<Uint8Array> {
  if (typeof file.arrayBuffer === 'function') {
    return new Uint8Array(await file.arrayBuffer());
  }
  if (typeof FileReader !== 'undefined') {
    return await new Promise<Uint8Array>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => {
        if (reader.result instanceof ArrayBuffer) {
          resolve(new Uint8Array(reader.result));
          return;
        }
        reject(new Error('Could not read image bytes.'));
      };
      reader.onerror = () => reject(reader.error ?? new Error('Could not read image bytes.'));
      reader.readAsArrayBuffer(file);
    });
  }
  throw new Error('Image reading is unavailable in this environment.');
}

function extractImageDimensions(
  bytes: Uint8Array,
  mime: AllowedImageMime,
): { width: number; height: number } | undefined {
  if (mime === 'image/png' && bytes.length >= 24) {
    if (bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47) {
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      const width = view.getUint32(16, false);
      const height = view.getUint32(20, false);
      if (width > 0 && height > 0) return { width, height };
    }
  }
  if (mime === 'image/gif' && bytes.length >= 10) {
    if (bytes[0] === 0x47 && bytes[1] === 0x49 && bytes[2] === 0x46) {
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      const width = view.getUint16(6, true);
      const height = view.getUint16(8, true);
      if (width > 0 && height > 0) return { width, height };
    }
  }
  if (mime === 'image/jpeg' && bytes.length >= 4 && bytes[0] === 0xff && bytes[1] === 0xd8) {
    let offset = 2;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    while (offset + 4 < bytes.length) {
      if (bytes[offset] !== 0xff) break;
      const marker = bytes[offset + 1];
      offset += 2;
      if (marker === 0xd8 || marker === 0xd9 || marker === 0x01) continue;
      if (offset + 2 > bytes.length) break;
      const segmentLength = view.getUint16(offset, false);
      if (
        (marker === 0xc0 || marker === 0xc1 || marker === 0xc2) &&
        offset + 7 < bytes.length
      ) {
        const height = view.getUint16(offset + 3, false);
        const width = view.getUint16(offset + 5, false);
        if (width > 0 && height > 0) return { width, height };
        break;
      }
      if (segmentLength < 2) break;
      offset += segmentLength;
    }
  }
  if (
    mime === 'image/webp' &&
    bytes.length >= 30 &&
    bytes[0] === 0x52 &&
    bytes[1] === 0x49 &&
    bytes[2] === 0x46 &&
    bytes[3] === 0x46 &&
    bytes[8] === 0x57 &&
    bytes[9] === 0x45 &&
    bytes[10] === 0x42 &&
    bytes[11] === 0x50
  ) {
    const chunk = String.fromCharCode(bytes[12]!, bytes[13]!, bytes[14]!, bytes[15]!);
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    if (chunk === 'VP8X') {
      const width = 1 + (bytes[24]! | (bytes[25]! << 8) | (bytes[26]! << 16));
      const height = 1 + (bytes[27]! | (bytes[28]! << 8) | (bytes[29]! << 16));
      if (width > 0 && height > 0) return { width, height };
    } else if (chunk === 'VP8 ' && bytes[23] === 0x9d && bytes[24] === 0x01 && bytes[25] === 0x2a) {
      const width = view.getUint16(26, true) & 0x3fff;
      const height = view.getUint16(28, true) & 0x3fff;
      if (width > 0 && height > 0) return { width, height };
    } else if (chunk === 'VP8L' && bytes[20] === 0x2f) {
      const bits = view.getUint32(21, true);
      const width = (bits & 0x3fff) + 1;
      const height = ((bits >> 14) & 0x3fff) + 1;
      if (width > 0 && height > 0) return { width, height };
    }
  }
  return undefined;
}

function formatImageSize(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

function flattenFileTree(node: FileTreeNode | null, out: string[] = []): string[] {
  if (!node || out.length >= 5000) return out;
  if (node.kind === 'file') out.push(node.path);
  for (const child of node.children ?? []) flattenFileTree(child, out);
  return out;
}

function flattenFolderTree(node: FileTreeNode | null, out: string[] = []): string[] {
  if (!node || out.length >= 1000) return out;
  if (node.kind === 'directory' && node.path && node.path !== '.' && node.path !== '/') {
    out.push(node.path);
  }
  for (const child of node.children ?? []) flattenFolderTree(child, out);
  return out;
}

type AtTriggerMatch = {
  start: number;
  end: number;
  query: string;
  key: string;
};

type SlashTriggerMatch = {
  query: string;
  key: string;
};

function detectAtTrigger(value: string, cursor: number): AtTriggerMatch | null {
  const safeCursor = Math.max(0, Math.min(cursor, value.length));
  let start = -1;
  for (let i = safeCursor - 1; i >= 0; i -= 1) {
    const ch = value[i]!;
    if (ch === '@') {
      if (i === 0 || /\s/.test(value[i - 1]!)) {
        start = i;
      }
      break;
    }
    if (/\s/.test(ch)) {
      break;
    }
  }
  if (start < 0) return null;
  const query = value.slice(start + 1, safeCursor);
  return {
    start,
    end: safeCursor,
    query,
    key: `at:${start}:${query}`,
  };
}

function detectSlashTrigger(value: string): SlashTriggerMatch | null {
  if (!value.startsWith('/')) return null;
  if (value.includes('\n')) return null;
  const query = value;
  return {
    query,
    key: `slash:${query}`,
  };
}

function mentionKey(mention: ContextMentionDto): string {
  return `${mention.kind}:${mention.path ?? mention.label}`;
}

function attachmentFileIcon(path: string) {
  const lower = path.toLowerCase();
  if (lower.endsWith('.rs')) return <FileRsGlyph size={12} className="agent-attach-chip-glyph" aria-hidden="true" />;
  if (lower.endsWith('.ts') || lower.endsWith('.tsx') || lower.endsWith('.js') || lower.endsWith('.jsx')) {
    return <FileTsGlyph size={12} className="agent-attach-chip-glyph" aria-hidden="true" />;
  }
  if (lower.endsWith('.css') || lower.endsWith('.scss')) return <FileCssGlyph size={12} className="agent-attach-chip-glyph" aria-hidden="true" />;
  if (lower.endsWith('.json') || lower.endsWith('.toml')) return <FileJsonGlyph size={12} className="agent-attach-chip-glyph" aria-hidden="true" />;
  if (lower.endsWith('.md')) return <FileMdGlyph size={12} className="agent-attach-chip-glyph" aria-hidden="true" />;
  return <FileText size={12} className="agent-attach-chip-glyph" aria-hidden="true" />;
}

function baseName(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

function toAttachmentDtos(
  paths: readonly string[],
  images: readonly DraftImageAttachment[] = [],
): AttachmentDto[] {
  const fileDtos: AttachmentDto[] = paths.map((path) => ({
    path,
    kind: 'file',
    label: baseName(path),
  }));
  const imageDtos: AttachmentDto[] = images.map((img) => ({
    kind: 'image',
    mime_type: img.mime_type,
    data_base64: img.data_base64,
    name: img.name,
    ...(img.width !== undefined ? { width: img.width } : {}),
    ...(img.height !== undefined ? { height: img.height } : {}),
  }));
  return [...fileDtos, ...imageDtos];
}

export const AgentComposer: React.FC<AgentComposerProps> = (props) => {
  const state = useSyncExternalStore(agentStore.subscribe, agentStore.getSnapshot);
  return <SessionAgentComposer key={`${state.workspace?.id ?? ''}:${state.activeSessionId ?? ''}:${props.surface ?? 'main'}`} {...props} />;
};

const SessionAgentComposer: React.FC<AgentComposerProps> = ({
  surface = 'main',
  compact = false,
  onPreviewAttachment,
  inFlight,
  streamingActivityLevel,
  permissionMode,
  reasoningEffort,
  promptHistory,
}) => {
  const storeState = useSyncExternalStore(agentStore.subscribe, agentStore.getSnapshot);
  const appSnapshot = useSyncExternalStore(subscribeApp, getAppSnapshot);
  const availableModels = storeState.availableModels;
  const selectedModelId = storeState.selectedModel;
  const gate = getComposerGate(storeState);

  const workspaceId = storeState.workspace?.id ?? '';
  const sessionId = storeState.activeSessionId ?? '';
  const [draft, setDraft] = useState<AgentDraft>(() => {
    const saved = readAgentDraft(workspaceId, sessionId, surface);
    return { ...saved, attachments: Array.from(new Set(saved.attachments
      .map((path) => safeWorkspaceRelativePath(storeState.workspace?.root ?? null, path))
      .filter((path): path is string => path !== null))).slice(0, MAX_ATTACHMENTS) };
  });
  const draftRef = useRef(draft);
  const updateDraft = useCallback((update: Partial<AgentDraft>) => {
    const next = { ...draftRef.current, ...update, revision: draftRef.current.revision + 1 };
    writeAgentDraft(workspaceId, sessionId, surface, next);
    draftRef.current = readAgentDraft(workspaceId, sessionId, surface);
    setDraft(draftRef.current);
  }, [workspaceId, sessionId, surface]);
  const text = draft.text;
  const attachments = draft.attachments;
  const images = draft.images ?? [];
  const mentions = draft.mentions ?? [];
  const setText = useCallback((value: string) => updateDraft({ text: value }), [updateDraft]);
  const setAttachments = useCallback((value: string[] | ((current: string[]) => string[])) => {
    updateDraft({ attachments: typeof value === 'function' ? value(draftRef.current.attachments) : value });
  }, [updateDraft]);
  const setImages = useCallback((value: DraftImageAttachment[] | ((current: DraftImageAttachment[]) => DraftImageAttachment[])) => {
    const currentImages = draftRef.current.images ?? [];
    updateDraft({ images: typeof value === 'function' ? value(currentImages) : value });
  }, [updateDraft]);
  const setMentions = useCallback((value: ContextMentionDto[] | ((current: ContextMentionDto[]) => ContextMentionDto[])) => {
    const currentMentions = draftRef.current.mentions ?? [];
    updateDraft({ mentions: typeof value === 'function' ? value(currentMentions) : value });
  }, [updateDraft]);
  const addMentions = useCallback((incoming: readonly ContextMentionDto[]) => {
    if (incoming.length === 0) return;
    setMentions((current) => {
      const next = [...current];
      for (const item of incoming) {
        const key = mentionKey(item);
        const existingIdx = next.findIndex((entry) => mentionKey(entry) === key);
        if (existingIdx >= 0) {
          next[existingIdx] = item;
        } else if (next.length < 16) {
          next.push(item);
        }
      }
      return next;
    });
  }, [setMentions]);
  const removeMention = useCallback((target: ContextMentionDto) => {
    const targetKey = mentionKey(target);
    setMentions((current) => current.filter((entry) => mentionKey(entry) !== targetKey));
  }, [setMentions]);
  const clearAcceptedDraft = useCallback((revision: number) => {
    if (draftRef.current.revision !== revision) return;
    if (!clearAgentDraft(workspaceId, sessionId, surface, revision)) return;
    const empty = readAgentDraft(workspaceId, sessionId, surface);
    draftRef.current = empty;
    setDraft(empty);
  }, [workspaceId, sessionId, surface]);
  const [historyIndex, setHistoryIndex] = useState(-1);
  const [savedDraft, setSavedDraft] = useState('');
  const [isFocused, setIsFocused] = useState(false);
  const [activeMenu, setActiveMenu] = useState<MenuType>(null);
  const [modelError, setModelError] = useState<string | null>(null);
  const [attachOpen, setAttachOpen] = useState(false);
  const [attachQuery, setAttachQuery] = useState('');
  const [rulesOpen, setRulesOpen] = useState(false);
  const [isDragOver, setIsDragOver] = useState(false);
  const [imageError, setImageError] = useState<string | null>(null);
  const [customEffortInput, setCustomEffortInput] = useState('');
  const [cursorPos, setCursorPos] = useState<number>(() => draft.selectionStart ?? draft.text.length);
  const [dismissedTriggerKey, setDismissedTriggerKey] = useState<string | null>(null);
  const [activeMentionIndex, setActiveMentionIndex] = useState(0);
  const [activeSlashIndex, setActiveSlashIndex] = useState(0);
  const [remoteMentions, setRemoteMentions] = useState<MentionSearchResultDto | null>(null);
  const [mentionLoading, setMentionLoading] = useState(false);
  const workspaceRoot = storeState.workspace?.root ?? null;
  const browserState = useSyncExternalStore(liveBrowserStore.subscribe, liveBrowserStore.getSnapshot);

  const editor = useSyncExternalStore(editorStore.subscribe, editorStore.getSnapshot);

  const workspaceFiles = useMemo(() => {
    const seen = new Set<string>();
    const options: Array<{ path: string; name: string; open: boolean }> = [];
    const activeTree = editor.fileTree ?? appSnapshot.bootstrap?.file_tree?.root ?? null;
    for (const tab of editor.tabs ?? []) {
      const path = safeWorkspaceRelativePath(workspaceRoot, tab.path);
      if (!path || seen.has(path)) continue;
      seen.add(path);
      options.push({ path, name: tab.filename, open: true });
    }
    for (const rawPath of flattenFileTree(activeTree)) {
      const path = safeWorkspaceRelativePath(workspaceRoot, rawPath);
      if (!path) continue;
      if (seen.has(path)) continue;
      seen.add(path);
      options.push({ path, name: baseName(path), open: false });
    }
    return options;
  }, [editor.tabs, editor.fileTree, appSnapshot.bootstrap?.file_tree, workspaceRoot]);

  useEffect(() => {
    const attach = (event: Event) => {
      const detail = (event as CustomEvent<{ path: string; sessionId: string; surface: string; workspaceId: string }>).detail;
      if (!detail || typeof detail.path !== 'string' || detail.surface !== surface || detail.sessionId !== sessionId || detail.workspaceId !== workspaceId) return;
      const path = safeWorkspaceRelativePath(workspaceRoot, detail.path);
      if (path) setAttachments((current) => Array.from(new Set([...current, path])).slice(0, MAX_ATTACHMENTS));
    };
    window.addEventListener('skarn:attach-agent-file', attach);
    return () => window.removeEventListener('skarn:attach-agent-file', attach);
  }, [workspaceRoot, workspaceId, sessionId, surface, setAttachments]);

  useEffect(() => {
    const onAttachMentions = (event: Event) => {
      const detail = (
        event as CustomEvent<{
          mentions?: ContextMentionDto[];
          suggestedPromptIfEmpty?: string;
          surface?: 'main' | 'agents';
        }>
      ).detail;
      if (!detail || !Array.isArray(detail.mentions) || detail.mentions.length === 0) return;
      if (detail.surface && detail.surface !== surface) return;
      addMentions(detail.mentions);
      if (detail.suggestedPromptIfEmpty && !draftRef.current.text.trim()) {
        updateDraft({ text: detail.suggestedPromptIfEmpty });
        setCursorPos(detail.suggestedPromptIfEmpty.length);
      }
      setTimeout(() => textareaRef.current?.focus(), 0);
    };
    window.addEventListener('skarn:attach-agent-mentions', onAttachMentions);
    return () => window.removeEventListener('skarn:attach-agent-mentions', onAttachMentions);
  }, [surface, addMentions, updateDraft]);

  const effectiveCursor = Math.min(cursorPos, text.length);
  const atTrigger = useMemo(() => detectAtTrigger(text, effectiveCursor), [text, effectiveCursor]);
  const slashTrigger = useMemo(
    () => (atTrigger ? null : detectSlashTrigger(text)),
    [atTrigger, text],
  );
  const activeTriggerKey = atTrigger?.key ?? slashTrigger?.key ?? null;
  const mentionOpen = Boolean(atTrigger && dismissedTriggerKey !== atTrigger.key);
  const slashOpen = Boolean(!mentionOpen && slashTrigger && dismissedTriggerKey !== slashTrigger.key);

  useEffect(() => {
    if (!activeTriggerKey && dismissedTriggerKey !== null) {
      setDismissedTriggerKey(null);
    }
  }, [activeTriggerKey, dismissedTriggerKey]);

  useEffect(() => {
    setActiveMentionIndex(0);
  }, [atTrigger?.key]);

  useEffect(() => {
    setActiveSlashIndex(0);
  }, [slashTrigger?.key]);

  useEffect(() => {
    if (!mentionOpen || !atTrigger) {
      setMentionLoading(false);
      return;
    }
    const ctx = currentEnvelopeContext();
    if (!ctx) {
      setMentionLoading(false);
      return;
    }
    let cancelled = false;
    setMentionLoading(true);
    void searchMentions(atTrigger.query, ctx)
      .then((res) => {
        if (!cancelled) {
          setRemoteMentions(res);
          setMentionLoading(false);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setMentionLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [mentionOpen, atTrigger?.query, workspaceId]);

  const workspaceFolders = useMemo(() => {
    if (!workspaceRoot) return [];
    const activeTree = editor.fileTree ?? appSnapshot.bootstrap?.file_tree?.root ?? null;
    return flattenFolderTree(activeTree).filter((p) =>
      safeWorkspaceRelativePath(workspaceRoot, p) !== null,
    );
  }, [editor.fileTree, appSnapshot.bootstrap?.file_tree, workspaceRoot]);

  const mentionItems = useMemo<MentionPopoverItem[]>(() => {
    const query = atTrigger?.query.trim().toLowerCase() ?? '';
    const git = appSnapshot.bootstrap?.git;
    const changedCount = (git?.changed_paths.length ?? 0) + (git?.staged_paths.length ?? 0);
    const activeEdCtx = activeEditorContext();
    const browserMention = liveBrowserStore.buildBrowserContextMention();
    const consoleMention = liveBrowserStore.buildConsoleContextMention();

    const items: MentionPopoverItem[] = [];
    const seen = new Set<string>();
    const pushUnique = (item: MentionPopoverItem) => {
      if (seen.has(item.id)) return;
      seen.add(item.id);
      const haystack = `${item.label} ${item.detail ?? ''} ${item.path ?? ''} ${item.kind}`.toLowerCase();
      if (query && !haystack.includes(query)) return;
      items.push(item);
    };

    // Live Context (@browser, @console, @diff, @selection)
    const errorCount = browserState.consoleEntries.filter((e) => e.level === 'error').length;
    pushUnique({
      id: 'live:browser',
      kind: 'browser',
      label: '@browser',
      detail: browserState.currentUrl
        ? `${browserState.currentUrl} · ${browserMention.metadata ?? ''}`
        : 'Attach Live Browser URL, viewport, DOM snapshot & console',
      path: browserState.currentUrl ?? undefined,
      available: Boolean(browserState.currentUrl || browserState.open),
      payload: browserMention,
    });
    pushUnique({
      id: 'live:console',
      kind: 'console',
      label: '@console',
      detail:
        browserState.consoleEntries.length > 0
          ? `${browserState.consoleEntries.length} captured entries (${errorCount} errors)`
          : 'Attach Live Browser console warnings & errors',
      available: browserState.consoleEntries.length > 0,
      payload: consoleMention,
    });
    pushUnique({
      id: 'live:diff',
      kind: 'diff',
      label: '@diff',
      detail:
        changedCount > 0
          ? `${git?.branch ? `${git.branch} · ` : ''}${changedCount} changed path(s)`
          : 'Attach current git diff context',
      available: changedCount > 0,
      payload: {
        kind: 'diff',
        label: git?.branch ? `git diff (${git.branch})` : 'git diff',
        metadata: `${changedCount} changed path(s)`,
        content: [
          `Branch: ${git?.branch ?? 'unknown'}`,
          `Staged: ${(git?.staged_paths ?? []).join(', ') || 'none'}`,
          `Changed: ${(git?.changed_paths ?? []).join(', ') || 'none'}`,
        ].join('\n'),
      },
    });
    const activeSelection = activeEdCtx?.selection;
    const activeBuffer =
      activeEdCtx && editor.activeBuffer?.path === activeEdCtx.path ? editor.activeBuffer : null;
    let selectionExcerpt: string | undefined;
    if (activeBuffer?.text && activeSelection) {
      const lines = activeBuffer.text.split('\n');
      const startLine = Math.max(
        0,
        Math.min(activeSelection.anchor.line, activeSelection.active.line, lines.length - 1),
      );
      const endLine = Math.max(
        startLine,
        Math.min(Math.max(activeSelection.anchor.line, activeSelection.active.line), lines.length - 1),
      );
      selectionExcerpt = lines.slice(startLine, endLine + 1).join('\n').slice(0, 4000);
    }

    pushUnique({
      id: 'live:selection',
      kind: 'selection',
      label: '@selection',
      detail: activeEdCtx
        ? `${baseName(activeEdCtx.path)}${activeSelection ? ' · selection' : ' · active file'}`
        : 'Attach active editor selection',
      path: activeEdCtx?.path,
      available: Boolean(activeEdCtx),
      payload: {
        kind: 'selection',
        label: activeEdCtx ? baseName(activeEdCtx.path) : 'selection',
        path: activeEdCtx?.path,
        metadata: activeSelection ? 'Editor selection' : 'Active buffer',
        content: selectionExcerpt,
      },
    });

    // Skills & Rules (backend index + hydrated store sources)
    const skills = remoteMentions?.skills?.length ? remoteMentions.skills : storeState.availableSkills;
    for (const skill of skills) {
      pushUnique({
        id: `skill:${skill.name}`,
        kind: 'skill',
        label: skill.name,
        detail: skill.description || skill.path,
        path: skill.path,
        available: true,
        payload: {
          kind: 'skill',
          label: skill.name,
          path: skill.path,
          metadata: skill.scope,
        },
      });
    }

    const rules = remoteMentions?.rules?.length ? remoteMentions.rules : storeState.rulesInEffect;
    for (const rule of rules) {
      pushUnique({
        id: `rule:${rule.path}`,
        kind: 'rule',
        label: baseName(rule.path),
        detail: rule.active
          ? `${rule.scope} rule · active`
          : `${rule.scope} rule · ${rule.inactive_reason ?? 'skipped'}`,
        path: rule.path,
        available: rule.active,
        payload: {
          kind: 'rule',
          label: baseName(rule.path),
          path: rule.path,
          metadata: rule.scope,
        },
      });
    }

    // Files & Folders (strictly workspace-scoped; empty cleanly in Scratch / No Project mode)
    if (workspaceRoot) {
      for (const entry of remoteMentions?.items ?? []) {
        if (entry.kind === 'file' || entry.kind === 'folder') {
          pushUnique({
            id: `${entry.kind}:${entry.path}`,
            kind: entry.kind,
            label: entry.path,
            detail: entry.description ?? undefined,
            path: entry.path,
            available: true,
            payload: {
              kind: entry.kind,
              label: baseName(entry.path),
              path: entry.path,
            },
          });
        }
      }
      for (const file of workspaceFiles.slice(0, 60)) {
        pushUnique({
          id: `file:${file.path}`,
          kind: 'file',
          label: file.path,
          detail: file.open ? 'open tab' : undefined,
          path: file.path,
          available: true,
          payload: {
            kind: 'file',
            label: file.name,
            path: file.path,
          },
        });
      }
      for (const folder of workspaceFolders.slice(0, 30)) {
        pushUnique({
          id: `folder:${folder}`,
          kind: 'folder',
          label: folder,
          path: folder,
          available: true,
          payload: {
            kind: 'folder',
            label: baseName(folder),
            path: folder,
          },
        });
      }
    }

    return orderMentionItems(items).slice(0, 40);
  }, [
    atTrigger?.query,
    appSnapshot.bootstrap?.git,
    browserState,
    remoteMentions,
    storeState.availableSkills,
    storeState.rulesInEffect,
    workspaceRoot,
    workspaceFiles,
    workspaceFolders,
  ]);

  const slashItems = useMemo<SlashCommandItem[]>(() => {
    if (!slashOpen || !slashTrigger) return [];
    const skills = remoteMentions?.skills?.length ? remoteMentions.skills : storeState.availableSkills;
    return buildSlashCommands(slashTrigger.query, skills);
  }, [slashOpen, slashTrigger, remoteMentions?.skills, storeState.availableSkills]);

  const handleSelectMention = useCallback(
    (item: MentionPopoverItem) => {
      let payload = item.payload;
      if (item.kind === 'browser') {
        payload = liveBrowserStore.buildBrowserContextMention();
      } else if (item.kind === 'console') {
        payload = liveBrowserStore.buildConsoleContextMention();
      }
      addMentions([payload]);

      if (atTrigger) {
        const before = text.slice(0, atTrigger.start);
        const after = text.slice(atTrigger.end);
        const nextText = `${before}${after.startsWith(' ') ? after.slice(1) : after}`;
        const nextCursor = before.length;
        updateDraft({ text: nextText, selectionStart: nextCursor, selectionEnd: nextCursor });
        setCursorPos(nextCursor);
        setTimeout(() => {
          if (textareaRef.current) {
            textareaRef.current.focus();
            textareaRef.current.selectionStart = nextCursor;
            textareaRef.current.selectionEnd = nextCursor;
          }
        }, 0);
      }
      setDismissedTriggerKey(null);
    },
    [addMentions, atTrigger, text, updateDraft],
  );

  const executeSlashCommand = useCallback(
    (item: SlashCommandItem, rawText: string) => {
      const trimmed = rawText.trim();
      const firstToken = trimmed.split(/\s+/)[0] ?? '';
      const args = trimmed.slice(firstToken.length).trim();
      const localOnly = storeState.effectiveLocalOnly;

      setDismissedTriggerKey(null);

      if (item.badge === 'skill' && item.skill) {
        addMentions([
          {
            kind: 'skill',
            label: item.skill.name,
            path: item.skill.path,
            metadata: item.skill.scope,
          },
        ]);
        updateDraft({ text: args, selectionStart: args.length, selectionEnd: args.length });
        setCursorPos(args.length);
        setTimeout(() => textareaRef.current?.focus(), 0);
        return;
      }

      switch (item.id) {
        case 'builtin:deepen': {
          const snap = agentStore.getSnapshot();
          const matchedModel = findCatalogModel(
            snap.availableModels,
            resolveModelId(snap) ?? snap.selectedModel,
          );
          const cap = modelReasoningCapability(matchedModel);
          const options = getReasoningLevelOptions(cap);
          const highOption =
            options.find((opt) => opt.id.toLowerCase() === 'high') ??
            options.find((opt) => opt.id.toLowerCase() === 'xhigh') ??
            options[options.length - 1];
          const highTarget = highOption?.id ?? 'high';
          agentStore.setReasoningEffort(highTarget);
          updateDraft({ text: args, selectionStart: args.length, selectionEnd: args.length });
          setCursorPos(args.length);
          toastStore.pushLocal('info', `Deepen enabled: reasoning effort set to ${highTarget}.`);
          break;
        }
        case 'builtin:compact':
          updateDraft({ text: '', selectionStart: 0, selectionEnd: 0 });
          setCursorPos(0);
          void agentStore.compactActiveSession();
          break;
        case 'builtin:browser':
          updateDraft({ text: '', selectionStart: 0, selectionEnd: 0 });
          setCursorPos(0);
          liveBrowserStore.openWithUrl(args || undefined, localOnly);
          break;
        case 'builtin:plan':
          agentStore.setPermissionMode('read_only');
          updateDraft({ text: args, selectionStart: args.length, selectionEnd: args.length });
          setCursorPos(args.length);
          toastStore.pushLocal('info', 'Switched composer to Read-only plan mode.');
          break;
        case 'builtin:review': {
          const git = appSnapshot.bootstrap?.git;
          const changedCount = (git?.changed_paths.length ?? 0) + (git?.staged_paths.length ?? 0);
          addMentions([
            {
              kind: 'diff',
              label: git?.branch ? `git diff (${git.branch})` : 'git diff',
              metadata: `${changedCount} changed path(s)`,
              content: [
                `Branch: ${git?.branch ?? 'unknown'}`,
                `Staged: ${(git?.staged_paths ?? []).join(', ') || 'none'}`,
                `Changed: ${(git?.changed_paths ?? []).join(', ') || 'none'}`,
              ].join('\n'),
            },
          ]);
          const nextPrompt = args
            ? `Please review these changes: ${args}`
            : 'Please review the current workspace changes.';
          updateDraft({ text: nextPrompt, selectionStart: nextPrompt.length, selectionEnd: nextPrompt.length });
          setCursorPos(nextPrompt.length);
          break;
        }
        case 'builtin:new':
          updateDraft({ text: '', attachments: [], images: [], mentions: [], selectionStart: 0, selectionEnd: 0 });
          setCursorPos(0);
          void agentStore.requestNewSession();
          break;
      }
      setTimeout(() => textareaRef.current?.focus(), 0);
    },
    [addMentions, appSnapshot.bootstrap?.git, storeState.effectiveLocalOnly, updateDraft],
  );

  const attachImageFiles = useCallback(async (files: File[]) => {
    if (files.length === 0) return;
    setImageError(null);
    const existingCount = (draftRef.current.images ?? []).length;
    const remainingSlots = MAX_IMAGES_PER_MESSAGE - existingCount;
    if (remainingSlots <= 0) {
      setImageError(`Up to ${MAX_IMAGES_PER_MESSAGE} images can be attached per message.`);
      return;
    }

    const accepted: DraftImageAttachment[] = [];
    const errors: string[] = [];

    for (const file of files) {
      const mime = (file.type || '').toLowerCase();
      if (!isAllowedImageMime(mime)) {
        errors.push(`Unsupported image format (${mime || 'unknown'}). Allowed: PNG, JPEG, WebP, GIF.`);
        continue;
      }
      if (accepted.length >= remainingSlots) {
        errors.push(`Up to ${MAX_IMAGES_PER_MESSAGE} images can be attached per message.`);
        continue;
      }
      if (file.size > MAX_IMAGE_BYTES) {
        errors.push(
          `Image "${file.name || 'pasted-image'}" exceeds the 5 MB limit (${(file.size / (1024 * 1024)).toFixed(1)} MB).`,
        );
        continue;
      }
      try {
        const bytes = await readFileBytes(file);
        if (bytes.byteLength === 0) {
          errors.push(`Image "${file.name || 'pasted-image'}" is empty.`);
          continue;
        }
        if (bytes.byteLength > MAX_IMAGE_BYTES) {
          errors.push(
            `Image "${file.name || 'pasted-image'}" exceeds the 5 MB limit (${(bytes.byteLength / (1024 * 1024)).toFixed(1)} MB).`,
          );
          continue;
        }
        const dimensions = extractImageDimensions(bytes, mime);
        const data_base64 = bytesToBase64(bytes);
        const ext = mime === 'image/jpeg' ? 'jpg' : mime.split('/')[1] || 'png';
        const fallbackName = `pasted-image-${existingCount + accepted.length + 1}.${ext}`;
        accepted.push({
          id: `img_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 7)}`,
          kind: 'image',
          mime_type: mime,
          data_base64,
          name: file.name?.trim() || fallbackName,
          byte_length: bytes.byteLength,
          ...(dimensions ? { width: dimensions.width, height: dimensions.height } : {}),
        });
      } catch {
        errors.push(`Could not read image "${file.name || 'pasted-image'}".`);
      }
    }

    if (accepted.length > 0) {
      setImages((current) => [...current, ...accepted].slice(0, MAX_IMAGES_PER_MESSAGE));
    }
    if (errors.length > 0) {
      setImageError(errors[0]!);
    }
  }, [setImages]);

  const removeImageAttachment = useCallback((imageId: string) => {
    setImageError(null);
    setImages((current) => current.filter((img) => img.id !== imageId));
  }, [setImages]);

  const handlePaste = useCallback((event: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const clipboard = event.clipboardData;
    if (!clipboard) return;
    const imageFiles: File[] = [];
    if (clipboard.items && clipboard.items.length > 0) {
      for (const item of Array.from(clipboard.items)) {
        if (item.kind === 'file' || item.type.startsWith('image/')) {
          const file = item.getAsFile();
          if (file && (file.type.startsWith('image/') || item.type.startsWith('image/'))) {
            imageFiles.push(file);
          }
        }
      }
    }
    if (imageFiles.length === 0 && clipboard.files && clipboard.files.length > 0) {
      for (const file of Array.from(clipboard.files)) {
        if (file.type.startsWith('image/')) {
          imageFiles.push(file);
        }
      }
    }
    if (imageFiles.length === 0) return;
    event.preventDefault();
    void attachImageFiles(imageFiles);
  }, [attachImageFiles]);

  const handleDrop = (event: React.DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    setIsDragOver(false);
    const files = Array.from(event.dataTransfer.files);
    const imageFiles: File[] = [];
    const workspacePaths: string[] = [];

    for (const file of files) {
      const mime = (file.type || '').toLowerCase();
      if (mime.startsWith('image/')) {
        imageFiles.push(file);
        continue;
      }
      const path = (file as File & { path?: string }).path ?? '';
      if (!/^(?:[A-Za-z]:[\\/]|[\\/])/.test(path)) continue;
      const safe = safeWorkspaceRelativePath(workspaceRoot, path);
      if (safe) workspacePaths.push(safe);
    }

    if (workspacePaths.length > 0) {
      setAttachments((current) => Array.from(new Set([...current, ...workspacePaths])).slice(0, MAX_ATTACHMENTS));
    }
    if (imageFiles.length > 0) {
      void attachImageFiles(imageFiles);
    }
  };

  const filteredFiles = useMemo(() => {
    const query = attachQuery.trim().toLowerCase();
    const matches = query
      ? workspaceFiles.filter((file) => file.path.toLowerCase().includes(query))
      : workspaceFiles;
    return matches.slice(0, 80);
  }, [workspaceFiles, attachQuery]);

  const toggleAttachment = useCallback((path: string) => {
    setAttachments((current) => {
      if (current.includes(path)) return current.filter((entry) => entry !== path);
      if (current.length >= MAX_ATTACHMENTS) return current;
      return [...current, path];
    });
  }, [setAttachments]);

  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const modelTriggerRef = useRef<HTMLButtonElement>(null);
  const [containerWidth, setContainerWidth] = useState<number>(0);

  useEffect(() => {
    const el = containerRef.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    setContainerWidth(el.getBoundingClientRect().width);
    const observer = new ResizeObserver((entries) => {
      const nextWidth = entries[0]?.contentRect.width ?? el.getBoundingClientRect().width;
      setContainerWidth(nextWidth);
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const saved = draftRef.current;
    if (saved.selectionStart !== undefined) textareaRef.current?.setSelectionRange(
      saved.selectionStart, saved.selectionEnd ?? saved.selectionStart,
    );
  }, []);

  // Auto-resize textarea with smooth height transition
  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = 'auto';
    const computedHeight = Math.min(el.scrollHeight, 180);
    el.style.height = `${Math.max(computedHeight, 26)}px`;
  }, [text]);

  useEffect(() => {
    if (activeMenu !== 'model') {
      setModelError(null);
    }
  }, [activeMenu]);

  // Click outside to close any open floating menus
  useEffect(() => {
    const handleClickOutside = (e: MouseEvent) => {
      if (
        containerRef.current &&
        !containerRef.current.contains(e.target as Node)
      ) {
        setActiveMenu(null);
        setAttachOpen(false);
        setRulesOpen(false);
        if (activeTriggerKey) {
          setDismissedTriggerKey(activeTriggerKey);
        }
      }
    };
    document.addEventListener('pointerdown', handleClickOutside);
    return () => document.removeEventListener('pointerdown', handleClickOutside);
  }, [activeTriggerKey]);

  // Listen for draft restore events (e.g. from Rewind or Queue edit)
  useEffect(() => {
    const handleSetDraft = (e: Event) => {
      const customEvent = e as CustomEvent<{ text: string; surface?: 'main' | 'agents'; sessionId?: string }>;
      if (customEvent.detail?.surface && customEvent.detail.surface !== surface) return;
      if (customEvent.detail?.sessionId && customEvent.detail.sessionId !== sessionId) return;
      if (!customEvent.detail?.surface && (!document.hasFocus() ||
          !containerRef.current?.closest('[data-presentation]')?.contains(document.activeElement) &&
          !containerRef.current?.contains(document.activeElement))) return;
      if (customEvent.detail && typeof customEvent.detail.text === 'string') {
        setText(customEvent.detail.text);
        setTimeout(() => {
          if (textareaRef.current) {
            textareaRef.current.focus();
            textareaRef.current.selectionStart = textareaRef.current.value.length;
            textareaRef.current.selectionEnd = textareaRef.current.value.length;
          }
        }, 50);
      }
    };
    window.addEventListener('skarn:set-composer-draft', handleSetDraft);
    return () => {
      window.removeEventListener('skarn:set-composer-draft', handleSetDraft);
    };
  }, [surface, sessionId, setText]);

  const handleRefreshModels = useCallback(async () => {
    setModelError(null);
    try {
      return await agentStore.refreshModels();
    } catch (err: unknown) {
      const message = err instanceof Error ? err.message : String(err ?? '');
      setModelError(message || 'Could not refresh models. Check the provider connection.');
      return undefined;
    }
  }, []);

  const handleQueue = useCallback(async () => {
    if (!gate.ready) return;
    const trimmed = text.trim();
    const hasAnyAttachment = attachments.length > 0 || images.length > 0;
    const hasAnyMentions = mentions.length > 0;
    if (!trimmed && !hasAnyAttachment && !hasAnyMentions) return;
    const revision = draftRef.current.revision;
    const context = surface === 'main' ? activeEditorContext() ?? undefined : undefined;
    const attachmentDtos = hasAnyAttachment ? toAttachmentDtos(attachments, images) : undefined;
    const mentionDtos = hasAnyMentions ? mentions : undefined;
    const queued = await agentStore.queuePrompt(trimmed, permissionMode, context, attachmentDtos, mentionDtos);
    if (!queued) return;
    clearAcceptedDraft(revision);
    setCursorPos(0);
    setDismissedTriggerKey(null);
    setImageError(null);
    setHistoryIndex(-1);
    setSavedDraft('');
    setActiveMenu(null);
    setAttachOpen(false);
    setRulesOpen(false);
  }, [gate.ready, text, permissionMode, attachments, images, mentions, surface, clearAcceptedDraft]);

  const handleSteer = useCallback(async () => {
    if (!gate.ready) return;
    const trimmed = text.trim();
    const hasAnyAttachment = attachments.length > 0 || images.length > 0;
    const hasAnyMentions = mentions.length > 0;
    if (!trimmed && !hasAnyAttachment && !hasAnyMentions) return;
    const revision = draftRef.current.revision;
    const attachmentDtos = hasAnyAttachment ? toAttachmentDtos(attachments, images) : undefined;
    const mentionDtos = hasAnyMentions ? mentions : undefined;
    const expectedPrompt =
      trimmed ||
      (hasAnyMentions
        ? 'Please inspect the attached context.'
        : attachments.length > 0
        ? 'Please review the attached workspace files.'
        : 'Please inspect the attached image.');
    const previousMessages = agentStore.getSnapshot().messages;
    await agentStore.steerActiveTurn(trimmed, attachmentDtos, mentionDtos);
    if (!agentStore.getSnapshot().messages.some((message) => message.role === 'user' && message.content === expectedPrompt && !previousMessages.includes(message))) return;
    clearAcceptedDraft(revision);
    setCursorPos(0);
    setDismissedTriggerKey(null);
    setImageError(null);
    setHistoryIndex(-1);
    setSavedDraft('');
    setActiveMenu(null);
    setAttachOpen(false);
    setRulesOpen(false);
  }, [gate.ready, text, attachments, images, mentions, clearAcceptedDraft]);

  const handleSubmit = useCallback(() => {
    const hasAnyAttachment = attachments.length > 0 || images.length > 0;
    const hasAnyMentions = mentions.length > 0;
    if (inFlight) {
      if (!gate.ready) return;
      const trimmed = text.trim();
      if (trimmed || hasAnyAttachment || hasAnyMentions) {
        void handleQueue();
      } else {
        agentStore.stopActiveTurn();
      }
      return;
    }
    if (!gate.ready) return;
    const trimmed = text.trim();
    if (!trimmed && !hasAnyAttachment && !hasAnyMentions) return;
    const context = surface === 'main' ? activeEditorContext() ?? undefined : undefined;
    const revision = draftRef.current.revision;
    const attachmentDtos = hasAnyAttachment ? toAttachmentDtos(attachments, images) : undefined;
    const mentionDtos = hasAnyMentions ? mentions : undefined;
    const accepted = mentionDtos
      ? agentStore.sendUserMessage(trimmed, false, context, attachmentDtos, mentionDtos)
      : attachmentDtos
      ? agentStore.sendUserMessage(trimmed, false, context, attachmentDtos)
      : agentStore.sendUserMessage(trimmed, false, context);
    if (!accepted) return;
    clearAcceptedDraft(revision);
    setCursorPos(0);
    setDismissedTriggerKey(null);
    setImageError(null);
    setHistoryIndex(-1);
    setSavedDraft('');
    setActiveMenu(null);
    setAttachOpen(false);
    setRulesOpen(false);
  }, [inFlight, gate.ready, text, attachments, images, mentions, handleQueue, surface, clearAcceptedDraft]);

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (mentionOpen) {
      if (e.key === 'ArrowDown' && mentionItems.length > 0) {
        e.preventDefault();
        setActiveMentionIndex((cur) => (cur + 1) % mentionItems.length);
        return;
      }
      if (e.key === 'ArrowUp' && mentionItems.length > 0) {
        e.preventDefault();
        setActiveMentionIndex((cur) => (cur - 1 + mentionItems.length) % mentionItems.length);
        return;
      }
      if ((e.key === 'Enter' || e.key === 'Tab') && !e.shiftKey && mentionItems.length > 0) {
        e.preventDefault();
        const picked = mentionItems[activeMentionIndex] ?? mentionItems[0];
        if (picked) handleSelectMention(picked);
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        setDismissedTriggerKey(activeTriggerKey);
        return;
      }
    }

    if (slashOpen) {
      if (e.key === 'ArrowDown' && slashItems.length > 0) {
        e.preventDefault();
        setActiveSlashIndex((cur) => (cur + 1) % slashItems.length);
        return;
      }
      if (e.key === 'ArrowUp' && slashItems.length > 0) {
        e.preventDefault();
        setActiveSlashIndex((cur) => (cur - 1 + slashItems.length) % slashItems.length);
        return;
      }
      if ((e.key === 'Enter' || e.key === 'Tab') && !e.shiftKey && slashItems.length > 0) {
        e.preventDefault();
        const picked = slashItems[activeSlashIndex] ?? slashItems[0];
        if (picked) executeSlashCommand(picked, text);
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        setDismissedTriggerKey(activeTriggerKey);
        return;
      }
    }

    if (e.key === 'Tab' && e.shiftKey) {
      e.preventDefault();
      const idx = MODE_OPTIONS.findIndex((m) => m.id === permissionMode);
      const next = MODE_OPTIONS[(idx + 1) % MODE_OPTIONS.length]!;
      agentStore.setPermissionMode(next.id);
      return;
    }

    if (e.key === 'Enter') {
      if (e.shiftKey) {
        // Shift+Enter inserts newline
        return;
      }
      e.preventDefault();
      if (e.ctrlKey || e.metaKey) {
        // Ctrl+Enter or Cmd+Enter: Steer immediately!
        if (text.trim() || attachments.length > 0 || images.length > 0 || mentions.length > 0) {
          handleSteer();
        }
        return;
      }
      if (inFlight) {
        if (!gate.ready) return;
        if (text.trim() || attachments.length > 0 || images.length > 0 || mentions.length > 0) {
          void handleQueue();
        } else {
          agentStore.stopActiveTurn();
        }
      } else {
        handleSubmit();
      }
      return;
    }

    if (e.key === 'Escape') {
      if (activeMenu) {
        setActiveMenu(null);
        return;
      }
      if (inFlight) {
        e.preventDefault();
        agentStore.stopActiveTurn();
        return;
      }
    }

    // Up / Down arrow prompt history recall on single-line or empty input
    if (e.key === 'ArrowUp' && !text.includes('\n')) {
      if (promptHistory.length === 0) return;
      e.preventDefault();
      if (historyIndex === -1) {
        setSavedDraft(text);
        const nextIndex = 0;
        setHistoryIndex(nextIndex);
        setText(promptHistory[nextIndex] || '');
      } else if (historyIndex < promptHistory.length - 1) {
        const nextIndex = historyIndex + 1;
        setHistoryIndex(nextIndex);
        setText(promptHistory[nextIndex] || '');
      }
    } else if (e.key === 'ArrowDown' && !text.includes('\n')) {
      if (historyIndex > 0) {
        e.preventDefault();
        const nextIndex = historyIndex - 1;
        setHistoryIndex(nextIndex);
        setText(promptHistory[nextIndex] || '');
      } else if (historyIndex === 0) {
        e.preventDefault();
        setHistoryIndex(-1);
        setText(savedDraft);
      }
    }
  };

  const currentMode =
    MODE_OPTIONS.find((m) => m.id === permissionMode) || MODE_OPTIONS[0];
  const CurrentModeIcon = currentMode.icon;

  const sendableModelId = resolveModelId(storeState);
  const rawMatchedModel = findCatalogModel(
    availableModels,
    sendableModelId ?? selectedModelId,
  );

  const reasoningCapability = modelReasoningCapability(rawMatchedModel);
  const effortControlVisible = isReasoningControlVisible(reasoningCapability);
  const effectiveEffort = resolveEffectiveReasoningEffort(
    reasoningEffort ?? storeState.reasoningEffort,
    reasoningCapability,
  );
  const availableEffortOptions = useMemo(
    () => getReasoningLevelOptions(reasoningCapability),
    [reasoningCapability],
  );
  const showNonVisionWarning =
    images.length > 0 && rawMatchedModel !== undefined && rawMatchedModel.supports_vision === false;

  const displayModelName = rawMatchedModel
    ? rawMatchedModel.available
      ? rawMatchedModel.display_name || rawMatchedModel.id
      : `${rawMatchedModel.display_name || rawMatchedModel.id} (Unavailable)`
    : sendableModelId ??
      (selectedModelId.trim()
        ? `${selectedModelId.trim()} (Unavailable)`
        : availableModels.length === 0
        ? 'No model'
        : 'Select a model');

  const sendBlocked = !inFlight && !gate.ready;
  const wordCount = text.trim() ? text.trim().split(/\s+/).length : 0;
  const rulesInEffect = storeState.rulesInEffect;
  const activeRulesCount = rulesInEffect.filter((rule) => rule.active).length;
  const skippedRulesCount = Math.max(0, rulesInEffect.length - activeRulesCount);
  const hasRules = activeRulesCount > 0 || skippedRulesCount > 0;
  const isNarrowDock = Boolean(compact) || (containerWidth > 0 && containerWidth < 440);
  const showRulesLabel = !isNarrowDock && hasRules;
  const hasExistingTurns = storeState.messages.some(
    (msg) => msg.role === 'user' || msg.role === 'assistant',
  );
  const estimatedSessionTokens = estimateSessionTokens(
    storeState.messages,
    storeState.metrics.totalTokens,
  );
  const fullModelLabel = rawMatchedModel?.id || selectedModelId || displayModelName;
  const composerModelLabel = isNarrowDock ? shortModelSlug(displayModelName) : displayModelName;
  const activeContextWindow =
    storeState.contextUsage && storeState.contextUsage.context_window > 0
      ? storeState.contextUsage.context_window
      : rawMatchedModel?.context_window && rawMatchedModel.context_window > 0
      ? rawMatchedModel.context_window
      : 128_000;
  const effectiveContextUsage: ContextWindowUsageDto =
    storeState.contextUsage && storeState.contextUsage.context_window > 0
      ? {
          ...storeState.contextUsage,
          context_window:
            rawMatchedModel?.context_window && rawMatchedModel.context_window > 0
              ? rawMatchedModel.context_window
              : storeState.contextUsage.context_window,
        }
      : {
          used_tokens: estimatedSessionTokens,
          context_window: activeContextWindow,
          compaction_threshold_ratio: 0.85,
          system_and_tools_tokens: Math.min(estimatedSessionTokens, 1200),
          messages_tokens: Math.max(0, estimatedSessionTokens - Math.min(estimatedSessionTokens, 1200)),
          attachments_tokens: images.length * 256,
          is_estimated: true,
        };

  return (
    <div
      ref={containerRef}
      data-composer-surface={surface}
      data-narrow-dock={isNarrowDock ? 'true' : 'false'}
      className={`agent-composer composer-console hero-composer-card ${isNarrowDock ? 'is-narrow-dock ' : ''}${isFocused ? 'is-focused' : ''} ${
        inFlight ? 'is-in-flight' : ''
      }${isDragOver ? ' is-drag-over' : ''}`}
      onDragOver={(event) => {
        if (!Array.from(event.dataTransfer.types).includes('Files')) return;
        event.preventDefault();
        setIsDragOver(true);
      }}
      onDragLeave={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setIsDragOver(false);
      }}
      onDrop={handleDrop}
    >
      {/* 1. Attached images (in-memory base64 thumbnails) */}
      {images.length > 0 && (
        <div className="agent-image-chips" role="list" aria-label="Attached images">
          {images.map((img) => (
            <div className="agent-image-chip" role="listitem" key={img.id} title={img.name}>
              <img
                className="agent-image-thumb"
                src={`data:${img.mime_type};base64,${img.data_base64}`}
                alt={img.name}
              />
              <div className="agent-image-meta">
                <span className="agent-image-name">{img.name}</span>
                <span className="agent-image-dims tabular-nums">
                  {img.width && img.height ? `${img.width}×${img.height} · ` : ''}
                  {formatImageSize(img.byte_length)}
                </span>
              </div>
              <button
                type="button"
                className="agent-attach-chip-remove"
                aria-label={`Remove image ${img.name}`}
                onClick={() => removeImageAttachment(img.id)}
              >
                <X size={10} aria-hidden="true" />
              </button>
            </div>
          ))}
        </div>
      )}

      {imageError && (
        <div className="composer-image-error" role="alert">
          <ProblemsDiagGlyph size={12} className="composer-blocked-icon" aria-hidden="true" />
          <span className="composer-image-error-text">{imageError}</span>
          <button
            type="button"
            className="agent-attach-chip-remove"
            aria-label="Dismiss image error"
            onClick={() => setImageError(null)}
          >
            <X size={10} aria-hidden="true" />
          </button>
        </div>
      )}

      {showNonVisionWarning && (
        <div className="composer-vision-warning" role="status" aria-live="polite">
          <ProblemsDiagGlyph size={12} className="composer-blocked-icon" aria-hidden="true" />
          <span>
            {rawMatchedModel?.display_name ?? rawMatchedModel?.id} does not support vision inputs. Switch to a vision-capable model or remove attached images.
          </span>
        </div>
      )}

      {/* 1b. Attached workspace files & @ context mentions */}
      {(attachments.length > 0 || mentions.length > 0) && (
        <div className="agent-attach-chips" role="list" aria-label="Attached files">
          {attachments.map((path) => (
            <span className="agent-attach-chip" role="listitem" key={path} title={path}>
              <span className="agent-attach-chip-at" aria-hidden="true">@</span>
              {attachmentFileIcon(path)}
              <button type="button" className="agent-attach-chip-name" aria-label={`Preview attachment ${baseName(path)}`}
                onClick={() => onPreviewAttachment ? onPreviewAttachment(path) : void editorStore.openPath(path, { preview: true })}>{baseName(path)}</button>
              <button
                type="button"
                className="agent-attach-chip-remove"
                aria-label={`Remove attachment ${baseName(path)}`}
                onClick={() => toggleAttachment(path)}
              >
                <X size={10} aria-hidden="true" />
              </button>
            </span>
          ))}
          {mentions.map((mention) => (
            <span
              className={`composer-mention-chip kind-${mention.kind}`}
              role="listitem"
              key={mentionKey(mention)}
              title={mention.path || mention.metadata || mention.label}
            >
              <span className="composer-mention-chip-kind">{mention.kind}</span>
              <span className="composer-mention-chip-label">{mention.label}</span>
              <button
                type="button"
                className="composer-mention-chip-remove"
                aria-label={`Remove mention ${mention.label}`}
                onClick={() => removeMention(mention)}
              >
                <X size={10} aria-hidden="true" />
              </button>
            </span>
          ))}
        </div>
      )}

      {/* 3. Smooth Auto-Expanding Text Input Area */}
      <div className="composer-input-row">
        {!isFocused && !text && (
          <p
            className="agent-composer-placeholder"
            onClick={() => textareaRef.current?.focus()}
          >
            {gate.reason === 'no_workspace'
              ? 'Open a folder to let the agent read and write…'
              : gate.reason === 'no_model'
              ? 'Choose a provider to start…'
              : 'Ask anything… (@ context, / commands)'}
          </p>
        )}
        <textarea
          ref={textareaRef}
          className="composer-textarea"
          value={text}
          onChange={(e) => {
            const nextVal = e.target.value;
            const nextCursor = e.target.selectionStart ?? nextVal.length;
            const nextEnd = e.target.selectionEnd ?? nextCursor;
            updateDraft({ text: nextVal, selectionStart: nextCursor, selectionEnd: nextEnd });
            setCursorPos(nextCursor);
          }}
          onPaste={handlePaste}
          onKeyDown={handleKeyDown}
          onFocus={() => setIsFocused(true)}
          onBlur={() => setIsFocused(false)}
          onSelect={(event) => {
            const selStart = event.currentTarget.selectionStart;
            const selEnd = event.currentTarget.selectionEnd;
            updateDraft({ selectionStart: selStart, selectionEnd: selEnd });
            setCursorPos(selStart);
          }}
          rows={1}
          aria-label="Composer prompt input"
          placeholder=""
        />
      </div>

      {/* 3. Blocked-send explanation (no workspace / no model) */}
      {!gate.ready && (
        <div
          className="composer-send-blocked"
          role="status"
          aria-live="polite"
        >
          <ProblemsDiagGlyph size={12} className="composer-blocked-icon" aria-hidden="true" />
          <span>{gate.message}</span>
        </div>
      )}

      {/* 4. Floating Dropdowns */}

      {/* Permission Mode Selector */}
      {activeMenu === 'mode' && (
        <div id="composer-mode-menu" className="composer-floating-menu mode-menu scale-in-menu" role="menu">
          <div className="floating-menu-header">
            <span>Permission Mode</span>
            <kbd className="composer-kbd-hint">Shift+Tab</kbd>
          </div>
          {MODE_OPTIONS.map((opt) => {
            const Icon = opt.icon;
            const isSelected = opt.id === permissionMode;
            return (
              <button
                key={opt.id}
                type="button"
                className={`floating-menu-item ${isSelected ? 'is-selected' : ''}`}
                role="menuitem"
                onClick={() => {
                  agentStore.setPermissionMode(opt.id);
                  setActiveMenu(null);
                }}
              >
                <div className={`menu-icon-wrap ${opt.colorClass}`}>
                  <Icon size={14} />
                </div>
                <div className="menu-item-text">
                  <div className="item-title-row">
                    <span className="item-title">{opt.label}</span>
                  </div>
                  <div className="item-desc">{opt.description}</div>
                </div>
                {isSelected && <Check size={13} className="menu-check text-ok" />}
              </button>
            );
          })}
        </div>
      )}

      {/* Model Selector Popover — Studio v3 searchable 2-row layout */}
      {activeMenu === 'model' && (
        <ModelPickerPopover
          id="composer-model-menu"
          models={availableModels}
          selectedModelId={selectedModelId}
          activeProviderId={appSnapshot.bootstrap?.active_provider_id ?? null}
          disabledProviders={appSnapshot.bootstrap?.settings.disabled_providers ?? []}
          envelopeContext={
            appSnapshot.bootstrap
              ? {
                  core_instance_id: appSnapshot.bootstrap.core_instance_id,
                  workspace_id: appSnapshot.bootstrap.workspace.id,
                  session_id: null,
                }
              : agentStore.getEnvelopeContext()
          }
          placement="up"
          refreshError={modelError}
          hasExistingTurns={hasExistingTurns}
          estimatedSessionTokens={estimatedSessionTokens}
          onHandoffModel={(targetModelId, compactMode) =>
            agentStore.handoffSessionModel(targetModelId, compactMode)
          }
          onSelectModel={(modelId) => {
            void agentStore.setSelectedModel(modelId);
            setActiveMenu(null);
          }}
          onClose={() => setActiveMenu(null)}
          onRefreshModels={handleRefreshModels}
          onManageProviderModels={() => {
            window.dispatchEvent(new CustomEvent('skarn:open-settings'));
            setActiveMenu(null);
          }}
          returnFocusRef={modelTriggerRef}
        />
      )}

      {/* Dynamic Reasoning Effort / Budget / Passthrough Dropdown */}
      {activeMenu === 'effort' && effortControlVisible && reasoningCapability.kind !== 'toggle' && (
        <div id="composer-effort-menu" className="composer-floating-menu effort-menu scale-in-menu" role="menu">
          <div className="floating-menu-header">
            {reasoningCapability.kind === 'budget'
              ? 'Thinking Budget'
              : reasoningCapability.supports_custom_passthrough && reasoningCapability.kind === 'none'
              ? 'Reasoning Passthrough'
              : 'Reasoning Effort'}
          </div>
          {reasoningCapability.supports_custom_passthrough && reasoningCapability.kind === 'none' && (
            <button
              type="button"
              className={`floating-menu-item ${!effectiveEffort ? 'is-selected' : ''}`}
              role="menuitem"
              onClick={() => {
                void agentStore.setReasoningEffort(null);
                setActiveMenu(null);
              }}
            >
              <Zap size={13} className="text-amber-400 flex-shrink-0" />
              <div className="menu-item-text">
                <div className="item-title-row">
                  <span className="item-title">Default</span>
                  <span className="effort-default-badge">Omit</span>
                </div>
                <div className="item-desc">Leave reasoning_effort unset on the request</div>
              </div>
              {!effectiveEffort && <Check size={13} className="menu-check text-ok" />}
            </button>
          )}
          {availableEffortOptions.map((opt) => {
            const isSelected = effectiveEffort?.toLowerCase() === opt.id.toLowerCase();
            return (
              <button
                key={opt.id}
                type="button"
                className={`floating-menu-item ${isSelected ? 'is-selected' : ''}`}
                role="menuitem"
                onClick={() => {
                  void agentStore.setReasoningEffort(opt.id);
                  setActiveMenu(null);
                }}
              >
                <Zap size={13} className="text-amber-400 flex-shrink-0" />
                <div className="menu-item-text">
                  <div className="item-title-row">
                    <span className="item-title">{opt.label}</span>
                    {opt.isDefault && <span className="effort-default-badge">Default</span>}
                  </div>
                  <div className="item-desc">{opt.description}</div>
                </div>
                {isSelected && <Check size={13} className="menu-check text-ok" />}
              </button>
            );
          })}
          {reasoningCapability.supports_custom_passthrough && (
            <form
              className="effort-custom-row"
              onSubmit={(event) => {
                event.preventDefault();
                const trimmedCustom = customEffortInput.trim();
                if (!trimmedCustom) return;
                void agentStore.setReasoningEffort(trimmedCustom);
                setCustomEffortInput('');
                setActiveMenu(null);
              }}
            >
              <input
                type="text"
                className="effort-custom-input"
                value={customEffortInput}
                onChange={(event) => setCustomEffortInput(event.target.value)}
                placeholder="Custom effort value…"
                aria-label="Custom reasoning effort"
              />
              <button
                type="submit"
                className="effort-custom-apply"
                disabled={!customEffortInput.trim()}
              >
                Set
              </button>
            </form>
          )}
        </div>
      )}

      {/* 4b. Workspace file picker. Only real tree entries and open tabs. */}
      {attachOpen && (
        <div
          className="agent-attach-menu"
          role="dialog"
          aria-label="Attach workspace files"
          onKeyDown={(event) => {
            if (event.key === 'Escape') {
              event.stopPropagation();
              setAttachOpen(false);
            }
          }}
        >
          <div className="agent-attach-menu-head">
            <span className="agent-attach-menu-title">Attach workspace files</span>
            <span className="agent-attach-menu-count">
              {attachments.length}/{MAX_ATTACHMENTS}
            </span>
          </div>
          <input
            className="agent-attach-search"
            value={attachQuery}
            onChange={(event) => setAttachQuery(event.target.value)}
            placeholder="Search workspace files…"
            aria-label="Search workspace files"
            autoFocus
          />
          <div className="agent-attach-list" role="listbox" aria-label="Workspace files" aria-multiselectable="true">
            {workspaceFiles.length === 0 ? (
              <p className="agent-attach-empty">Open a folder to attach workspace files.</p>
            ) : filteredFiles.length === 0 ? (
              <p className="agent-attach-empty">No files match “{attachQuery.trim()}”.</p>
            ) : (
              filteredFiles.map((file) => {
                const selected = attachments.includes(file.path);
                const atLimit = !selected && attachments.length >= MAX_ATTACHMENTS;
                return (
                  <button
                    key={file.path}
                    type="button"
                    role="option"
                    aria-selected={selected}
                    className={`agent-attach-file${selected ? ' is-selected' : ''}`}
                    title={file.path}
                    disabled={atLimit}
                    onClick={() => toggleAttachment(file.path)}
                  >
                    <FileText size={12} className="agent-attach-file-icon" aria-hidden="true" />
                    <span className="agent-attach-file-name">{file.name}</span>
                    <span className="agent-attach-file-path">{file.path}</span>
                    {file.open && <span className="agent-attach-file-open">open</span>}
                    {selected && <Check size={12} className="agent-attach-file-check" aria-hidden="true" />}
                  </button>
                );
              })
            )}
          </div>
        </div>
      )}

      {/* 4c. Rules in effect popover (active global/workspace vs untrusted-skipped) */}
      {rulesOpen && (
        <div
          id="composer-rules-popover"
          className="composer-rules-popover"
          role="dialog"
          aria-label="Rules in effect"
          onKeyDown={(event) => {
            if (event.key === 'Escape') {
              event.stopPropagation();
              setRulesOpen(false);
            }
          }}
        >
          <div className="composer-rules-header">
            <span className="composer-rules-title">
              Rules in effect ({activeRulesCount} active / {rulesInEffect.length - activeRulesCount} skipped)
            </span>
            <span
              className={`composer-rules-trust-pill ${
                storeState.workspaceTrusted ? 'is-trusted' : 'is-untrusted'
              }`}
            >
              {storeState.workspaceTrusted ? (
                <VerifiedCheckGlyph size={11} aria-hidden="true" />
              ) : (
                <ProblemsDiagGlyph size={11} aria-hidden="true" />
              )}
              <span>{storeState.workspaceTrusted ? 'Trusted workspace' : 'Untrusted workspace'}</span>
            </span>
          </div>
          {rulesInEffect.length === 0 ? (
            <p className="composer-rules-empty">No AGENTS.md or .skarn/rules sources loaded.</p>
          ) : (
            <ul className="composer-rules-list">
              {rulesInEffect.map((rule) => {
                const untrustedSkip =
                  !rule.active &&
                  (rule.inactive_reason === 'workspace_untrusted' || !storeState.workspaceTrusted);
                return (
                  <li
                    key={`${rule.scope}:${rule.path}`}
                    className={`composer-rule-item ${rule.active ? 'is-active' : 'is-skipped'}`}
                  >
                    <div className="composer-rule-top">
                      <span className="composer-rule-scope">{rule.scope}</span>
                      <span className={`composer-rule-status ${rule.active ? 'is-active' : 'is-skipped'}`}>
                        {rule.active ? (
                          <VerifiedCheckGlyph size={10} aria-hidden="true" />
                        ) : (
                          <ProblemsDiagGlyph size={10} aria-hidden="true" />
                        )}
                        <span>
                          {rule.active
                            ? 'Active'
                            : untrustedSkip
                            ? 'Skipped (untrusted)'
                            : rule.inactive_reason ?? 'Skipped'}
                        </span>
                      </span>
                    </div>
                    <div className="composer-rule-path" title={rule.path}>
                      {rule.path}
                    </div>
                    {rule.digest && (
                      <span className="composer-rule-digest tabular-nums">
                        sha256: {rule.digest.slice(0, 12)}
                      </span>
                    )}
                    {untrustedSkip && (
                      <span className="composer-rule-note">
                        Cannot widen mode or override local_only
                      </span>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      )}

      {/* 4d. Floating @ Context Mentions Popover */}
      <ComposerMentionPopover
        open={mentionOpen}
        query={atTrigger?.query ?? ''}
        items={mentionItems}
        activeIndex={activeMentionIndex}
        hasWorkspace={Boolean(workspaceRoot)}
        loading={mentionLoading}
        onHighlight={setActiveMentionIndex}
        onSelect={handleSelectMention}
        onClose={() => setDismissedTriggerKey(activeTriggerKey)}
      />

      {/* 4e. Floating / Slash Commands Popover */}
      <ComposerSlashPopover
        open={slashOpen}
        query={slashTrigger?.query ?? ''}
        items={slashItems}
        activeIndex={activeSlashIndex}
        onHighlight={setActiveSlashIndex}
        onSelect={(item) => executeSlashCommand(item, text)}
        onClose={() => setDismissedTriggerKey(activeTriggerKey)}
      />

      {/* 5. Bottom Toolbar (Two-sided: Left = Attach/Model/Effort/Rules, Right = Permissions + Send/Stop) */}
      <div className="composer-toolbar">
        <div className="toolbar-row toolbar-row-controls">
          <div className="toolbar-left">
            {/* Attach workspace files. Paths only, read by the agent's tools. */}
            <button
              type="button"
              className={`composer-pill attach-pill${attachOpen ? ' is-open' : ''}`}
              onClick={() => setAttachOpen((open) => !open)}
              disabled={workspaceFiles.length === 0}
              title={
                workspaceFiles.length === 0
                  ? 'Open a folder to attach workspace files'
                  : 'Attach workspace files for this prompt'
              }
              aria-label="Attach workspace files"
              aria-haspopup="dialog"
              aria-expanded={attachOpen}
            >
              <AttachPinGlyph size={12} />
              <span className="pill-text">Attach</span>
              {attachments.length > 0 && (
                <span className="agent-attach-count tabular-nums">{attachments.length}</span>
              )}
            </button>

            {/* Model Selector Pill with Provider Indicator */}
            <button
              ref={modelTriggerRef}
              type="button"
              className="composer-pill model-pill"
              title="Active Model: click to switch or search"
              onClick={() => setActiveMenu((cur) => (cur === 'model' ? null : 'model'))}
              aria-haspopup="menu"
              aria-expanded={activeMenu === 'model'}
              aria-controls={activeMenu === 'model' ? 'composer-model-menu' : undefined}
            >
              <span className="model-dot" />
              <span className="pill-text" title={fullModelLabel}>{composerModelLabel}</span>
              <ChevronDown size={11} className="pill-chevron" />
            </button>

            {/* Dynamic Reasoning Effort Control ("Live or Absent") */}
            {effortControlVisible && (
              reasoningCapability.kind === 'toggle' ? (
                reasoningCapability.mandatory ? (
                  <button
                    type="button"
                    className="composer-pill effort-pill effort-toggle is-locked"
                    disabled
                    aria-pressed="true"
                    title="Thinking is always enabled on this model"
                  >
                    <ToggleOnGlyph size={14} className="effort-icon" />
                    <span className="pill-text">Thinking on</span>
                  </button>
                ) : (
                  <button
                    type="button"
                    className={`composer-pill effort-pill effort-toggle${effectiveEffort === 'enabled' ? ' is-open' : ''}`}
                    aria-pressed={effectiveEffort === 'enabled'}
                    title={effectiveEffort === 'enabled' ? 'Disable model thinking' : 'Enable model thinking'}
                    onClick={() =>
                      void agentStore.setReasoningEffort(effectiveEffort === 'enabled' ? 'disabled' : 'enabled')
                    }
                  >
                    {effectiveEffort === 'enabled' ? (
                      <ToggleOnGlyph size={14} className="effort-icon" />
                    ) : (
                      <ToggleOffGlyph size={14} className="effort-icon" />
                    )}
                    <span className="pill-text">Thinking</span>
                  </button>
                )
              ) : (
                <button
                  type="button"
                  className="composer-pill effort-pill"
                  onClick={() => setActiveMenu((cur) => (cur === 'effort' ? null : 'effort'))}
                  title={
                    reasoningCapability.kind === 'budget'
                      ? 'Thinking budget'
                      : reasoningCapability.supports_custom_passthrough && reasoningCapability.kind === 'none'
                      ? 'Custom reasoning passthrough'
                      : 'Reasoning effort'
                  }
                  aria-haspopup="menu"
                  aria-expanded={activeMenu === 'effort'}
                  aria-controls={activeMenu === 'effort' ? 'composer-effort-menu' : undefined}
                >
                  <AutoEditBoltGlyph size={12} className="effort-icon" />
                  <span className="pill-text">{formatReasoningLevelLabel(effectiveEffort, reasoningCapability)}</span>
                  <ChevronDown size={11} className="pill-chevron" />
                </button>
              )
            )}

            {/* Rules in effect indicator (icon-only unless rules exist) */}
            <button
              type="button"
              className={`composer-pill rules-pill${rulesOpen ? ' is-open' : ''}${!showRulesLabel ? ' is-icon-only' : ''}`}
              onClick={() => setRulesOpen((open) => !open)}
              title={`Rules in effect (${activeRulesCount}) — inspect loaded AGENTS.md and .skarn/rules sources`}
              aria-label={`Rules in effect (${activeRulesCount})`}
              aria-haspopup="dialog"
              aria-expanded={rulesOpen}
              aria-controls={rulesOpen ? 'composer-rules-popover' : undefined}
            >
              <RulesScrollGlyph size={12} />
              {showRulesLabel && (
                <span className="pill-text">Rules ({activeRulesCount})</span>
              )}
            </button>
          </div>

          <div className="toolbar-right">
            {/* Prompt word count (measured, not estimated) */}
            {text.trim() && !isNarrowDock && (
              <span className="composer-token-pill tabular-nums" title="Word count for this prompt">
                {wordCount}w
              </span>
            )}

            {/* Claude Code-style Context Window telemetry ring & popover */}
            <ContextWindowIndicator
              usage={effectiveContextUsage}
              fallbackContextWindow={activeContextWindow}
              modelLabel={fullModelLabel}
              inFlight={inFlight}
              compactDisabled={!hasExistingTurns}
              onCompact={() => agentStore.compactActiveSession()}
            />

            {/* Permission Mode pill immediately left of Send / Stop */}
            <button
              type="button"
              className="composer-pill mode-pill"
              onClick={() => setActiveMenu((cur) => (cur === 'mode' ? null : 'mode'))}
              title="Toggle permission policy (Shift+Tab to cycle)"
              aria-haspopup="menu"
              aria-expanded={activeMenu === 'mode'}
              aria-controls={activeMenu === 'mode' ? 'composer-mode-menu' : undefined}
            >
              <CurrentModeIcon size={13} className={currentMode.colorClass} />
              <span className="pill-text">{currentMode.label}</span>
              {!isNarrowDock && <kbd className="composer-kbd-hint" aria-hidden="true">Shift+Tab</kbd>}
              <ChevronDown size={11} className="pill-chevron" />
            </button>

            {/* In-Flight Actions vs Send/Stop Button */}
            {inFlight && (text.trim() || attachments.length > 0 || images.length > 0 || mentions.length > 0) ? (
              <div className="composer-inflight-actions-group">
                {/* Steer button (Ctrl+Enter) */}
                <button
                  type="button"
                  className="composer-action-pill composer-steer-btn"
                  onClick={handleSteer}
                  disabled={!gate.ready}
                  title="Steer active run (Ctrl+Enter): inject urgent course correction directive"
                  aria-label="Steer active run"
                >
                  <DirectSend size={12} className="btn-icon" />
                  <span className="pill-text">Steer</span>
                </button>

                {/* Queue button (Enter) */}
                <button
                  type="button"
                  className="composer-action-pill composer-queue-btn"
                  onClick={handleQueue}
                  disabled={!gate.ready}
                  title="Queue prompt (Enter): runs automatically when active turn completes"
                  aria-label="Queue prompt"
                >
                  <Plus size={12} className="btn-icon" />
                  <span className="pill-text">Queue</span>
                </button>

                {/* Stop button (Esc) */}
                <button
                  type="button"
                  className="composer-send-btn is-stop"
                  onClick={() => agentStore.stopActiveTurn()}
                  title="Stop execution (Esc)"
                  aria-label="Stop"
                >
                  <StopSquareGlyph size={12} />
                </button>
              </div>
            ) : (
              /* Primary Inverted Send / Crimson Stop Keycap */
              <button
                type="button"
                className={`composer-send-btn ${inFlight ? 'is-stop' : ''} ${
                  (text.trim() || attachments.length > 0 || images.length > 0 || mentions.length > 0) && gate.ready ? 'has-text' : ''
                } ${sendBlocked ? 'is-blocked' : ''}`}
                onClick={handleSubmit}
                disabled={sendBlocked}
                aria-disabled={sendBlocked}
                title={
                  sendBlocked
                    ? gate.message ?? 'Sending is unavailable'
                    : inFlight
                    ? 'Stop execution (Esc)'
                    : 'Send prompt (Enter)'
                }
                aria-label={inFlight ? 'Stop' : 'Send'}
              >
                {inFlight ? <StopSquareGlyph size={12} /> : <SendArrowGlyph size={14} />}
              </button>
            )}
          </div>
        </div>
      </div>

      {/* 6. VoiceBeam AI activity meter at the bottom edge */}
      <VoiceBeam active={inFlight} level={streamingActivityLevel} />
    </div>
  );
};
