import {
  CessionSpan,
  LOG_VISIBILITY_ADMIN_ONLY,
  LOG_VISIBILITY_DIPLOMACY_PARTIES,
  LOG_VISIBILITY_FACTION,
  LOG_VISIBILITY_FACTION_MANAGER,
  LOG_VISIBILITY_FACTION_MANAGER_ONLY,
  LOG_VISIBILITY_PUBLIC,
  PlayerLogCategory,
  PlayerLogEntry,
} from '../../shared/protocol';
export { LOG_CATEGORY_LABELS } from '../../shared/logExport';

const MAX_LIVE_LOGS = 500;

export const LOG_TABS: Array<{ key: Exclude<PlayerLogCategory, 'ap'>; label: string }> = [
  { key: 'all', label: 'すべて' },
  { key: 'territory', label: '塗り' },
  { key: 'war', label: '戦争' },
  { key: 'diplomacy', label: '外交' },
  { key: 'faction', label: '勢力' },
  { key: 'system', label: 'システム' },
];

export const LOG_CATEGORY_BADGE_CLASS: Record<Exclude<PlayerLogCategory, 'all'>, string> = {
  territory: 'badge-log-territory',
  war: 'badge-log-war',
  diplomacy: 'badge-log-diplomacy',
  faction: 'badge-log-faction',
  ap: 'badge-log-ap',
  system: 'badge-log-system',
};

export type SummaryToken =
  | { kind: 'text'; text: string }
  | { kind: 'coord'; text: string; x: number; y: number; index: number };

export function formatLogDateTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) {
    return iso;
  }
  const mm = String(d.getMonth() + 1).padStart(2, '0');
  const dd = String(d.getDate()).padStart(2, '0');
  const hh = String(d.getHours()).padStart(2, '0');
  const mi = String(d.getMinutes()).padStart(2, '0');
  const ss = String(d.getSeconds()).padStart(2, '0');
  return `${mm}/${dd} ${hh}:${mi}:${ss}`;
}

export function formatLogFullDateTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) {
    return iso;
  }
  return d.toLocaleString('ja-JP');
}

export function countSpansCells(spans: readonly CessionSpan[]): number {
  let total = 0;
  for (const [, rawX1, rawX2] of spans) {
    const x1 = Math.min(rawX1, rawX2);
    const x2 = Math.max(rawX1, rawX2);
    total += x2 - x1 + 1;
  }
  return total;
}

export interface LogHighlightMeta {
  buttonLabel: string;
  areaLabel: string;
  title: string;
}

/** 行動ログの種別・本文に応じた範囲ハイライトリンクの表示文言を解決する */
export function resolveLogHighlightMeta(
  log: Pick<PlayerLogEntry, 'category' | 'username' | 'summary'>,
  cellCount: number
): LogHighlightMeta {
  const countText = cellCount.toLocaleString();
  if (log.summary.startsWith('包囲により')) {
    const areaLabel = `包囲陥落範囲（${countText}マス）`;
    return {
      buttonLabel: '範囲を表示',
      areaLabel,
      title: `${areaLabel}をマップ上でハイライト表示`,
    };
  }
  if (log.category === 'diplomacy' && /(?:の割譲|領土割譲を|を割譲した)/.test(log.summary)) {
    const areaLabel = `割譲範囲（${countText}マス）`;
    return {
      buttonLabel: '割譲範囲を表示',
      areaLabel,
      title: `${areaLabel}をマップ上でハイライト表示`,
    };
  }
  if (log.category === 'war' && !log.summary.includes('マス塗った')) {
    return {
      buttonLabel: '範囲を表示',
      areaLabel: `${log.username} が奪った範囲（${countText}マス）`,
      title: `奪った範囲（${countText}マス）をマップ上でハイライト表示`,
    };
  }
  if (log.category === 'territory' || log.category === 'war') {
    return {
      buttonLabel: '範囲を表示',
      areaLabel: `${log.username} が塗った範囲（${countText}マス）`,
      title: `塗った範囲（${countText}マス）をマップ上でハイライト表示`,
    };
  }
  const areaLabel = `${log.username} の対象範囲（${countText}マス）`;
  return {
    buttonLabel: '範囲を表示',
    areaLabel,
    title: `${areaLabel}をマップ上でハイライト表示`,
  };
}

/** ログ本文から `(x, y)` 座標トークンを抽出する */
export function extractCoordTokens(summary: string): SummaryToken[] {
  const re = /\((\d+),\s*(\d+)\)/g;
  const tokens: SummaryToken[] = [];
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = re.exec(summary)) !== null) {
    if (match.index > lastIndex) {
      tokens.push({ kind: 'text', text: summary.slice(lastIndex, match.index) });
    }
    const x = Number(match[1]);
    const y = Number(match[2]);
    const text = match[0];
    tokens.push({ kind: 'coord', text, x, y, index: match.index });
    lastIndex = match.index + text.length;
  }
  if (lastIndex < summary.length) {
    tokens.push({ kind: 'text', text: summary.slice(lastIndex) });
  }
  return tokens;
}

export interface LogVisibilityBadgeMeta {
  label: string;
  title: string;
}

/** 行動ログの公開範囲コードに応じたバッジ表記と説明を返す（全体公開は null） */
export function getLogVisibilityMeta(visibility: number): LogVisibilityBadgeMeta | null {
  switch (visibility) {
    case LOG_VISIBILITY_PUBLIC:
      return null;
    case LOG_VISIBILITY_FACTION:
      return {
        label: '勢力限定',
        title: '自勢力メンバーにのみ表示されるログです',
      };
    case LOG_VISIBILITY_FACTION_MANAGER:
      return {
        label: '勢力管理・本人',
        title: '勢力管理権限者と本人にのみ表示されるログです',
      };
    case LOG_VISIBILITY_FACTION_MANAGER_ONLY:
      return {
        label: '勢力管理限定',
        title: '勢力管理権限者にのみ表示されるログです',
      };
    case LOG_VISIBILITY_DIPLOMACY_PARTIES:
      return {
        label: '外交当事者限定',
        title: '外交当事者の双方勢力メンバーにのみ表示されるログです',
      };
    case LOG_VISIBILITY_ADMIN_ONLY:
      return {
        label: '管理者限定',
        title: '管理者にのみ表示されるログです',
      };
    default:
      return {
        label: '限定公開',
        title: '閲覧権限のある対象にのみ表示されるログです',
      };
  }
}

/** リアルタイム差分取得した新着ログを既存配列の先頭へ重複排除マージし、上限超過時は末尾を切り捨てる */
export function mergeLiveLogs(
  prev: PlayerLogEntry[],
  incoming: PlayerLogEntry[],
  maxLogs = MAX_LIVE_LOGS
): { nextLogs: PlayerLogEntry[]; prependedCount: number; trimmedTailId: number | null } {
  const seen = new Set(prev.map((item) => item.id));
  const prepended = incoming.filter((item) => !seen.has(item.id));
  if (prepended.length === 0) {
    return { nextLogs: prev, prependedCount: 0, trimmedTailId: null };
  }
  const merged = [...prepended, ...prev];
  if (merged.length > maxLogs) {
    const trimmed = merged.slice(0, maxLogs);
    return {
      nextLogs: trimmed,
      prependedCount: prepended.length,
      trimmedTailId: trimmed[trimmed.length - 1]?.id ?? null,
    };
  }
  return { nextLogs: merged, prependedCount: prepended.length, trimmedTailId: null };
}
