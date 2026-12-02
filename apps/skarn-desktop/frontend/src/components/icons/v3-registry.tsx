// Skarn — Studio v3 Custom Geometric Icon System (JSX Registry)
//
// Powered exclusively by Skarn's 49 bespoke SVG vector icons (Board 03 of
// Skarn-Studio-v3.figcraft) on a dual 16×16 / 20×20 grid with 1.5px optical
// stroke weight. Zero external icon libraries (`iconsax-react` removed from
// runtime rendering; all legacy export names and props preserved).
import type { FC, ReactNode, SVGProps } from 'react';
import { V3_ICONS, type V3IconName } from './v3-icons';

export type IconProps = Omit<SVGProps<SVGSVGElement>, 'color'> & {
  size?: number | string;
  color?: string;
  /** Legacy iconsax variant prop accepted as a no-op for caller compatibility. */
  variant?: string;
};

function parseSize(size: number | string | undefined): number {
  if (typeof size === 'number' && Number.isFinite(size)) return size;
  if (typeof size === 'string') {
    const parsed = Number.parseFloat(size);
    if (Number.isFinite(parsed)) return parsed;
  }
  return 16;
}

function makeV3Icon(name: V3IconName): FC<IconProps> {
  const spec = V3_ICONS[name];
  const aspect = spec.aspect ?? 1;
  const Component: FC<IconProps> = ({
    size = 16,
    color = 'currentColor',
    variant: _variant,
    ...rest
  }) => {
    const px = parseSize(size);
    const use20 = px >= 20;
    const baseW = (use20 ? 20 : 16) * aspect;
    const baseH = use20 ? 20 : 16;
    return (
      <svg
        width={px * aspect}
        height={px}
        viewBox={`0 0 ${baseW} ${baseH}`}
        fill="none"
        stroke={color}
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        focusable="false"
        {...rest}
      >
        {use20 ? spec.s20 : spec.s16}
      </svg>
    );
  };
  Component.displayName = `SkarnIcon(${name})`;
  return Component;
}

function makeCustomIcon(displayName: string, content: ReactNode): FC<IconProps> {
  const Component: FC<IconProps> = ({
    size = 16,
    color = 'currentColor',
    variant: _variant,
    ...rest
  }) => {
    const px = parseSize(size);
    return (
      <svg
        width={px}
        height={px}
        viewBox="0 0 16 16"
        fill="none"
        stroke={color}
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        focusable="false"
        {...rest}
      >
        {content}
      </svg>
    );
  };
  Component.displayName = displayName;
  return Component;
}

