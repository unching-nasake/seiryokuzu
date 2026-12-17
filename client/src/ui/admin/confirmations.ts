export function confirmMapReset(userCount: number | undefined) {
  if (userCount === 0) return { require_empty_users: true };
  if (!window.confirm(
    '【警告】マップを再生成すると、現在の全ユーザーアカウント・全セッション・全勢力・領土・戦争状態・行動ログ・今期のタイムラプスが完全に削除されます。過去のタイムラプスは残ります。本当に続行しますか？'
  )) return null;
  const input = window.prompt('今期のデータと全アカウントを削除してマップを再生成するには「RESET」と入力してください');
  return input === 'RESET' ? { require_empty_users: false } : null;
}

export function confirmExpiredSeasons(
  seasons: readonly { season_id: number; season_number: number; start_unix: number }[],
  keep: number
) {
  if (keep <= 0) return [];
  const expired = seasons.slice(keep + 1);
  const removed = expired.map(s =>
    '#' + s.season_number + '（' + new Date((s.start_unix + 9 * 3600) * 1000).toISOString().slice(0, 10) + ' 開幕）'
  );
  if (removed.length && !window.confirm('次のタイムラプスを削除します。元に戻せません。\n' + removed.join('\n') + '\n保存しますか？')) return null;
  return expired.map(s => s.season_id);
}
