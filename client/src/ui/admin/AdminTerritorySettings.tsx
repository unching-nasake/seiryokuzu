import { SaveNotice, useFieldError } from './SaveNotice';
import { useEffect, useRef, useState } from 'preact/hooks';
import {
  DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS,
  DEFAULT_POINT_AP_GRANT_COST_PER_MEMBER_AP,
  DEFAULT_POINT_AP_GRANT_MAX_AP,
  MAX_DEVELOPMENT_LIMIT,
  MAX_LAYERS_LIMIT,
  MAX_POINT_UNIT_LEN,
} from '../../shared/protocol';
import { DEFAULT_GAME_RULES, fallbackNum, numVal, parseNumInput } from './adminConfig';
import type { AdminRulesTabProps } from './AdminRulesTab';

export function parseEnabledEncirclementTicks(raw: string): number {
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return Number.NaN;
  const n = Number(trimmed);
  return Number.isInteger(n) && n >= 1 && n <= 100 ? n : Number.NaN;
}

export function AdminTerritorySettings({
  busy,
  gameRules,
  setGameRules,
  onSaveRulesConfig: handleSaveRulesConfig,
  pointUnitInput,
  setPointUnitInput,
  onSavePointUnit,
}: Pick<
  AdminRulesTabProps,
  | 'busy'
  | 'gameRules'
  | 'setGameRules'
  | 'onSaveRulesConfig'
  | 'pointUnitInput'
  | 'setPointUnitInput'
  | 'onSavePointUnit'
>) {
  const initialTicks = gameRules.encirclement_capture_ticks;
  const lastEncirclementCaptureTicksRef = useRef<number>(
    Number.isInteger(initialTicks) && initialTicks >= 1 && initialTicks <= 100
      ? initialTicks
      : DEFAULT_GAME_RULES.encirclement_capture_ticks
  );
  // 陥落の有効／無効と入力途中の数値文字列を分離し、有効中の空・0・範囲外入力で欄が消えたり 0 保存されないようにする
  const [encirclementCaptureEnabled, setEncirclementCaptureEnabled] = useState<boolean>(
    () => initialTicks !== 0
  );
  const [encirclementTicksInput, setEncirclementTicksInput] = useState<string>(() =>
    initialTicks > 0 && Number.isFinite(initialTicks)
      ? String(initialTicks)
      : String(lastEncirclementCaptureTicksRef.current)
  );
  const lastPropTicksRef = useRef<number>(initialTicks);

  useEffect(() => {
    const next = gameRules.encirclement_capture_ticks;
    // 自分が入力途中で NaN をセットした更新ではローカルの enabled / 入力文字列を維持する
    if (Number.isNaN(next)) {
      lastPropTicksRef.current = next;
      return;
    }
    if (Object.is(next, lastPropTicksRef.current)) {
      return;
    }
    lastPropTicksRef.current = next;
    if (next === 0) {
      setEncirclementCaptureEnabled(false);
    } else if (Number.isInteger(next) && next >= 1 && next <= 100) {
      lastEncirclementCaptureTicksRef.current = next;
      setEncirclementCaptureEnabled(true);
      setEncirclementTicksInput(String(next));
    }
  }, [gameRules.encirclement_capture_ticks]);

  const encirclementInputInvalid =
    encirclementCaptureEnabled &&
    Number.isNaN(parseEnabledEncirclementTicks(encirclementTicksInput));

  const fieldError = useFieldError();
  return (
    <section class="admin-card" style={{ marginTop: '18px' }}>
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          flexWrap: 'wrap',
          gap: '10px',
          marginBottom: '12px',
        }}
      >
        <div>
          <h2>領土設定</h2>
        </div>
        <button
          type="button"
          class="btn btn-sm"
          onClick={() =>
            setGameRules((prev) => ({
              ...prev,
              max_layers: DEFAULT_GAME_RULES.max_layers,
              max_development: DEFAULT_GAME_RULES.max_development,
              point_ap_grant_cooldown_ticks: DEFAULT_GAME_RULES.point_ap_grant_cooldown_ticks,
              point_ap_grant_cost_per_member_ap: DEFAULT_GAME_RULES.point_ap_grant_cost_per_member_ap,
              point_ap_grant_max_ap: DEFAULT_GAME_RULES.point_ap_grant_max_ap,
              initial_core_quota: DEFAULT_GAME_RULES.initial_core_quota,
              assimilation_required_ticks: 10,
              assimilation_max_distance: DEFAULT_GAME_RULES.assimilation_max_distance,
              overseas_assimilation_max_distance: 50,
              old_core_ttl_ticks: 10,
              encirclement_capture_ticks: DEFAULT_GAME_RULES.encirclement_capture_ticks,
            }))
          }
        >
          標準設定に戻す
        </button>
      </div>

      <form onSubmit={(e) => void handleSaveRulesConfig(e, 'territory')}>
        <div class="admin-grid">
          <div class="form-field">
            <label>重ね塗り最大層数（1〜{MAX_LAYERS_LIMIT} / 標準: {DEFAULT_GAME_RULES.max_layers}層）</label>
            <input
              {...fieldError('max_layers')}
              type="number"
              class="input"
              min={1}
              max={MAX_LAYERS_LIMIT}
              value={numVal(gameRules.max_layers)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  max_layers: parseNumInput((e.target as HTMLInputElement).value),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  max_layers: Math.max(1, fallbackNum(prev.max_layers, DEFAULT_GAME_RULES.max_layers)),
                }))
              }
            />
          </div>
          <div class="form-field">
            <label>初期中核付与枠（1〜1000 / 標準: {DEFAULT_GAME_RULES.initial_core_quota}マス）</label>
            <input
              {...fieldError('initial_core_quota')}
              type="number"
              class="input"
              min={1}
              max={1000}
              value={numVal(gameRules.initial_core_quota)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  initial_core_quota: parseNumInput((e.target as HTMLInputElement).value),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  initial_core_quota: Math.max(1, fallbackNum(prev.initial_core_quota, DEFAULT_GAME_RULES.initial_core_quota)),
                }))
              }
            />
          </div>
          <div class="form-field">
            <label>自然中核化（同化）までの必要 Tick（1〜100 / 標準: 10）</label>
            <input
              {...fieldError('assimilation_required_ticks')}
              type="number"
              class="input"
              min={1}
              max={100}
              value={numVal(gameRules.assimilation_required_ticks)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  assimilation_required_ticks: parseNumInput(
                    (e.target as HTMLInputElement).value
                  ),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  assimilation_required_ticks: Math.max(
                    1,
                    fallbackNum(prev.assimilation_required_ticks, 10)
                  ),
                }))
              }
            />
          </div>
          <div class="form-field">
            <label>自然中核化の範囲（0=無制限 / 1〜50マス / 標準: {DEFAULT_GAME_RULES.assimilation_max_distance}マス）</label>
            <input
              {...fieldError('assimilation_max_distance')}
              type="number"
              class="input"
              min={0}
              max={50}
              value={numVal(gameRules.assimilation_max_distance)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  assimilation_max_distance: parseNumInput(
                    (e.target as HTMLInputElement).value
                  ),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  assimilation_max_distance: Math.max(
                    0,
                    fallbackNum(prev.assimilation_max_distance, DEFAULT_GAME_RULES.assimilation_max_distance)
                  ),
                }))
              }
            />
            <div class="field-hint">
              中核マスから陸続き（8近傍）で何マス以内の占領地まで同時に自然中核化を進めるか設定します。0 は陸続きすべて（海越え発進港は距離無制限）。
            </div>
          </div>
          <div class="form-field">
            <label>海越え自然中核化の範囲（0=無制限 / 1〜1000マス / 標準: 50マス）</label>
            <input
              {...fieldError('overseas_assimilation_max_distance')}
              type="number"
              class="input"
              min={0}
              max={1000}
              value={numVal(gameRules.overseas_assimilation_max_distance)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  overseas_assimilation_max_distance: parseNumInput(
                    (e.target as HTMLInputElement).value
                  ),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  overseas_assimilation_max_distance: Math.max(
                    0,
                    fallbackNum(prev.overseas_assimilation_max_distance, 50)
                  ),
                }))
              }
            />
            <div class="field-hint">
              対象の沿岸と同じ海域に面した発進港につながる自領（対象とは別の中核連結領域）の中核のうち、最寄りの中核から対象までをチェビシェフ距離（縦横の差の大きい方）で測り、何マス以内の飛び地沿岸まで海越え自然中核化を進めるか設定します。別海域にのみ面する近い中核は起点になりません。0 は距離無制限。
            </div>
          </div>
            <div class="form-field">
            <label>旧中核履歴の保持 Tick（0〜100 / 標準: 10）</label>
            <input
              {...fieldError('old_core_ttl_ticks')}
              type="number"
              class="input"
              min={0}
              max={100}
              value={numVal(gameRules.old_core_ttl_ticks)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  old_core_ttl_ticks: parseNumInput((e.target as HTMLInputElement).value),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  old_core_ttl_ticks: Math.max(0, fallbackNum(prev.old_core_ttl_ticks, 10)),
                }))
              }
            />
            <div class="field-hint">
              0 で無効になります。履歴が残る間に元の勢力が奪還すると、即座に中核が復活します。旧中核履歴が消えた次のTickから、条件を満たすと自然中核化のカウントが始まります。
            </div>
          </div>
          <div class="form-field">
            <label
              style={{
                display: 'flex',
                alignItems: 'center',
                gap: '6px',
                cursor: 'pointer',
              }}
            >
              <input
                type="checkbox"
                checked={encirclementCaptureEnabled}
                onChange={(e) => {
                  const checked = (e.target as HTMLInputElement).checked;
                  if (checked) {
                    const restored = Math.min(
                      100,
                      Math.max(
                        1,
                        Math.round(
                          lastEncirclementCaptureTicksRef.current ||
                            DEFAULT_GAME_RULES.encirclement_capture_ticks
                        )
                      )
                    );
                    lastPropTicksRef.current = restored;
                    setEncirclementCaptureEnabled(true);
                    setEncirclementTicksInput(String(restored));
                    setGameRules((prev) => ({
                      ...prev,
                      encirclement_capture_ticks: restored,
                    }));
                  } else {
                    lastPropTicksRef.current = 0;
                    setEncirclementCaptureEnabled(false);
                    setGameRules((prev) => ({
                      ...prev,
                      encirclement_capture_ticks: 0,
                    }));
                  }
                }}
              />
              <span>包囲陥落を有効にする</span>
            </label>
            {encirclementCaptureEnabled ? (
              <div style={{ marginTop: '6px' }}>
                <label>陥落までの必要 Tick（1〜100 / 標準: {DEFAULT_GAME_RULES.encirclement_capture_ticks}）</label>
                <input
                  {...fieldError('encirclement_capture_ticks')}
                  type="number"
                  class="input"
                  min={1}
                  max={100}
                  value={encirclementTicksInput}
                  aria-invalid={encirclementInputInvalid || undefined}
                  onInput={(e) => {
                    const raw = (e.target as HTMLInputElement).value;
                    setEncirclementTicksInput(raw);
                    const parsed = parseEnabledEncirclementTicks(raw);
                    if (!Number.isNaN(parsed)) {
                      lastEncirclementCaptureTicksRef.current = parsed;
                    }
                    lastPropTicksRef.current = parsed;
                    setGameRules((prev) => ({
                      ...prev,
                      encirclement_capture_ticks: parsed,
                    }));
                  }}
                />
                {encirclementInputInvalid && (
                  <div class="field-hint" style={{ color: 'var(--color-danger, #c62828)' }}>
                    1〜100 の整数を入力してください（無効にする場合はチェックを外してください）。
                  </div>
                )}
              </div>
            ) : (
              <div class="field-hint" style={{ color: 'var(--color-danger, #c62828)', marginTop: '6px' }}>
                保存すると包囲陥落が無効になり、積算済みの包囲進捗はすべて消去されます。
              </div>
            )}
            <div class="field-hint">
              戦争中の敵勢力に8近傍で完全包囲された中核なしクラスタが、何Tick連続で敵領土へ陥落するか設定します（海越え補給線がある沿岸は対象外・包囲攻撃ボーナスとは独立して設定可能）。無効にして保存すると、積算済みの包囲進捗が消去されます。
            </div>
          </div>
          <div class="form-field">
            <label>開発度上限（0〜{MAX_DEVELOPMENT_LIMIT} / 標準: {DEFAULT_GAME_RULES.max_development}）</label>
            <input
              {...fieldError('max_development')}
              type="number"
              class="input"
              min={0}
              max={MAX_DEVELOPMENT_LIMIT}
              value={numVal(gameRules.max_development ?? DEFAULT_GAME_RULES.max_development!)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  max_development: parseNumInput((e.target as HTMLInputElement).value),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  max_development: Math.max(
                    0,
                    Math.min(
                      MAX_DEVELOPMENT_LIMIT,
                      fallbackNum(prev.max_development ?? DEFAULT_GAME_RULES.max_development!, DEFAULT_GAME_RULES.max_development!)
                    )
                  ),
                }))
              }
            />
            <div class="field-hint">
              引き下げて保存すると、上限を超える既存マスの開発度と勢力ごとの毎Tick産出量が即時クランプされます（0で開発無効）。
            </div>
          </div>
          <div class="form-field">
            <label>全メンバーAP配布クールダウン（0〜1000 Tick / 標準: {DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS}）</label>
            <input
              {...fieldError('point_ap_grant_cooldown_ticks')}
              type="number"
              class="input"
              min={0}
              max={1000}
              value={numVal(gameRules.point_ap_grant_cooldown_ticks ?? DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  point_ap_grant_cooldown_ticks: parseNumInput((e.target as HTMLInputElement).value),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  point_ap_grant_cooldown_ticks: Math.max(
                    0,
                    Math.min(
                      1000,
                      fallbackNum(prev.point_ap_grant_cooldown_ticks ?? DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS, DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS)
                    )
                  ),
                }))
              }
            />
          </div>
          <div class="form-field">
            <label>全メンバーAP配布単価（1〜10000 pt/人・AP / 標準: {DEFAULT_POINT_AP_GRANT_COST_PER_MEMBER_AP}）</label>
            <input
              {...fieldError('point_ap_grant_cost_per_member_ap')}
              type="number"
              class="input"
              min={1}
              max={10000}
              value={numVal(gameRules.point_ap_grant_cost_per_member_ap ?? DEFAULT_POINT_AP_GRANT_COST_PER_MEMBER_AP)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  point_ap_grant_cost_per_member_ap: parseNumInput((e.target as HTMLInputElement).value),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  point_ap_grant_cost_per_member_ap: Math.max(
                    1,
                    Math.min(
                      10000,
                      fallbackNum(prev.point_ap_grant_cost_per_member_ap ?? DEFAULT_POINT_AP_GRANT_COST_PER_MEMBER_AP, DEFAULT_POINT_AP_GRANT_COST_PER_MEMBER_AP)
                    )
                  ),
                }))
              }
            />
          </div>
          <div class="form-field">
            <label>全メンバーAP配布上限（1〜10000 AP/回 / 標準: {DEFAULT_POINT_AP_GRANT_MAX_AP}）</label>
            <input
              {...fieldError('point_ap_grant_max_ap')}
              type="number"
              class="input"
              min={1}
              max={10000}
              value={numVal(gameRules.point_ap_grant_max_ap ?? DEFAULT_POINT_AP_GRANT_MAX_AP)}
              onInput={(e) =>
                setGameRules((prev) => ({
                  ...prev,
                  point_ap_grant_max_ap: parseNumInput((e.target as HTMLInputElement).value),
                }))
              }
              onBlur={() =>
                setGameRules((prev) => ({
                  ...prev,
                  point_ap_grant_max_ap: Math.max(
                    1,
                    Math.min(
                      10000,
                      fallbackNum(prev.point_ap_grant_max_ap ?? DEFAULT_POINT_AP_GRANT_MAX_AP, DEFAULT_POINT_AP_GRANT_MAX_AP)
                    )
                  ),
                }))
              }
            />
          </div>
        </div>
        <button
          type="submit"
          class="btn btn-primary"
          style={{ marginTop: '8px' }}
          disabled={busy}
        >
          {busy ? '保存中...' : '領土設定を保存して反映する'}
        </button>
        <SaveNotice target="territory" />
      </form>
      {onSavePointUnit && setPointUnitInput && (
        <form onSubmit={(e) => void onSavePointUnit(e)} style={{ marginTop: '14px', paddingTop: '12px', borderTop: '1px solid var(--border)' }}>
          <div class="form-field" style={{ maxWidth: '320px' }}>
            <label htmlFor="admin-point-unit">勢力ポイント単位（1〜{MAX_POINT_UNIT_LEN}文字 / 標準: 💰️）</label>
            <div style={{ display: 'flex', gap: '8px' }}>
              <input
                {...fieldError('point_unit')}
                id="admin-point-unit"
                type="text"
                class="input"
                maxLength={16}
                value={pointUnitInput ?? ''}
                onInput={(e) => setPointUnitInput((e.target as HTMLInputElement).value)}
              />
              <button type="submit" class="btn btn-primary" disabled={busy}>
                単位を保存
              </button>
            </div>
          </div>
          <SaveNotice target="point_unit" />
        </form>
      )}
    </section>
  );
}