// --- 0. Direct v3 Canonical Exports (49-icon registry) ---
export const SkarnMarkGlyph = makeV3Icon('skarn-mark');
export const ExplorerFilesGlyph = makeV3Icon('explorer-files');
export const WorkflowsGlyph = makeV3Icon('workflows');
export const AgentSparkGlyph = makeV3Icon('agent-spark');
export const AgentsWindowGlyph = makeV3Icon('agents-window');
export const SettingsGearGlyph = makeV3Icon('settings-gear');
export const ProblemsDiagGlyph = makeV3Icon('problems-diag');
export const TerminalPromptGlyph = makeV3Icon('terminal-prompt');
export const DecisionsTreeGlyph = makeV3Icon('decisions-tree');
export const WinMinimizeGlyph = makeV3Icon('win-minimize');
export const WinMaximizeGlyph = makeV3Icon('win-maximize');
export const WinCloseGlyph = makeV3Icon('win-close');
export const ReadOnlyEyeGlyph = makeV3Icon('read-only-eye');
export const AskShieldGlyph = makeV3Icon('ask-shield');
export const AutoEditBoltGlyph = makeV3Icon('auto-edit-bolt');
export const FullAccessCoreGlyph = makeV3Icon('full-access-core');
export const LocalOnlyLockGlyph = makeV3Icon('local-only-lock');
export const RulesScrollGlyph = makeV3Icon('rules-scroll');
export const AttachPinGlyph = makeV3Icon('attach-pin');
export const SendArrowGlyph = makeV3Icon('send-arrow');
export const StopSquareGlyph = makeV3Icon('stop-square');
export const UndoTurnGlyph = makeV3Icon('undo-turn');
export const ReapplyGlyph = makeV3Icon('reapply');
export const CountdownClockGlyph = makeV3Icon('countdown-clock');
export const PauseGlyph = makeV3Icon('pause');
export const ResumeGlyph = makeV3Icon('resume');
export const BlockedShieldGlyph = makeV3Icon('blocked-shield');
export const VerifiedCheckGlyph = makeV3Icon('verified-check');
export const CheckboxUncheckedGlyph = makeV3Icon('checkbox-unchecked');
export const CheckboxCheckedGlyph = makeV3Icon('checkbox-checked');
export const CheckboxMixedGlyph = makeV3Icon('checkbox-mixed');
export const CheckboxOnGlyph = CheckboxCheckedGlyph;
export const CheckboxOffGlyph = CheckboxUncheckedGlyph;
export const ToggleOffGlyph = makeV3Icon('toggle-off');
export const ToggleOnGlyph = makeV3Icon('toggle-on');
export const RadioOffGlyph = makeV3Icon('radio-off');
export const RadioOnGlyph = makeV3Icon('radio-on');
export const ChevronUp = makeV3Icon('chevron-up');
export const ArrowDown = makeV3Icon('arrow-down');
export const ArrowDownGlyph = ArrowDown;
export const TraceInspectGlyph = makeV3Icon('trace-inspect');
export const FileTsGlyph = makeV3Icon('file-ts');
export const FileRsGlyph = makeV3Icon('file-rs');
export const FileCssGlyph = makeV3Icon('file-css');
export const FileJsonGlyph = makeV3Icon('file-json');
export const FileMdGlyph = makeV3Icon('file-md');
export const HistoryGlyph = makeV3Icon('history-drawer');
export const PinGlyph = makeV3Icon('pin-tack');
export const TaskChecklistGlyph = makeV3Icon('task-checklist');

// --- 1. Actions & Controls ---
export const Add = makeCustomIcon('Add', <path d="M 8 3 V 13 M 3 8 H 13" />);
export const Plus: FC<IconProps> = Add;
export const AddIcon: FC<IconProps> = Add;
export const Minus = makeCustomIcon('Minus', <path d="M 3 8 H 13" />);

export const ArrowUp = makeV3Icon('send-arrow');
export const ArrowUpIcon: FC<IconProps> = ArrowUp;

export const Square = makeV3Icon('stop-square');
export const StopIcon: FC<IconProps> = Square;

export const CloseCircle = makeV3Icon('win-close');
export const X: FC<IconProps> = CloseCircle;
export const CloseIcon: FC<IconProps> = CloseCircle;
export const CloseCircleIcon: FC<IconProps> = CloseCircle;

export const Check = makeV3Icon('verified-check');
export const CheckCircle: FC<IconProps> = Check;
export const XCircle = makeV3Icon('blocked-shield');

// --- 2. Security & Policy ---
export const ShieldCheck = makeV3Icon('ask-shield');
export const ShieldCheckIcon: FC<IconProps> = ShieldCheck;

export const ShieldAlert = makeV3Icon('blocked-shield');
export const ShieldAlertIcon: FC<IconProps> = ShieldAlert;

export const Lightbulb = makeV3Icon('read-only-eye');
export const LightbulbIcon: FC<IconProps> = Lightbulb;

export const Key = makeV3Icon('local-only-lock');
export const KeyIcon: FC<IconProps> = Key;

// --- 3. Navigation & Direction ---
export const ChevronDown = makeV3Icon('chevron-down');
export const ChevronRight = makeV3Icon('chevron-right');
export const ArrowRight2: FC<IconProps> = ChevronRight;
export const ChevronLeft = makeV3Icon('chevron-left');
export const ArrowLeft2: FC<IconProps> = ChevronLeft;

