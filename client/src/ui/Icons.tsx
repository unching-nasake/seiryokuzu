import { ComponentChildren } from 'preact';

export interface IconProps {
  class?: string;
}

function SvgIcon({ class: className, children }: { class?: string; children: ComponentChildren }) {
  return (
    <svg
      class={className ? `ui-icon ${className}` : 'ui-icon'}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.9"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

/** 設定（スライダー）アイコン */
export function IconSliders({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <line x1="4" y1="7" x2="20" y2="7" />
      <circle cx="9" cy="7" r="2.2" fill="currentColor" stroke="none" />
      <line x1="4" y1="12" x2="20" y2="12" />
      <circle cx="15" cy="12" r="2.2" fill="currentColor" stroke="none" />
      <line x1="4" y1="17" x2="20" y2="17" />
      <circle cx="10" cy="17" r="2.2" fill="currentColor" stroke="none" />
    </SvgIcon>
  );
}

/** 勢力（旗）アイコン */
export function IconFlag({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="M5 21V4" />
      <path d="M5 4h11l-2.2 4L16 12H5" />
    </SvgIcon>
  );
}

/** 外交（交差する剣）アイコン */
export function IconSwords({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="M14.5 17.5L3 6V3h3l11.5 11.5" />
      <path d="M13 19l6-6" />
      <path d="M16 16l4 4" />
      <path d="M19 21l2-2" />
      <path d="M14.5 6.5L18 3h3v3l-3.5 3.5" />
      <path d="M5 14l4 4" />
      <path d="M7 17l-3 3" />
      <path d="M3 19l2 2" />
    </SvgIcon>
  );
}

/** ランキング（トロフィー）アイコン */
export function IconTrophy({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="M6 9H4.5a2.5 2.5 0 0 1 0-5H6" />
      <path d="M18 9h1.5a2.5 2.5 0 0 0 0-5H18" />
      <path d="M4 22h16" />
      <path d="M10 14.66V17c0 .55-.47.98-.97 1.21C7.85 18.75 7 20.24 7 22" />
      <path d="M14 14.66V17c0 .55.47.98.97 1.21C16.15 18.75 17 20.24 17 22" />
      <path d="M18 2H6v7a6 6 0 0 0 12 0V2Z" />
    </SvgIcon>
  );
}

/** ログ（記録リスト）アイコン */
export function IconScroll({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9z" />
      <path d="M14 3v6h6" />
      <line x1="8" y1="13" x2="16" y2="13" />
      <line x1="8" y1="17" x2="13" y2="17" />
    </SvgIcon>
  );
}

/** 通知（ベル）アイコン */
export function IconBell({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9" />
      <path d="M13.73 21a2 2 0 0 1-3.46 0" />
    </SvgIcon>
  );
}

/** タイムラプス（巻き戻し時計）アイコン */
export function IconHistory({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="M3 12a9 9 0 1 0 3-6.7L3 8" />
      <path d="M3 3v5h5" />
      <path d="M12 7v5l3 2" />
    </SvgIcon>
  );
}

export function IconGitHub() {
  return (
    <svg class="ui-icon" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
      <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82A7.65 7.65 0 0 1 8 3.86c.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0 0 16 8c0-4.42-3.58-8-8-8Z" />
    </svg>
  );
}

/** ヘルプ（丸付き？）アイコン */
export function IconHelp({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <circle cx="12" cy="12" r="9.5" />
      <path d="M9.5 9.5a2.6 2.6 0 0 1 5 .8c0 1.8-2.5 2.2-2.5 3.7" />
      <circle cx="12" cy="17.2" r="0.75" fill="currentColor" stroke="none" />
    </SvgIcon>
  );
}

/** ユーザー（人型）アイコン */
export function IconUser({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <circle cx="12" cy="8" r="4" />
      <path d="M4.5 20a7.5 7.5 0 0 1 15 0" />
    </SvgIcon>
  );
}

/** 塗る（筆）アイコン */
export function IconBrush({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="m18 3 3 3-9.5 9.5a3 3 0 0 1-1.3.78L7 17l.72-3.2a3 3 0 0 1 .78-1.3L18 3Z" />
      <path d="M5 18c-1.5 0-2 1.2-2 2.5 1.5 0 3.5-.3 4-1.5" />
    </SvgIcon>
  );
}

/** マス色変更（パレット）アイコン */
export function IconPalette({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="M12 3a9 9 0 0 0 0 18 1.5 1.5 0 0 0 1.5-1.5c0-.4-.15-.76-.4-1.05a1.5 1.5 0 0 1 1.12-2.45H16a5 5 0 0 0 5-5c0-4.97-4.03-9-9-9Z" />
      <circle cx="7.5" cy="11.5" r="1.1" fill="currentColor" stroke="none" />
      <circle cx="10.5" cy="7.5" r="1.1" fill="currentColor" stroke="none" />
      <circle cx="15" cy="8" r="1.1" fill="currentColor" stroke="none" />
    </SvgIcon>
  );
}

/** 自動塗り（スパークル）アイコン */
export function IconAuto({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="m12 3 1.7 4.8L18.5 9.5l-4.8 1.7L12 16l-1.7-4.8L5.5 9.5l4.8-1.7L12 3Z" />
      <path d="M18.5 16.5v3" />
      <path d="M17 18h3" />
    </SvgIcon>
  );
}

/** スポイトアイコン */
export function IconPipette({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="m19 5-2-2-3.5 3.5 2 2L19 5Z" />
      <path d="m11.5 6.5 6 6" />
      <path d="m14.5 9.5-7.2 7.2a2 2 0 0 0-.5 1L6 20l2.3-.8a2 2 0 0 0 1-.5l7.2-7.2" />
    </SvgIcon>
  );
}

/** 複数選択（四隅コーナーの矩形選択）アイコン */
export function IconSelectBox({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="M4 8V5a1 1 0 0 1 1-1h3" />
      <path d="M16 4h3a1 1 0 0 1 1 1v3" />
      <path d="M20 16v3a1 1 0 0 1-1 1h-3" />
      <path d="M8 20H5a1 1 0 0 1-1-1v-3" />
      <rect x="8.5" y="8.5" width="7" height="7" rx="1" strokeDasharray="2 2" />
    </SvgIcon>
  );
}

/** ダウンロードアイコン */
export function IconDownload({ class: className }: IconProps) {
  return (
    <SvgIcon class={className}>
      <path d="M12 3v12" />
      <path d="m7 10 5 5 5-5" />
      <path d="M5 19h14" />
    </SvgIcon>
  );
}

export function IconDevelop(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <path d="M3 20h18M5 16v-4m6 4V9m6 7V6M4 8l6-5 4 1 6-2" />
    </SvgIcon>
  );
}
