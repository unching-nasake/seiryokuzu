import { AutoPaintStrategy, FactionSummary } from '../../../shared/protocol';

export interface AutoPaintStrategySectionProps {
  autoPaintStrategy: AutoPaintStrategy;
  autoPaintStrategyFactionId: number;
  autoPaintTargetLayers: number;
  maxLayers: number;
  warOpponents: FactionSummary[];
  warOpponentIds: ReadonlySet<number>;
  otherFactions: FactionSummary[];
  busy: boolean;
  isPhaseLocked: boolean;
  onChangeStrategy: (strategy: AutoPaintStrategy) => void;
  onChangeStrategyFactionId: (factionId: number) => void;
  onChangeTargetLayers: (layers: number) => void;
}

/** 自動塗りモーダル内の通常モード方針・侵攻/防衛対象勢力選択セクション */
export function AutoPaintStrategySection({
  autoPaintStrategy,
  autoPaintStrategyFactionId,
  autoPaintTargetLayers,
  maxLayers,
  warOpponents,
  warOpponentIds,
  otherFactions,
  busy,
  isPhaseLocked,
  onChangeStrategy,
  onChangeStrategyFactionId,
  onChangeTargetLayers,
}: AutoPaintStrategySectionProps) {
  const effectiveReinforceLimit =
    autoPaintTargetLayers === 0 ? maxLayers : Math.min(autoPaintTargetLayers, maxLayers);

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px', alignItems: 'center' }}>
        <span style={{ fontSize: '12px', color: 'var(--text-muted)' }}>方針:</span>
        <div class="auto-paint-mode-switch">
          <button
            type="button"
            class={`btn btn-sm ${autoPaintStrategy === 'default' ? 'btn-primary' : ''}`}
            disabled={busy || isPhaseLocked}
            onClick={() => {
              onChangeStrategy('default');
              onChangeStrategyFactionId(0);
            }}
          >
            デフォルト
          </button>
          {warOpponentIds.size > 0 && (
            <button
              type="button"
              class={`btn btn-sm ${autoPaintStrategy === 'invade' ? 'btn-primary' : ''}`}
              disabled={busy || isPhaseLocked}
              onClick={() => {
                onChangeStrategy('invade');
                if (
                  warOpponentIds.size <= 1 ||
                  !warOpponentIds.has(autoPaintStrategyFactionId)
                ) {
                  onChangeStrategyFactionId(0);
                }
              }}
            >
              侵攻
            </button>
          )}
          <button
            type="button"
            class={`btn btn-sm ${autoPaintStrategy === 'defend' ? 'btn-primary' : ''}`}
            disabled={busy || isPhaseLocked}
            onClick={() => {
              onChangeStrategy('defend');
              if (
                autoPaintStrategyFactionId <= 0 ||
                !otherFactions.some((f) => f.id === autoPaintStrategyFactionId)
              ) {
                onChangeStrategyFactionId(0);
              }
            }}
          >
            防衛
          </button>
        </div>
      </div>

      {autoPaintStrategy === 'default' && (
        <div
          style={{
            display: 'flex',
            flexDirection: 'column',
            gap: '4px',
            padding: '8px 10px',
            borderRadius: '8px',
            background: 'rgba(148, 163, 184, 0.08)',
            border: '1px solid rgba(148, 163, 184, 0.25)',
          }}
        >
          <div style={{ fontSize: '11.5px', color: 'var(--text-muted)', lineHeight: 1.45 }}>
            通常は、同盟国・宗主国・保護国を除く他勢力に接する自領だけを重ね塗りします。斜めの接触も含め、交戦相手との国境を優先します。対象の国境ができるまでは拡張を優先します。「同盟・保護国支援」がオフで、同盟国・宗主国・保護国だけに接し、海越えを含めて拡張先がない場合は、防衛と同じく外周から重ね塗りします。同盟未加入の宗主国・保護国も対象です。AP不足だけでは防衛に切り替えません。対象の国境ができた時点の残りAPは、平時は拡張に25％、重ね塗りに75％、戦時は拡張・侵攻と重ね塗りに半分ずつ配分します。拡張枠の端数は切り上げます。片方で余ったAPはもう一方に回します。上限1層なら拡張・侵攻のみです。
          </div>
        </div>
      )}

      {autoPaintStrategy === 'invade' && (
        <div
          style={{
            display: 'flex',
            flexDirection: 'column',
            gap: '6px',
            padding: '8px 10px',
            borderRadius: '8px',
            background: 'rgba(239, 68, 68, 0.08)',
            border: '1px solid rgba(239, 68, 68, 0.25)',
          }}
        >
          {warOpponentIds.size >= 2 && (
            <label style={{ display: 'flex', alignItems: 'center', gap: '8px', fontSize: '12px', flexWrap: 'wrap' }}>
              <span>侵攻対象:</span>
              <select
                class="input"
                style={{ width: 'auto', minWidth: '180px', padding: '3px 8px', fontSize: '12px' }}
                disabled={busy || isPhaseLocked}
                value={autoPaintStrategyFactionId}
                onChange={(e) =>
                  onChangeStrategyFactionId(
                    Number((e.target as HTMLSelectElement).value) || 0
                  )
                }
              >
                <option value={0}>ランダム（全交戦勢力）</option>
                {warOpponents.map((f) => (
                  <option key={f.id} value={f.id}>
                    {f.name}
                  </option>
                ))}
                {Array.from(warOpponentIds)
                  .filter((id) => !warOpponents.some((f) => f.id === id))
                  .sort((a, b) => a - b)
                  .map((id) => (
                    <option key={id} value={id}>
                      {`勢力 #${id}`}
                    </option>
                  ))}
              </select>
            </label>
          )}
          <div style={{ fontSize: '11.5px', color: 'var(--text-muted)', lineHeight: 1.45 }}>
            戦争中の相手領土のみを優先して奪取します。塗れる敵地がない場合（特定勢力指定時にその勢力を塗れない場合も含む）は空き地塗りや重ね塗りをせずAPを温存します。戦争相手が0になると自動でデフォルトに戻ります。
          </div>
        </div>
      )}

      {autoPaintStrategy === 'defend' && (
        <div
          style={{
            display: 'flex',
            flexDirection: 'column',
            gap: '6px',
            padding: '8px 10px',
            borderRadius: '8px',
            background: 'rgba(56, 189, 248, 0.08)',
            border: '1px solid rgba(56, 189, 248, 0.25)',
          }}
        >
          <label style={{ display: 'flex', alignItems: 'center', gap: '8px', fontSize: '12px', flexWrap: 'wrap' }}>
            <span>優先する国境:</span>
            <select
              class="input"
              style={{ width: 'auto', minWidth: '180px', padding: '3px 8px', fontSize: '12px' }}
              disabled={busy || isPhaseLocked}
              value={autoPaintStrategyFactionId}
              onChange={(e) =>
                onChangeStrategyFactionId(
                  Number((e.target as HTMLSelectElement).value) || 0
                )
              }
            >
              <option value={0}>指定なし（全外周）</option>
              {autoPaintStrategyFactionId > 0 && !otherFactions.some(f => f.id === autoPaintStrategyFactionId) && (
                <option value={autoPaintStrategyFactionId}>勢力 #{autoPaintStrategyFactionId}（状態未確認）</option>
              )}
              {otherFactions.map((f) => (
                <option key={f.id} value={f.id}>
                  {f.name}
                  {warOpponentIds.has(f.id) ? '（戦争中）' : ''}
                </option>
              ))}
            </select>
          </label>
          {effectiveReinforceLimit <= 1 && (
            <div
              style={{
                display: 'flex',
                flexWrap: 'wrap',
                gap: '8px',
                alignItems: 'center',
                padding: '5px 8px',
                borderRadius: '6px',
                background: 'rgba(245, 158, 11, 0.14)',
                border: '1px solid rgba(245, 158, 11, 0.35)',
                color: '#fcd34d',
                fontSize: '11.5px',
              }}
            >
              <span>
                {maxLayers <= 1
                  ? '現在のルール上限が1層のため、防衛方針では重ね塗りを行わずAPを温存します。'
                  : '重ね塗り上限が「1層まで（重ね塗りなし）」のため、防衛方針ではAPを消費せず温存します。'}
              </span>
              {maxLayers > 1 && (
                <button
                  type="button"
                  class="btn btn-sm"
                  style={{ padding: '1px 7px', fontSize: '11px' }}
                  disabled={busy || isPhaseLocked}
                  onClick={() => onChangeTargetLayers(0)}
                >
                  ルール上限 ({maxLayers}層) へ変更
                </button>
              )}
            </div>
          )}
          <div style={{ fontSize: '11.5px', color: 'var(--text-muted)', lineHeight: 1.45 }}>
            自勢力領土の外周から内側へ向かって順に重ね塗りします（拡張は行わず、完了後はAPを温存します）。特定勢力を選ぶとその国境側から内側へ優先的に固めます。
          </div>
        </div>
      )}
    </div>
  );
}
