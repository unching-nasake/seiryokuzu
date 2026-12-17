import { Dispatch, StateUpdater } from 'preact/hooks';
import { AdminStatus, ApConfig, CostConfig, GameRulesConfig } from '../../shared/protocol';
import { GameRulesSection } from './adminConfig';
import { AdminApSettings } from './AdminApSettings';
import { AdminCostSettings } from './AdminCostSettings';
import { AdminTerritorySettings } from './AdminTerritorySettings';
import { AdminTickSettings } from './AdminTickSettings';
import { AdminDiplomacySettings } from './AdminDiplomacySettings';
import { AdminRateSettings } from './AdminRateSettings';

export interface AdminRulesTabProps {
  status: AdminStatus;
  busy: boolean;
  apConfig: ApConfig;
  setApConfig: Dispatch<StateUpdater<ApConfig>>;
  costConfig: CostConfig;
  setCostConfig: Dispatch<StateUpdater<CostConfig>>;
  gameRules: GameRulesConfig;
  setGameRules: Dispatch<StateUpdater<GameRulesConfig>>;
  onSaveAllRules: () => void | Promise<void>;
  onSaveApConfig: (e: Event) => void | Promise<void>;
  onSaveCostConfig: (e: Event) => void | Promise<void>;
  onSaveRulesConfig: (e: Event, section: GameRulesSection) => void | Promise<void>;
}

export function AdminRulesTab(props: AdminRulesTabProps) {
  const { busy, onSaveAllRules: handleSaveAllRules } = props;
  return (
      <>
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            flexWrap: 'wrap',
            gap: '8px',
            marginBottom: '12px',
          }}
        >
          <span style={{ fontSize: '12px', color: 'var(--text-muted)' }}>
            各設定を変更後、個別保存または右の「すべて一括保存」で即時反映できます。
          </span>
          <button
            type="button"
            class="btn btn-gold"
            disabled={busy}
            onClick={() => void handleSaveAllRules()}
          >
            {busy ? '保存中...' : 'すべてのルール設定を一括保存'}
          </button>
        </div>

        <AdminApSettings {...props} />

        {/* アクションコスト・中核距離設定 */}
        <AdminCostSettings {...props} />

        {/* 領土設定 */}
        <AdminTerritorySettings {...props} />

        {/* Tick設定 */}
        <AdminTickSettings {...props} />

        {/* 外交・勢力設定 */}
        <AdminDiplomacySettings {...props} />

        {/* マス色変更レート制限 */}
        <AdminRateSettings {...props} />
      </>
  );
}
