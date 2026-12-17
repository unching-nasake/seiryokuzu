import { computeWarCaptureBarRatio } from '../../shared/diplomacy';

export interface WarCaptureBarProps {
  leftCount: number;
  rightCount: number;
  leftText: string;
  rightText: string;
  variant: 'world' | 'world-unknown' | 'self';
  compact?: boolean;
  title?: string;
}

const VARIANT_CLASSES: Record<
  WarCaptureBarProps['variant'],
  { leftFill: string; rightFill: string; leftText: string; rightText: string }
> = {
  world: {
    leftFill: 'war-bar-attacker',
    rightFill: 'war-bar-defender',
    leftText: 'war-cap-attacker',
    rightText: 'war-cap-defender',
  },
  'world-unknown': {
    leftFill: 'war-bar-unknown-a',
    rightFill: 'war-bar-unknown-b',
    leftText: 'war-cap-unknown-a',
    rightText: 'war-cap-unknown-b',
  },
  self: {
    leftFill: 'war-bar-gain',
    rightFill: 'war-bar-loss',
    leftText: 'war-cap-gain',
    rightText: 'war-cap-loss',
  },
};

/** 戦争の奪取数と比率に応じた背景バーを表示し、優勢側を視覚化するコンポーネント */
export function WarCaptureBar({
  leftCount,
  rightCount,
  leftText,
  rightText,
  variant,
  compact = false,
  title,
}: WarCaptureBarProps) {
  const ratio = computeWarCaptureBarRatio(leftCount, rightCount);
  const cls = VARIANT_CLASSES[variant];

  return (
    <div
      class={`war-capture-bar ${compact ? 'war-capture-bar-compact' : ''} ${ratio.total === 0 ? 'war-capture-bar-empty' : ''}`}
      title={title}
    >
      {ratio.total > 0 && (
        <div class="war-capture-bar-bg" aria-hidden="true">
          <div class={`war-capture-bar-fill ${cls.leftFill}`} style={{ width: `${ratio.leftPct}%` }} />
          <div class={`war-capture-bar-fill ${cls.rightFill}`} style={{ width: `${ratio.rightPct}%` }} />
        </div>
      )}
      {ratio.total > 0 && <div class="war-capture-bar-mid" aria-hidden="true" />}
      <div class="war-capture-bar-content">
        <span class={`${cls.leftText} ${ratio.advantage === 'left' ? 'war-cap-leading' : ''}`}>
          {leftText}
        </span>
        <span class={`${cls.rightText} ${ratio.advantage === 'right' ? 'war-cap-leading' : ''}`}>
          {rightText}
        </span>
      </div>
    </div>
  );
}