export const Columns = makeV3Icon('agents-window');
export const SplitIcon: FC<IconProps> = Columns;

export const GitBranch = makeV3Icon('git-branch');
export const GitBranchIcon: FC<IconProps> = GitBranch;

// --- 4. Content & Attachments ---
export const Paperclip = makeV3Icon('attach-pin');
export const PaperclipIcon: FC<IconProps> = Paperclip;

export const Sparkles = makeV3Icon('agent-spark');
export const SparklesIcon: FC<IconProps> = Sparkles;

export const Zap = makeV3Icon('auto-edit-bolt');
export const FlashIcon: FC<IconProps> = Zap;

export const FileText = makeV3Icon('explorer-files');
export const FileEdit = makeV3Icon('rules-scroll');
export const FilePlus = makeCustomIcon(
  'FilePlus',
  <>
    <path d="M 3.5 2 H 9.5 L 12.5 5 V 14 H 3.5 Z" />
    <path d="M 9.5 2 V 5 H 12.5" />
    <path d="M 8 7.5 V 11.5 M 6 9.5 H 10" />
  </>,
);

export const Code2 = makeCustomIcon(
  'Code2',
  <>
    <path d="M 5.5 5 L 2.5 8 L 5.5 11 M 10.5 5 L 13.5 8 L 10.5 11" />
    <path d="M 9 3.8 L 7 12.2" />
  </>,
);
export const CodeIcon: FC<IconProps> = Code2;

export const Image = makeCustomIcon(
  'Image',
  <>
    <rect x="2" y="3" width="12" height="10" strokeLinejoin="miter" />
    <circle cx="5.5" cy="6.25" r="1" fill="currentColor" stroke="none" />
    <path d="M 2.5 11.5 L 6.5 8 L 9.5 10.5 L 11.5 8.8 L 13.5 11.5" />
  </>,
);
export const ImageIcon: FC<IconProps> = Image;

// --- 5. System, Telemetry & Tools ---
export const Terminal = makeV3Icon('terminal-prompt');
export const TerminalIcon: FC<IconProps> = Terminal;

export const Search = makeV3Icon('search');
export const SearchIcon: FC<IconProps> = Search;

export const Globe = makeCustomIcon(
  'Globe',
  <>
    <circle cx="8" cy="8" r="5.5" />
    <ellipse cx="8" cy="8" rx="2.5" ry="5.5" />
    <path d="M 2.75 8 H 13.25" />
  </>,
);
export const GlobeIcon: FC<IconProps> = Globe;

export const AlertCircle = makeV3Icon('problems-diag');
export const DangerIcon: FC<IconProps> = AlertCircle;

export const BrainCircuit = makeV3Icon('decisions-tree');
export const CpuIcon: FC<IconProps> = BrainCircuit;

export const BarChart2 = makeV3Icon('trace-inspect');
export const ChartIcon: FC<IconProps> = BarChart2;

export const Bot = makeV3Icon('agent-spark');
export const BotIcon: FC<IconProps> = Bot;

// --- 6. Auth & Gateway ---
export const Eye = makeV3Icon('read-only-eye');
export const EyeOff = makeCustomIcon(
  'EyeOff',
  <>
    <path d="M 1.6 8 C 3.4 4.4 5.6 3.5 8 3.5 C 10.4 3.5 12.6 4.4 14.4 8 C 12.6 11.6 10.4 12.5 8 12.5 C 5.6 12.5 3.4 11.6 1.6 8 Z" />
    <path d="M 3 13 L 13 3" />
  </>,
);

export const Server = makeV3Icon('full-access-core');
export const ServerIcon: FC<IconProps> = Server;

export const RefreshCw = makeV3Icon('reapply');
export const Loader2: FC<IconProps> = RefreshCw;
export const SpinnerIcon: FC<IconProps> = RefreshCw;

export const ExternalLink = makeCustomIcon(
  'ExternalLink',
  <>
    <path d="M 9.5 2.5 H 13.5 V 6.5 M 13.5 2.5 L 7.5 8.5" />
    <path d="M 12.5 9 V 13.5 H 2.5 V 3.5 H 7" />
  </>,
);

