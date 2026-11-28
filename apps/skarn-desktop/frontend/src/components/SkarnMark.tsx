// Skarn — Studio v3 Brand Mark (Hexagonal Mineral Prism).
//
// Ported verbatim from design/Skarn-Studio-v3.figcraft Board 03 (`skarn-mark`):
// pixel-snapped outer & inner hexagon facets with three vertex struts at 1.5px
// optical stroke weight (`currentColor`).
import { V3_ICONS } from './icons/v3-icons';

export function SkarnMark({ size }: { size: number }) {
  const use20 = size >= 20;
  return (
    <svg
      width={size}
      height={size}
      viewBox={use20 ? '0 0 20 20' : '0 0 16 16'}
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {use20 ? V3_ICONS['skarn-mark'].s20 : V3_ICONS['skarn-mark'].s16}
    </svg>
  );
}
