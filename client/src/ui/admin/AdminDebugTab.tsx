export interface AdminDebugTabProps {
  devMode: boolean;
  seedFactionCount: number;
  seedMembersPerFaction: number;
  seedInitialAp: number;
  savedMaxAp: number;
  seedPlaceCore: boolean;
  busy: boolean;
  onChangeSeedFactionCount: (value: number) => void;
  onChangeSeedMembersPerFaction: (value: number) => void;
  onChangeSeedInitialAp: (value: number) => void;
  onChangeSeedPlaceCore: (value: boolean) => void;
  onSeedFactions: (e: Event) => void | Promise<void>;
  onGrantAllAp: () => void | Promise<void>;
}

export function AdminDebugTab({
  devMode,
  seedFactionCount,
  seedMembersPerFaction,
  seedInitialAp,
  savedMaxAp,
  seedPlaceCore,
  busy,
  onChangeSeedFactionCount,
  onChangeSeedMembersPerFaction,
  onChangeSeedInitialAp,
  onChangeSeedPlaceCore,
  onSeedFactions,
  onGrantAllAp,
}: AdminDebugTabProps) {
  return (
    <section class="admin-card">
      <h2>手動デバッグ</h2>

      <div class="admin-grid">
        <form onSubmit={onSeedFactions}>
          <div class="section-title">複数勢力を一括生成する</div>
          {!devMode && (
            <div class="admin-alert admin-alert-err" style={{ marginBottom: '10px', fontSize: '12px' }}>
              本番モード（dev_mode: false）のため、勢力の一括生成および代理ログイン（アカウント切替）は無効化されています。
            </div>
          )}
          <div class="form-field">
            <label>
              生成する勢力数: <strong>{seedFactionCount}</strong> 勢力
            </label>
            <input
              type="range"
              class="slider"
              min={1}
              max={16}
              disabled={!devMode}
              value={seedFactionCount}
              onInput={(e) =>
                onChangeSeedFactionCount(Number((e.target as HTMLInputElement).value))
              }
            />
          </div>

          <div class="form-field">
            <label>
              1勢力あたりのプレイヤー数: <strong>{seedMembersPerFaction}</strong> 人
            </label>
            <input
              type="range"
              class="slider"
              min={1}
              max={5}
              disabled={!devMode}
              value={seedMembersPerFaction}
              onInput={(e) =>
                onChangeSeedMembersPerFaction(Number((e.target as HTMLInputElement).value))
              }
            />
          </div>

          <div class="form-field">
            <label>
              初期AP: <strong>{Math.min(seedInitialAp, savedMaxAp)}</strong> / {savedMaxAp}
            </label>
            <input
              type="range"
              class="slider"
              min={0}
              max={savedMaxAp}
              step={1}
              disabled={!devMode}
              value={Math.min(seedInitialAp, savedMaxAp)}
              onInput={(e) =>
                onChangeSeedInitialAp(Number((e.target as HTMLInputElement).value))
              }
            />
          </div>

          <div class="form-field">
            <label style={{ display: 'flex', alignItems: 'center', gap: '8px', cursor: 'pointer' }}>
              <input
                type="checkbox"
                disabled={!devMode}
                checked={seedPlaceCore}
                onChange={(e) =>
                  onChangeSeedPlaceCore((e.target as HTMLInputElement).checked)
                }
              />
              各勢力の初期中核（拠点1マス）をマップ上の空き陸地に自動配置する
            </label>
          </div>

          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
            <button
              type="submit"
              class="btn btn-primary"
              disabled={busy || !devMode}
            >
              {busy ? '処理中...' : `${seedFactionCount} 勢力を生成する`}
            </button>
            <button type="button" class="btn" disabled={busy} onClick={() => void onGrantAllAp()}>
              全プレイヤーAPを{savedMaxAp}にする
            </button>
          </div>
        </form>
      </div>
    </section>
  );
}
