import { formatJstDateTime, type SeasonPhase } from '../../shared/protocol';
import { PHASE_LABELS } from '../appHelpers';

export function phaseConfirmation(phase: SeasonPhase | 'auto'): string {
  switch (phase) {
    case 'preparation': return '準備に切り替えますか？（開幕スケジュールで指定した時刻になると自動で「開催フェーズ」へ移行します）';
    case 'active': return '開催に固定しますか？（最大Tickに到達すると自動凍結が優先されます）';
    case 'frozen': return '凍結に固定しますか？（「日程どおりに戻す」または「準備に切替」を選ぶまで自動開幕しません）';
    case 'auto': return '日程どおりに戻しますか？（設定された開幕スケジュールに沿って自動遷移します）';
  }
}

export function phaseResult(
  requested: SeasonPhase | 'auto',
  result: { phase: SeasonPhase; phase_override?: SeasonPhase | null; prep_auto_start_at?: number | null }
): string {
  const mode = result.phase_override === undefined ? requested : result.phase_override ?? 'auto';
  if (mode === 'preparation' && result.prep_auto_start_at) {
    return `準備フェーズへ変更しました（${formatJstDateTime(result.prep_auto_start_at)} に自動開幕予定）`;
  }
  if (mode === 'active' && result.phase === 'frozen') {
    return '開催固定を設定しました。最大Tick到達による自動凍結が優先されています';
  }
  const setting = { preparation: '準備', active: '開催固定', frozen: '凍結固定', auto: '日程どおり' }[mode];
  return `制御方法を「${setting}」に設定しました（現在は${PHASE_LABELS[result.phase]}）`;
}

export const MAP_RESET_REMOVED = '現在の地形、全プレイヤーアカウントとそのセッション・通知・プッシュ購読、全勢力と領土、同盟や戦争などの外交状態、今期の行動ログとタイムラプス';
export const MAP_RESET_RETAINED = '管理者セッションと過去のシーズンの行動ログ・タイムラプス';

export const MERGE_SESSION_EFFECTS = '両アカウントは全端末でログアウトされ、プッシュ通知の購読も解除されます。';

export function confirmMapReset(userCount: number | undefined) {
  if (userCount === 0) return { require_empty_users: true };
  if (!window.confirm(
    `【警告】マップを再生成すると、${MAP_RESET_REMOVED}が削除されます。${MAP_RESET_RETAINED}は残ります。本当に続行しますか？`
  )) return null;
  const input = window.prompt('今期のデータと全プレイヤーアカウントを削除してマップを再生成するには「RESET」と入力してください');
  return input === 'RESET' ? { require_empty_users: false } : null;
}

export function confirmExpiredSeasons(
  seasons: readonly { season_id: number; season_number: number; start_unix: number }[],
  keep: number
) {
  if (keep <= 0) return [];
  const expired = seasons.slice(keep + 1);
  const removed = expired.map(s =>
    '#' + s.season_number + '（ID ' + s.season_id + '、' + new Date((s.start_unix + 9 * 3600) * 1000).toISOString().slice(0, 10) + ' 開幕）'
  );
  if (removed.length && !window.confirm('次のタイムラプスを削除します。元に戻せません。\n' + removed.join('\n') + '\n保存しますか？')) return null;
  return expired.map(s => s.season_id);
}