export const Trash2 = makeCustomIcon(
  'Trash2',
  <>
    <path d="M 3 4.5 H 13 M 6 4.5 V 2.8 H 10 V 4.5 M 4.5 4.5 V 13 C 4.5 13.4 4.8 13.7 5.2 13.7 H 10.8 C 11.2 13.7 11.5 13.4 11.5 13 V 4.5" />
    <path d="M 6.5 7.5 V 11 M 9.5 7.5 V 11" />
  </>,
);

// --- 7. Agentic Harness Controls (Copy, Edit, Rewind, Steer, Queue) ---
export const Copy = makeCustomIcon(
  'Copy',
  <>
    <rect x="5.5" y="5.5" width="8" height="8" strokeLinejoin="miter" />
    <path d="M 3.5 10.5 H 2.5 V 2.5 H 10.5 V 3.5" />
  </>,
);
export const CopyIcon: FC<IconProps> = Copy;

export const Edit = makeV3Icon('auto-edit-bolt');
export const EditIcon: FC<IconProps> = Edit;

export const RotateLeft = makeV3Icon('undo-turn');
export const RewindIcon: FC<IconProps> = RotateLeft;

export const DirectSend = makeV3Icon('send-arrow');
export const SteerIcon: FC<IconProps> = DirectSend;

export const Clock = makeV3Icon('countdown-clock');
export const ClockIcon: FC<IconProps> = Clock;
export const Timer: FC<IconProps> = Clock;
export const TimerIcon: FC<IconProps> = Clock;

export const ArchiveIcon = makeV3Icon('rules-scroll');

// --- 8. Workspace & Agents Navigation ---
export const SidebarLeft = makeV3Icon('agents-window');
export const SidebarLeftIcon: FC<IconProps> = SidebarLeft;

export const SidebarRight = makeCustomIcon(
  'SidebarRight',
  <>
    <path d="M 2 3 H 14 V 13 H 2 Z" />
    <path d="M 2 5.8 H 14 M 9.6 5.8 V 13" />
  </>,
);
export const SidebarRightIcon: FC<IconProps> = SidebarRight;

export const HambergerMenu = makeCustomIcon(
  'MenuIcon',
  <path d="M 2.5 4.5 H 13.5 M 2.5 8 H 13.5 M 2.5 11.5 H 13.5" />,
);
export const MenuIcon: FC<IconProps> = HambergerMenu;

export const More = makeCustomIcon(
  'More',
  <>
    <circle cx="3.75" cy="8" r="1" fill="currentColor" stroke="none" />
    <circle cx="8" cy="8" r="1" fill="currentColor" stroke="none" />
    <circle cx="12.25" cy="8" r="1" fill="currentColor" stroke="none" />
  </>,
);
export const MoreIcon: FC<IconProps> = More;

export const MoreSquare = makeCustomIcon(
  'MoreSquare',
  <>
    <rect x="2.5" y="2.5" width="11" height="11" strokeLinejoin="miter" />
    <circle cx="5.5" cy="8" r="0.85" fill="currentColor" stroke="none" />
    <circle cx="8" cy="8" r="0.85" fill="currentColor" stroke="none" />
    <circle cx="10.5" cy="8" r="0.85" fill="currentColor" stroke="none" />
  </>,
);

export const Messages1 = makeV3Icon('agent-spark');
export const MessagesIcon: FC<IconProps> = Messages1;

export const Setting2 = makeV3Icon('settings-gear');
export const Setting2Icon: FC<IconProps> = Setting2;

export const FolderOpen = makeV3Icon('folder-open');
export const FolderOpenIcon: FC<IconProps> = FolderOpen;

export const Folder = makeV3Icon('folder-closed');
export const FolderIcon: FC<IconProps> = Folder;

export const Filter = makeV3Icon('workflows');
export const FilterIcon: FC<IconProps> = Filter;
