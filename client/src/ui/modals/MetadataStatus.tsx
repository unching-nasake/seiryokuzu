export function metadataState(ready: boolean, failed: boolean) {
  if (ready) return failed ? 'stale' as const : 'ready' as const;
  return failed ? 'failed' as const : 'waiting' as const;
}

export type MetadataState = ReturnType<typeof metadataState>;

export function MetadataStatus({ state, name, retry }: {
  state: MetadataState; name: string; retry?: () => void;
}) {
  if (state === 'ready') return null;
  return <p role="status">
    {name}{state === 'waiting' ? 'を取得中です。' : state === 'failed' ? 'を取得できませんでした。' :
      'を更新できませんでした。前回取得した内容を表示しています。'}
    {retry && <button type="button" class="btn btn-sm" onClick={() => retry()}>再試行</button>}
  </p>;
}
