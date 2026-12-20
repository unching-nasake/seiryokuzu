import { useRef, useState } from 'preact/hooks';
import { useModalFocusTrap } from '../useModalFocusTrap';
import { getWarCaptureStats, resolveWarSides, warCount } from '../../shared/diplomacy';
import {
  DiplomacyState,
  FactionSummary,
  PALETTE_HEX,
} from '../../shared/protocol';
import { FactionLabel } from './FactionLabel';
import { Campaigns } from './Campaigns';
import { WarCaptureBar } from './WarCaptureBar';

type DiplomacyTab = 'wars' | 'truces' | 'alliances' | 'protection';

export interface DiplomacyModalProps {
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  onClose: () => void;
}

/** 全勢力の交戦状況・停戦状況・同盟・設立後保護期間をタブ分けして一覧表示する世界情勢モーダル */
export function DiplomacyModal({
  factions,
  diplomacy,
  onClose,
}: DiplomacyModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);
  const [activeTab, setActiveTab] = useState<DiplomacyTab>('wars');
  const fMap = new Map(factions.map((f) => [f.id, f]));

  const grouped = new Set(diplomacy.campaigns?.map(c => c.id));
  const single = diplomacy.wars.filter(w => !w.war_id || !grouped.has(w.war_id));
  const hasUnknownSideWar = diplomacy.wars.some((w) => !resolveWarSides(w).known);
  const activeWarCount = warCount(diplomacy.wars, diplomacy.campaigns);
  const allTruces = diplomacy.truces ?? [];
  const allAlliances = diplomacy.alliances ?? [];
  const protectedFactions = factions.filter((f) => (f.protection_remaining_ticks ?? 0) > 0);

  const tabs: { id: DiplomacyTab; label: string; count: number }[] = [
    { id: 'wars', label: '戦争', count: activeWarCount },
    { id: 'truces', label: '停戦', count: allTruces.length },
    { id: 'alliances', label: '同盟', count: allAlliances.length },
    { id: 'protection', label: '保護期間', count: protectedFactions.length },
  ];

  return (
    <div class="modal-backdrop" onClick={onClose}>
      <div
        ref={cardRef}
        class="modal-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="diplomacy-modal-title"
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
      >
        <div class="modal-header">
          <h2 id="diplomacy-modal-title">世界情勢</h2>
          <button class="btn btn-sm btn-exit" onClick={onClose}>
            閉じる
          </button>
        </div>

        <div class="help-tabs" role="tablist" aria-label="世界情勢カテゴリ">
          {tabs.map((tab) => {
            const isActive = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                id={`diplomacy-tab-${tab.id}`}
                type="button"
                role="tab"
                aria-selected={isActive}
                aria-controls={`diplomacy-panel-${tab.id}`}
                class={`btn btn-sm notif-tab-btn ${isActive ? 'btn-primary' : ''}`}
                onClick={() => setActiveTab(tab.id)}
              >
                <span>{tab.label}</span>
                <span class="notif-tab-count">({tab.count})</span>
              </button>
            );
          })}
        </div>

        {activeTab === 'wars' && (
          <div id="diplomacy-panel-wars" role="tabpanel" aria-labelledby="diplomacy-tab-wars">
            <div class="section-title">全勢力の交戦状況</div>
            <Campaigns diplomacy={diplomacy} />
            {(single.length > 0 || !diplomacy.wars.length) && (
            <div class="table-scroll">
              <table class="list-table">
                <thead>
                  <tr>
                    <th class="war-col-attacker">侵略側</th>
                    <th class="war-col-defender">防衛側</th>
                    <th
                      class="war-cap-col"
                      title="侵略側が奪ったマス数 / 防衛側が奪ったマス数（不明時は左勢力 / 右勢力）"
                    >
                      奪取数
                    </th>
                    <th>開戦時刻</th>
                  </tr>
                </thead>
                <tbody>
                  {single.map((w) => {
                    const stats = getWarCaptureStats(w);
                    return (
                      <tr key={`${w.faction_a}-${w.faction_b}`}>
                        {stats.known ? (
                          <>
                            <td><FactionLabel factionId={stats.attackerId} factionMap={fMap} /></td>
                            <td><FactionLabel factionId={stats.defenderId} factionMap={fMap} /></td>
                            <td class="war-cap-cell">
                              <WarCaptureBar
                                leftCount={stats.attackerCaptures}
                                rightCount={stats.defenderCaptures}
                                leftText={stats.attackerCaptures.toLocaleString()}
                                rightText={stats.defenderCaptures.toLocaleString()}
                                variant="world"
                                compact
                                title={`侵略側が奪った数: ${stats.attackerCaptures.toLocaleString()} マス / 防衛側が奪った数: ${stats.defenderCaptures.toLocaleString()} マス`}
                              />
                            </td>
                          </>
                        ) : (
                          <>
                            <td colSpan={2}>
                              <span class="war-unknown-pair">
                                <span class="mini-badge badge-war-unknown">侵略・防衛不明</span>
                                <span><FactionLabel factionId={stats.factionA} factionMap={fMap} /></span>
                                <span class="war-pair-sep" aria-hidden="true">⚔</span>
                                <span><FactionLabel factionId={stats.factionB} factionMap={fMap} /></span>
                              </span>
                            </td>
                            <td class="war-cap-cell">
                              <WarCaptureBar
                                leftCount={stats.factionACaptures}
                                rightCount={stats.factionBCaptures}
                                leftText={stats.factionACaptures.toLocaleString()}
                                rightText={stats.factionBCaptures.toLocaleString()}
                                variant="world-unknown"
                                compact
                                title={`左勢力が奪った数: ${stats.factionACaptures.toLocaleString()} マス / 右勢力が奪った数: ${stats.factionBCaptures.toLocaleString()} マス`}
                              />
                            </td>
                          </>
                        )}
                        <td style={{ color: 'var(--text-muted)' }}>
                          {new Date(w.started_at).toLocaleString('ja-JP')}
                        </td>
                      </tr>
                    );
                  })}
                  {diplomacy.wars.length === 0 && (
                    <tr>
                      <td colSpan={4} style={{ color: 'var(--text-muted)' }}>
                        現在、盤面全体で発生している戦争はありません。
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>
            )}
            {hasUnknownSideWar && (
              <p class="war-unknown-footnote">
                ※ 開戦記録から侵略側・防衛側を判定できない戦争は「侵略・防衛不明」として表示しています。
              </p>
            )}
          </div>
        )}

        {activeTab === 'truces' && (
          <div id="diplomacy-panel-truces" role="tabpanel" aria-labelledby="diplomacy-tab-truces">
            <div class="section-title">全勢力の停戦状況</div>
            <div class="table-scroll">
              <table class="list-table">
                <thead>
                  <tr>
                    <th>勢力 A</th>
                    <th>勢力 B</th>
                    <th>残り停戦期間</th>
                  </tr>
                </thead>
                <tbody>
                  {allTruces.map((t) => (
                    <tr key={`${t.faction_a}-${t.faction_b}`}>
                      <td><FactionLabel factionId={t.faction_a} factionMap={fMap} /></td>
                      <td><FactionLabel factionId={t.faction_b} factionMap={fMap} /></td>
                      <td style={{ color: '#6ee7b7', fontWeight: 600 }}>
                        残り {t.remaining_ticks} Tick
                      </td>
                    </tr>
                  ))}
                  {allTruces.length === 0 && (
                    <tr>
                      <td colSpan={3} style={{ color: 'var(--text-muted)' }}>
                        現在、停戦期間中の勢力はありません。
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>
          </div>
        )}

        {activeTab === 'alliances' && (
          <div id="diplomacy-panel-alliances" role="tabpanel" aria-labelledby="diplomacy-tab-alliances">
            <div class="section-title">全勢力の同盟</div>
            <div class="table-scroll">
              <table class="list-table">
                <thead>
                  <tr>
                    <th>同盟名</th>
                    <th>盟主</th>
                    <th>勢力数</th>
                    <th>加盟勢力</th>
                  </tr>
                </thead>
                <tbody>
                  {allAlliances.map((a) => (
                    <tr key={a.id}>
                      <td style={{ overflowWrap: 'anywhere', wordBreak: 'break-word' }}>
                        <span class="color-dot" style={{ background: PALETTE_HEX[a.color_id] }} />
                        {a.name}
                      </td>
                      <td>
                        {a.members.length > 0 ? (
                          <FactionLabel factionId={a.members[0]} factionMap={fMap} />
                        ) : (
                          '—'
                        )}
                      </td>
                      <td style={{ whiteSpace: 'nowrap' }}>{a.members.length} 勢力</td>
                      <td>
                        <div style={{ display: 'flex', flexWrap: 'wrap', gap: '4px 10px' }}>
                          {a.members.map((memberId) => (
                            <FactionLabel key={memberId} factionId={memberId} factionMap={fMap} />
                          ))}
                        </div>
                      </td>
                    </tr>
                  ))}
                  {allAlliances.length === 0 && (
                    <tr>
                      <td colSpan={4} style={{ color: 'var(--text-muted)' }}>
                        現在、結成されている同盟はありません。
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>
          </div>
        )}

        {activeTab === 'protection' && (
          <div id="diplomacy-panel-protection" role="tabpanel" aria-labelledby="diplomacy-tab-protection">
            <div class="section-title">設立後保護期間中の勢力</div>
            <div class="table-scroll">
              <table class="list-table">
                <thead>
                  <tr>
                    <th>勢力</th>
                    <th>残り保護期間</th>
                  </tr>
                </thead>
                <tbody>
                  {protectedFactions.map((f) => (
                    <tr key={f.id}>
                      <td><FactionLabel factionId={f.id} factionMap={fMap} /></td>
                      <td style={{ color: '#7dd3fc', fontWeight: 600 }}>
                        残り {f.protection_remaining_ticks} Tick
                      </td>
                    </tr>
                  ))}
                  {protectedFactions.length === 0 && (
                    <tr>
                      <td colSpan={2} style={{ color: 'var(--text-muted)' }}>
                        現在、保護期間中の勢力はありません。
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
