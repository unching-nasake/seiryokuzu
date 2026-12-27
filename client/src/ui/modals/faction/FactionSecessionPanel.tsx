import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { api, isUnknownOutcomeError } from '../../../shared/api';
import {
  beginPendingSecession,
  clearPendingSecession,
  findMatchingSecededFaction,
  formatSecessionSuccessMessage,
  tryMarkSecessionAnnounced,
} from '../../../shared/secessionOutcome';
import {
  FactionSummary,
  PALETTE_HEX,
  pickDistinctColorId,
  SecessionPreview,
} from '../../../shared/protocol';
import { getCharCounterClass } from '../../appHelpers';
import { ColorPaletteGrid } from '../../ColorPaletteGrid';

export function confirmedSecessionCost(preview: SecessionPreview | null, loading: boolean) {
  return !loading && preview?.can_secede && preview.confirmation_token
    ? preview.secession_ap_cost
    : null;
}

export function confirmedSecession(preview: SecessionPreview | null, loading: boolean) {
  if (loading || !preview?.can_secede || !preview.confirmation_token) return null;
  return {
    apCost: preview.secession_ap_cost,
    confirmationToken: preview.confirmation_token,
  };
}

export interface FactionSecessionPanelProps {
  userId?: number;
  myFactionId: number;
  factions: FactionSummary[];
  refreshSeq: number;
  maxNameLen: number;
  isPhaseLocked: boolean;
  busy: boolean;
  busyRef: { current: boolean };
  mountedRef: { current: boolean };
  setBusy: (busy: boolean) => void;
  onClose: () => void;
  onRefresh: () => Promise<void>;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** 勢力モーダル内の分離独立インラインパネル（非勢力主向け） */
export function FactionSecessionPanel({
  userId,
  myFactionId,
  factions,
  refreshSeq,
  maxNameLen,
  isPhaseLocked,
  busy,
  busyRef,
  mountedRef,
  setBusy,
  onClose,
  onRefresh,
  onToast,
}: FactionSecessionPanelProps) {
  const usedColors = new Set(factions.map((f) => f.color_id));
  const [secedeName, setSecedeName] = useState('');
  const [secedeColorId, setSecedeColorId] = useState<number>(() => pickDistinctColorId(usedColors));
  const [secedePreview, setSecedePreview] = useState<SecessionPreview | null>(null);
  const [secedePreviewLoading, setSecedePreviewLoading] = useState(false);
  const [secedePreviewError, setSecedePreviewError] = useState<string | null>(null);
  const secedePreviewGenRef = useRef(0);
  const panelMountedRef = useRef(true);

  useLayoutEffect(() => {
    panelMountedRef.current = true;
    return () => {
      panelMountedRef.current = false;
      secedePreviewGenRef.current += 1;
    };
  }, []);

  useLayoutEffect(() => {
    secedePreviewGenRef.current += 1;
    setSecedeName('');
    setSecedePreview(null);
    setSecedePreviewLoading(false);
    setSecedePreviewError(null);
  }, [myFactionId]);

  // 選択中の分離独立カラーが他勢力に使用された場合、自動で次の空き色を選択する
  useEffect(() => {
    if (!factions.some((f) => f.color_id === secedeColorId)) return;
    const used = new Set(factions.map((f) => f.color_id));
    const nextFree = pickDistinctColorId(used);
    if (nextFree !== secedeColorId) {
      setSecedeColorId(nextFree);
    }
  }, [factions, secedeColorId]);

  const loadSecessionPreview = useCallback(async (fid: number) => {
    if (!panelMountedRef.current || fid <= 0) return;
    const gen = ++secedePreviewGenRef.current;
    setSecedePreviewLoading(true);
    setSecedePreviewError(null);
    try {
      const p = await api.getSecessionPreview(fid);
      if (!panelMountedRef.current || gen !== secedePreviewGenRef.current) return;
      setSecedePreview(p);
    } catch (err) {
      if (!panelMountedRef.current || gen !== secedePreviewGenRef.current) return;
      setSecedePreview(null);
      setSecedePreviewError(
        err instanceof Error ? err.message : '分離独立の事前確認に失敗しました'
      );
    } finally {
      if (panelMountedRef.current && gen === secedePreviewGenRef.current) {
        setSecedePreviewLoading(false);
      }
    }
  }, []);

  useLayoutEffect(() => {
    if (myFactionId > 0) {
      void loadSecessionPreview(myFactionId);
    } else {
      secedePreviewGenRef.current += 1;
      setSecedePreviewLoading(false);
    }
  }, [myFactionId, refreshSeq, loadSecessionPreview]);

  const confirmed = confirmedSecession(secedePreview, secedePreviewLoading);
  const confirmedCost = confirmed?.apCost ?? null;
  const secedeNameLen = Array.from(secedeName.trim()).length;
  const secedeNameTooLong = secedeNameLen > maxNameLen;

  const handleSecede = async (e: Event) => {
    e.preventDefault();
    if (busyRef.current || isPhaseLocked || !myFactionId) return;
    const trimmed = secedeName.trim();
    const nameLen = Array.from(trimmed).length;
    if (!trimmed || usedColors.has(secedeColorId)) return;
    if (nameLen > maxNameLen) {
      onToast(`勢力名は1〜${maxNameLen}文字で入力してください`, 'error');
      return;
    }
    if (!confirmed) return;

    const attempt = beginPendingSecession({
      boardId: secedePreview?.board_id,
      generation: secedePreview?.board_generation,
      userId,
      originFactionId: myFactionId,
      name: trimmed,
      colorId: secedeColorId,
    });
    const finishSuccess = async (msg: string) => {
      if (panelMountedRef.current) {
        setSecedeName('');
      }
      if (mountedRef.current) {
        onClose();
      }
      if (tryMarkSecessionAnnounced(attempt)) {
        onToast(msg, 'success');
      }
      await onRefresh().catch(() => {});
    };

    busyRef.current = true;
    setBusy(true);
    try {
      const res = await api.secedeFromFaction(
        myFactionId,
        trimmed,
        secedeColorId,
        confirmed.apCost,
        confirmed.confirmationToken,
        attempt.generation,
        attempt.boardId
      );
      await finishSuccess(
        formatSecessionSuccessMessage({
          name: res.name,
          secededCells: res.seceded_cells,
          coreCount: res.core_count,
          originExtinct: res.origin_extinct,
        })
      );
    } catch (err) {
      if (isUnknownOutcomeError(err)) {
        if (attempt.confirmedByEvent) {
          const ev = attempt.confirmedByEvent;
          await finishSuccess(
            formatSecessionSuccessMessage({
              name: ev.name || trimmed,
              secededCells: ev.secededCells,
              coreCount: ev.coreCount,
              originExtinct: ev.originExtinct,
            })
          );
          return;
        }
        onToast('通信が途切れたため独立の結果を確認しています。所属・勢力・外交を再取得します', 'info');
        await onRefresh().catch(() => {});
        const lateEv = attempt.confirmedByEvent as
          | {
              name: string;
              secededCells?: number;
              coreCount?: number;
              originExtinct?: boolean;
            }
          | undefined;
        if (lateEv) {
          if (panelMountedRef.current) {
            setSecedeName('');
          }
          if (mountedRef.current) {
            onClose();
          }
          if (tryMarkSecessionAnnounced(attempt)) {
            onToast(
              formatSecessionSuccessMessage({
                name: lateEv.name || trimmed,
                secededCells: lateEv.secededCells,
                coreCount: lateEv.coreCount,
                originExtinct: lateEv.originExtinct,
              }),
              'success'
            );
          }
          return;
        }
        try {
          const [me, latestFactions] = await Promise.all([api.getMe(), api.listFactions()]);
          const matched = findMatchingSecededFaction(attempt, me, latestFactions);
          if (matched) {
            if (panelMountedRef.current) {
              setSecedeName('');
            }
            if (mountedRef.current) {
              onClose();
            }
            if (tryMarkSecessionAnnounced(attempt)) {
              onToast(
                formatSecessionSuccessMessage({ name: matched.name }),
                'success'
              );
            }
          } else if (me && me.faction_id !== attempt.originFactionId) {
            if (mountedRef.current) {
              onClose();
            }
            onToast(
              '所属勢力が変更されていますが、この独立の成立は確認できませんでした。現在の所属状態をご確認ください',
              'info'
            );
          } else {
            onToast(
              '分離独立は確認できませんでした（現在も元勢力に所属しています）。再実行する前に条件をご確認ください',
              'error'
            );
            if (panelMountedRef.current && myFactionId > 0) {
              void loadSecessionPreview(myFactionId);
            }
          }
        } catch {
          onToast(
            '独立の結果を確認できませんでした。再実行する前に現在の所属勢力をご確認ください',
            'error'
          );
        }
      } else {
        onToast((err as Error).message, 'error');
        if (panelMountedRef.current && myFactionId > 0) {
          void loadSecessionPreview(myFactionId);
        }
      }
    } finally {
      clearPendingSecession(attempt);
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  return (
    <div
      class="notif-inline-box"
      style={{
        marginTop: '10px',
        borderColor: 'rgba(245, 158, 11, 0.45)',
        background: 'rgba(120, 53, 15, 0.16)',
      }}
    >
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          marginBottom: '6px',
        }}
      >
        <strong style={{ fontSize: '13px', color: '#fde68a' }}>
          分離独立して新勢力を設立
        </strong>
        <button
          type="button"
          class="btn btn-sm"
          disabled={busy}
          onClick={onClose}
        >
          閉じる
        </button>
      </div>

      {secedePreviewLoading && !secedePreview ? (
        <div style={{ fontSize: '12px', color: 'var(--text-muted)' }}>
          独立対象マスを確認中...
        </div>
      ) : secedePreviewError ? (
        <div
          style={{
            fontSize: '12px',
            color: '#fca5a5',
            display: 'flex',
            alignItems: 'center',
            gap: '8px',
          }}
        >
          <span>{secedePreviewError}</span>
          <button
            type="button"
            class="btn btn-sm"
            onClick={() => void loadSecessionPreview(myFactionId)}
          >
            再取得
          </button>
        </div>
      ) : secedePreview ? (
        <>
          <div
            style={{
              fontSize: '12px',
              color: 'var(--text-main)',
              lineHeight: 1.5,
              marginBottom: '8px',
            }}
          >
            {secedePreview.secession_min_cluster > 0 && (
              <div>
                地盤（縦・横・斜めでつながる最大の塊） {secedePreview.largest_cluster.toLocaleString()} / {secedePreview.secession_min_cluster.toLocaleString()} マス
              </div>
            )}
            {secedePreview.secession_min_ticks > 0 && (
              <div>
                所属期間 {secedePreview.membership_ticks == null
                  ? '待機済み'
                  : secedePreview.membership_ticks + ' / ' + secedePreview.secession_min_ticks + ' Tick'}
              </div>
            )}
            <div>消費 {secedePreview.secession_ap_cost} AP（現在 {secedePreview.ap} AP）</div>
            <div>
              自分の塗り記録マス:{' '}
              <strong>{secedePreview.secedable_cells.toLocaleString()} マス</strong>
              {secedePreview.secedable_cells > 0 && (
                <span style={{ color: 'var(--text-muted)' }}>
                  {' '}
                  （うち持ち出し割合 {secedePreview.secession_min_pct ?? 30}〜
                  {secedePreview.secession_max_pct ?? 60}% ／ 目安{' '}
                  {(secedePreview.estimated_min_secede_cells ?? 0).toLocaleString()}〜
                  {(secedePreview.estimated_max_secede_cells ?? 0).toLocaleString()} マス
                  {secedePreview.protected_third_party_core_count > 0
                    ? ` ／ 他勢力の旧中核跡（中核化対象外）: ${secedePreview.protected_third_party_core_count}マス`
                    : ''}
                  ）
                </span>
              )}
            </div>
            <ul class="field-hint" style={{ marginTop: '4px', paddingLeft: '16px', marginBottom: 0 }}>
              <li>
                自分の記録マスの {secedePreview.secession_min_pct ?? 30}〜
                {secedePreview.secession_max_pct ?? 60}% をランダムに新勢力へ持ち出します（層数は1にリセット、残りの塗り記録は消去）。
              </li>
              <li>
                持ち出した元勢力の中核は引き継ぎます。追加の中核は候補マスの20〜50%が目安です。
                引き継ぐ中核と候補マスが離れていると、追加は0マスになることがあります。
              </li>
              <li>初期中核枠は使用済み・設立後の保護期間はありません。</li>
            </ul>
            {secedePreview.secedable_cells > 0 && secedePreview.can_secede && (
              <div
                style={{
                  marginTop: '6px',
                  color: '#fcd34d',
                  fontWeight: 600,
                }}
              >
                ※ 元勢力には最低1領土・1中核が残り、独立と同時に自動開戦します。参戦勢力の設立保護は解除されます。
                {secedePreview.defenders?.map(d => (
                  <div key={d.id}>{d.immediate ? '即時交戦' : '任意参戦候補'}　{d.name}（#{d.id}）</div>
                ))}
              </div>
            )}
          </div>

          {!secedePreview.can_secede ? (
            <div style={{ fontSize: '12px', color: '#fca5a5' }}>
              <button type="button" class="btn btn-sm" disabled={busy || secedePreviewLoading}
                onClick={() => void loadSecessionPreview(myFactionId)}>条件を再確認</button>{' '}
              {secedePreview.block_reason ?? '現在は分離独立できません'}
            </div>
          ) : (
            <form onSubmit={handleSecede}>
              <div class="form-field" style={{ marginBottom: '8px' }}>
                <div class="form-field-label-row">
                  <label htmlFor="secede-faction-name">新勢力名（1〜{maxNameLen}文字）</label>
                  <span class={getCharCounterClass(secedeNameLen, maxNameLen)} aria-live="polite">
                    {secedeNameLen} / {maxNameLen}
                  </span>
                </div>
                <input
                  id="secede-faction-name"
                  class="input"
                  value={secedeName}
                  aria-invalid={secedeNameTooLong || undefined}
                  onInput={(e) => setSecedeName((e.target as HTMLInputElement).value)}
                  placeholder="例: 独立防衛軍"
                  required
                />
                {secedeNameTooLong && (
                  <div
                    class="form-error"
                    role="alert"
                    style={{ fontSize: '12px', color: '#fca5a5', marginTop: '4px' }}
                  >
                    勢力名は1〜{maxNameLen}文字で入力してください
                  </div>
                )}
              </div>
              <div class="form-field" style={{ marginBottom: '10px' }}>
                <label>
                  新勢力カラー（他勢力と重複不可）:{' '}
                  <span
                    class="color-dot"
                    style={{ background: PALETTE_HEX[secedeColorId] }}
                  />
                  ID #{secedeColorId}
                </label>
                <ColorPaletteGrid
                  compact
                  selectedColorId={secedeColorId}
                  usedColors={usedColors}
                  disabled={busy}
                  onSelect={setSecedeColorId}
                />
              </div>
              <button
                type="submit"
                class="btn btn-danger btn-sm"
                disabled={
                  busy ||
                  confirmedCost == null ||
                  isPhaseLocked ||
                  !secedeName.trim() ||
                  secedeNameTooLong ||
                  usedColors.has(secedeColorId)
                }
              >
                {busy ? '実行中...' : secedePreviewLoading ? '確認中...' : '分離独立を実行する（自動開戦）'}
              </button>
            </form>
          )}
        </>
      ) : null}
    </div>
  );
}
