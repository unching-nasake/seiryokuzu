import {
  AdminLogEntry,
  FactionSummary,
  LOG_VISIBILITY_ADMIN_ONLY,
  PlayerLogCategory,
  PlayerLogEntry,
} from './protocol';

export const LOG_CATEGORY_LABELS: Record<Exclude<PlayerLogCategory, 'all'>, string> = {
  territory: '領土',
  war: '戦争',
  diplomacy: '外交',
  faction: '勢力',
  ap: 'AP',
  system: 'システム',
};

function formatIsoToLocal(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) {
    return iso;
  }
  return d.toLocaleString('ja-JP');
}

function escapeCsvCell(value: string): string {
  // Excel/Calc 等での CSV 数式インジェクション（先頭空白・制御文字・BOM 後の =,+,-,@ やタブ・改行始まり）を防ぐため先頭に ' を前置する
  const neutralized = /^[\s\u0000-\u001f\uFEFF]*[=+\-@]|^[\t\r\n]/.test(value) ? `'${value}` : value;
  if (/[",\r\n]/.test(neutralized)) {
    return `"${neutralized.replace(/"/g, '""')}"`;
  }
  return neutralized;
}

export function formatAuditSeason(id: number, seasonNumber?: number): string {
  return seasonNumber === undefined ? String(id) : `${seasonNumber} (ID ${id})`;
}

/** 行動ログ一覧を読みやすい行テキストへ整形する */
export function formatLogsAsText(
  logs: PlayerLogEntry[],
  factionMap: Map<number, FactionSummary>,
  includeSeason = false
): string {
  return logs
    .map((log) => {
      const cat = LOG_CATEGORY_LABELS[log.category] ?? log.category;
      const vis =
        log.category === 'ap'
          ? '[監査専用]'
          : log.visibility === LOG_VISIBILITY_ADMIN_ONLY
            ? '[管理者限定]'
            : log.visibility !== 0
              ? '[勢力限定]'
              : '';
      const fac =
        log.faction_id > 0
          ? includeSeason
            ? (log.faction_name ?? factionMap.get(log.faction_id)?.name ?? `勢力#${log.faction_id}`)
            : (factionMap.get(log.faction_id)?.name ?? log.faction_name ?? `勢力#${log.faction_id}`)
          : undefined;
      const actor = fac ? `${log.username} (${fac})` : log.username;
      const audit = includeSeason && 'season_id' in log ? log as AdminLogEntry : null;
      const seasonPrefix = audit ? `[S${formatAuditSeason(audit.season_id, audit.season_number)}] ` : '';
      return `${seasonPrefix}[${formatIsoToLocal(log.created_at)}] [${cat}]${vis} ${actor}: ${log.summary}`;
    })
    .join('\n');
}

/** 行動ログ一覧を UTF-8 BOM 付き CSV へ整形する */
export function formatLogsAsCsv(
  logs: PlayerLogEntry[],
  factionMap: Map<number, FactionSummary>,
  includeSeason = false
): string {
  const headers = includeSeason
    ? ['シーズン', '日時', '種別', '公開範囲', 'プレイヤー', '勢力', '行動内容', 'シーズンID']
    : ['日時', '種別', '公開範囲', 'プレイヤー', '勢力', '行動内容'];
  const lines = [headers.map(escapeCsvCell).join(',')];

  for (const log of logs) {
    const cat = LOG_CATEGORY_LABELS[log.category] ?? log.category;
    const vis =
      log.category === 'ap'
        ? '監査専用'
        : log.visibility === LOG_VISIBILITY_ADMIN_ONLY
          ? '管理者限定'
          : log.visibility !== 0
            ? '勢力限定'
            : '全体公開';
    const fac =
      log.faction_id > 0
        ? includeSeason
          ? (log.faction_name ?? factionMap.get(log.faction_id)?.name ?? `勢力#${log.faction_id}`)
          : (factionMap.get(log.faction_id)?.name ?? log.faction_name ?? `勢力#${log.faction_id}`)
        : '';
    const row = includeSeason
      ? [
          'season_id' in log ? String((log as AdminLogEntry).season_number ?? log.season_id) : '',
          formatIsoToLocal(log.created_at),
          cat,
          vis,
          log.username,
          fac,
          log.summary,
          'season_id' in log ? String(log.season_id) : '',
        ]
      : [
          formatIsoToLocal(log.created_at),
          cat,
          vis,
          log.username,
          fac,
          log.summary,
        ];
    lines.push(row.map(escapeCsvCell).join(','));
  }
  return `\uFEFF${lines.join('\r\n')}`;
}

/** テキストファイルを Blob 経由でダウンロードする */
export function downloadTextFile(filename: string, content: string, mimeType: string): void {
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** テキストをクリップボードへコピーする（フォールバック付き） */
export async function copyTextToClipboard(text: string): Promise<boolean> {
  if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // フォールバックへ
    }
  }
  try {
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand('copy');
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}
