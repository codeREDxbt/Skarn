import { memo } from 'react';
import { Icon } from '../../../components/Icon';
import { GlobeGlyph } from '../../../components/icons';
import type { SkillSourceDto } from '../../../bridge/bridge';

export type SlashCommandItem = {
  id: string;
  command: string;
  title: string;
  description: string;
  badge: 'built-in' | 'skill';
  argHint?: string;
  skill?: SkillSourceDto;
};

export const BUILTIN_SLASH_COMMANDS: readonly SlashCommandItem[] = [
  {
    id: 'builtin:deepen',
    command: '/deepen',
    title: 'Deepen Reasoning',
    description: 'Boost reasoning effort to high for deeper analysis on the next turn',
    badge: 'built-in',
  },
  {
    id: 'builtin:compact',
    command: '/compact',
    title: 'Compact Thread',
    description: 'Compact conversation history cleanly into the active model',
    badge: 'built-in',
  },
  {
    id: 'builtin:browser',
    command: '/browser',
    title: 'Live Browser',
    description: 'Open Skarn Live Browser (optionally pass a localhost URL)',
    argHint: '[url]',
    badge: 'built-in',
  },
  {
    id: 'builtin:plan',
    command: '/plan',
    title: 'Plan Mode',
    description: 'Switch permission mode to read-only planning',
    badge: 'built-in',
  },
  {
    id: 'builtin:review',
    command: '/review',
    title: 'Review Changes',
    description: 'Attach workspace diff and request a targeted code review',
    badge: 'built-in',
  },
  {
    id: 'builtin:new',
    command: '/new',
    title: 'New Thread',
    description: 'Start a fresh agent session',
    badge: 'built-in',
  },
];

export function buildSlashCommands(
  query: string,
  skills: readonly SkillSourceDto[],
): SlashCommandItem[] {
  const skillItems: SlashCommandItem[] = skills.map((skill) => ({
    id: `skill:${skill.name}`,
    command: `/skill:${skill.name}`,
    title: skill.name,
    description: skill.description || `Attach workspace skill ${skill.path}`,
    badge: 'skill',
    skill,
  }));

  const all = [...BUILTIN_SLASH_COMMANDS, ...skillItems];
  const raw = query.trim().toLowerCase();
  if (!raw) return all;

  const cmdToken = raw.split(/\s+/)[0] ?? raw;
  const term = cmdToken.startsWith('/') ? cmdToken.slice(1) : cmdToken;
  if (!term) return all;

  const slashQuery = `/${term}`;
  const scoreItem = (item: SlashCommandItem): number => {
    const cmd = item.command.toLowerCase();
    if (cmd === slashQuery) return 0;
    if (cmd.startsWith(slashQuery)) return 1;
    if (cmd.includes(term)) return 2;
    if (item.title.toLowerCase().includes(term)) return 3;
    if (item.description.toLowerCase().includes(term)) return 4;
    return 99;
  };

  const sorted = all
    .map((item, idx) => ({ item, idx, score: scoreItem(item) }))
    .filter((entry) => entry.score < 99)
    .sort((a, b) => a.score - b.score || a.idx - b.idx)
    .map((entry) => entry.item);

  return [
    ...sorted.filter((item) => item.badge === 'built-in'),
    ...sorted.filter((item) => item.badge === 'skill'),
  ];
}

function SlashGlyph({ item }: { item: SlashCommandItem }) {
  if (item.id === 'builtin:browser') {
    return <GlobeGlyph size={13} className="composer-mention-glyph" aria-hidden="true" />;
  }
  if (item.badge === 'skill') {
    return <Icon name="agent-spark" size={13} className="composer-mention-glyph" aria-hidden="true" />;
  }
  if (item.id === 'builtin:review') {
    return <Icon name="git-branch" size={13} className="composer-mention-glyph" aria-hidden="true" />;
  }
  if (item.id === 'builtin:plan') {
    return <Icon name="decisions-tree" size={13} className="composer-mention-glyph" aria-hidden="true" />;
  }
  if (item.id === 'builtin:new') {
    return <Icon name="plus" size={13} className="composer-mention-glyph" aria-hidden="true" />;
  }
  return <Icon name="command" size={13} className="composer-mention-glyph" aria-hidden="true" />;
}

export type ComposerSlashPopoverProps = {
  open: boolean;
  query: string;
  items: SlashCommandItem[];
  activeIndex: number;
  onHighlight: (index: number) => void;
  onSelect: (item: SlashCommandItem) => void;
  onClose: () => void;
};

export const ComposerSlashPopover = memo(function ComposerSlashPopover({
  open,
  query,
  items,
  activeIndex,
  onHighlight,
  onSelect,
  onClose,
}: ComposerSlashPopoverProps) {
  if (!open) return null;

  const builtins = items.filter((item) => item.badge === 'built-in');
  const skills = items.filter((item) => item.badge === 'skill');
  const ordered = [...builtins, ...skills];
  const indexById = new Map<string, number>();
  ordered.forEach((item, idx) => indexById.set(item.id, idx));

  return (
    <div
      className="composer-floating-menu composer-slash-popover scale-in-menu"
      role="listbox"
      aria-label="Slash commands"
    >
      <div className="floating-menu-header">
        <span>Slash Commands</span>
        <span className="composer-popover-query">{query.trim() || '/'}</span>
      </div>

      {builtins.length > 0 && (
        <div className="composer-popover-group" role="group" aria-label="Built-in commands">
          <div className="composer-popover-group-title">Commands</div>
          {builtins.map((item) => {
            const flatIndex = indexById.get(item.id) ?? 0;
            const isHighlighted = flatIndex === activeIndex;
            return (
              <button
                key={item.id}
                type="button"
                role="option"
                aria-selected={isHighlighted}
                className={`composer-popover-row${isHighlighted ? ' is-highlighted' : ''}`}
                onMouseEnter={() => onHighlight(flatIndex)}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => onSelect(item)}
              >
                <SlashGlyph item={item} />
                <span className="composer-popover-main">
                  <span className="composer-popover-label is-mono">
                    {item.command}
                    {item.argHint ? ` ${item.argHint}` : ''}
                  </span>
                  <span className="composer-popover-detail">{item.description}</span>
                </span>
                <span className="composer-popover-badge">{item.badge}</span>
              </button>
            );
          })}
        </div>
      )}

      {skills.length > 0 && (
        <div className="composer-popover-group" role="group" aria-label="Workspace skills">
          <div className="composer-popover-group-title">Skills</div>
          {skills.map((item) => {
            const flatIndex = indexById.get(item.id) ?? 0;
            const isHighlighted = flatIndex === activeIndex;
            return (
              <button
                key={item.id}
                type="button"
                role="option"
                aria-selected={isHighlighted}
                className={`composer-popover-row${isHighlighted ? ' is-highlighted' : ''}`}
                onMouseEnter={() => onHighlight(flatIndex)}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => onSelect(item)}
              >
                <SlashGlyph item={item} />
                <span className="composer-popover-main">
                  <span className="composer-popover-label is-mono">{item.command}</span>
                  <span className="composer-popover-detail">{item.description}</span>
                </span>
                <span className="composer-popover-badge">{item.badge}</span>
              </button>
            );
          })}
        </div>
      )}

      {ordered.length === 0 && (
        <div className="composer-popover-empty">
          No matching commands or skills
        </div>
      )}

      <div className="composer-popover-footer">
        <span>Up/Down navigate</span>
        <span>Enter or Tab run</span>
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
