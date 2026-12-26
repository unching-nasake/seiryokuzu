type Pending = { scopeKey: string; opId: string };
type Kind = 'send' | 'ap' | 'request';
const prefix = (kind: Kind, scope: string) => `points:v1:${kind}:${scope}:`;

export class PendingStorageError extends Error {}

// 操作ごとに別キーを使い、遅れた照会の完了で次の操作を削除しない。
function read<T extends Pending>(key: string): T[] {
  const result: T[] = [];
  for (let i = 0; i < localStorage.length; i++) {
    const name = localStorage.key(i);
    if (!name?.startsWith(key)) continue;
    const raw = localStorage.getItem(name);
    if (raw === null) continue;
    const op = JSON.parse(raw) as T;
    if (!key.endsWith(`:${op.scopeKey}:`) || !op.opId || key + op.opId !== name) throw new Error();
    result.push(op);
  }
  return result;
}

export function pendingOperations<T extends Pending>(kind: Kind, scope: string, legacy?: string): T[] {
  try { return [...read<T>(prefix(kind, scope)), ...(legacy ? read<T>(prefix(kind, legacy)) : [])]; }
  catch { return []; } // 登録時には再読込を必須にし、失敗時は送信しない。
}

export async function reserveOperation<T extends Pending>(
  kind: Kind, op: T, allowed: (pending: T[]) => boolean, legacy?: string
) {
  const key = prefix(kind, op.scopeKey);
  try {
    await navigator.locks.request(key, () => {
      if (!allowed([...read<T>(key), ...(legacy ? read<T>(prefix(kind, legacy)) : [])])) {
        throw new PendingStorageError('未確定の操作があります。先に結果を照会してください');
      }
      const raw = JSON.stringify(op);
      localStorage.setItem(key + op.opId, raw);
      if (localStorage.getItem(key + op.opId) !== raw) throw new Error();
    });
  } catch (err) {
    if (err instanceof PendingStorageError) throw err;
    throw new PendingStorageError('操作IDを保存できないため送信を中止しました。ブラウザーの保存設定をご確認ください');
  }
}

export function forgetOperation(kind: Kind, scope: string, id: string) {
  try { localStorage.removeItem(prefix(kind, scope) + id); }
  catch { /* 保存が復旧したら同一IDで再照会できる */ }
}
