import { memo } from 'react';
import { Icon } from '../../../components/Icon';
import { GlobeGlyph } from '../../../components/icons';
import type { ContextMentionDto, ContextMentionKindDto } from '../../../bridge/bridge';

export type MentionPopoverItem = {
  id: string;
  kind: ContextMentionKindDto;
  label: string;
  detail?: string;
  path?: string;
  available: boolean;
  hint?: string;
  payload: ContextMentionDto;
};

type MentionGroupSpec = {
  key: string;
  title: string;
  kinds: readonly ContextMentionKindDto[];
};

const MENTION_GROUPS: readonly MentionGroupSpec[] = [
  { key: 'live', title: 'Live Context', kinds: ['browser', 'console', 'diff', 'selection'] },
  { key: 'skills', title: 'Skills & Rules', kinds: ['skill', 'rule'] },
  { key: 'files', title: 'Files & Folders', kinds: ['file', 'folder'] },
];

export function orderMentionItems(items: readonly MentionPopoverItem[]): MentionPopoverItem[] {
  const ordered: MentionPopoverItem[] = [];
  for (const group of MENTION_GROUPS) {
    for (const item of items) {
      if (group.kinds.includes(item.kind)) {
        ordered.push(item);
      }
    }
  }
  return ordered;
}

function MentionKindGlyph({ kind }: { kind: ContextMentionKindDto }) {
  switch (kind) {
    case 'browser':
      return <GlobeGlyph size={13} className="composer-mention-glyph" aria-hidden="true" />;
    case 'console':
      return <Icon name="terminal" size={13} className="composer-mention-glyph" aria-hidden="true" />;
    case 'diff':
      return <Icon name="git-branch" size={13} className="composer-mention-glyph" aria-hidden="true" />;
    case 'selection':
      return <Icon name="file-ts" size={13} className="composer-mention-glyph" aria-hidden="true" />;
    case 'skill':
      return <Icon name="agent-spark" size={13} className="composer-mention-glyph" aria-hidden="true" />;
    case 'rule':
      return <Icon name="rules-scroll" size={13} className="composer-mention-glyph" aria-hidden="true" />;
    case 'folder':
      return <Icon name="folder-open" size={13} className="composer-mention-glyph" aria-hidden="true" />;
    case 'file':
    default:
      return <Icon name="explorer-files" size={13} className="composer-mention-glyph" aria-hidden="true" />;
  }
}

function badgeLabel(kind: ContextMentionKindDto): string {
  switch (kind) {
    case 'browser':
      return 'browser';
    case 'console':
      return 'console';
    case 'diff':
      return 'diff';
    case 'selection':
      return 'selection';
    case 'skill':
      return 'skill';
    case 'rule':
      return 'rule';
    case 'folder':
      return 'folder';
    case 'file':
    default:
      return 'file';
  }
}

export type ComposerMentionPopoverProps = {
  open: boolean;
  query: string;
  items: MentionPopoverItem[];
  activeIndex: number;
  hasWorkspace: boolean;
  loading?: boolean;
  onHighlight: (index: number) => void;
  onSelect: (item: MentionPopoverItem) => void;
  onClose: () => void;
};

export const ComposerMentionPopover = memo(function ComposerMentionPopover({
  open,
  query,
  items,
  activeIndex,
  hasWorkspace,
  loading = false,
  onHighlight,
  onSelect,
  onClose,
}: ComposerMentionPopoverProps) {
  if (!open) return null;

  const ordered = orderMentionItems(items);
  const indexById = new Map<string, number>();
  ordered.forEach((item, idx) => indexById.set(item.id, idx));

  const queryLower = query.trim().toLowerCase();
  const hasVisibleMatches = ordered.length > 0;

  return (
    <div
      className="composer-floating-menu composer-mention-popover scale-in-menu"
      role="listbox"
      aria-label="Context mentions"
    >
      <div className="floating-menu-header">
        <span>Context Mentions</span>
        <span className="composer-popover-query">
          {queryLower ? `@${queryLower}` : '@'}
        </span>
      </div>

      {!hasWorkspace && (
        <div className="composer-popover-notice" role="status">
          <Icon name="folder-open" size={12} aria-hidden="true" />
          <span>Open a project to tag files</span>
        </div>
      )}

      {MENTION_GROUPS.map((group) => {
        const groupItems = ordered.filter((item) => group.kinds.includes(item.kind));
        if (groupItems.length === 0) return null;
        return (
          <div key={group.key} className="composer-popover-group" role="group" aria-label={group.title}>
            <div className="composer-popover-group-title">{group.title}</div>
            {groupItems.map((item) => {
              const flatIndex = indexById.get(item.id) ?? 0;
              const isHighlighted = flatIndex === activeIndex;
              const isMono = item.kind === 'file' || item.kind === 'folder';
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={isHighlighted}
                  className={`composer-popover-row${isHighlighted ? ' is-highlighted' : ''}${!item.available ? ' is-muted' : ''}`}
                  onMouseEnter={() => onHighlight(flatIndex)}
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => onSelect(item)}
                  title={item.hint || item.detail || item.label}
                >
                  <MentionKindGlyph kind={item.kind} />
                  <span className="composer-popover-main">
                    <span className={`composer-popover-label${isMono ? ' is-mono' : ''}`}>
                      {item.label}
                    </span>
                    {(item.detail || item.hint) && (
                      <span className="composer-popover-detail">
                        {item.hint || item.detail}
                      </span>
                    )}
                  </span>
                  <span className="composer-popover-badge">{badgeLabel(item.kind)}</span>
                </button>
              );
            })}
          </div>
        );
      })}

      {!hasVisibleMatches && (
        <div className="composer-popover-empty">
          {loading
            ? 'Searching workspace context…'
            : 'No matching files, skills, or live context'}
        </div>
      )}

      <div className="composer-popover-footer">
        <span>Up/Down navigate</span>
        <span>Enter or Tab select</span>
        <button
          type="button"
          className="composer-popover-esc"
          onMouseDown={(event) => event.preventDefault()}
          onClick={onClose}
        >
          Esc close
        </button>
      </div>
    </div>
  );
});
