use crate::board::{ActionMode, Cell};

// クライアント -> サーバー オペコード
pub const OP_CLIENT_ACTION: u8 = 0x01;
pub const OP_CLIENT_PING: u8 = 0x02;
pub const OP_CLIENT_BATCH_ACTION: u8 = 0x03;
pub const OP_CLIENT_BATCH_END: u8 = 0x04;

// サーバー -> クライアント オペコード
pub const OP_SERVER_CELL_DIFF: u8 = 0x81;
pub const OP_SERVER_ACTION_RESULT: u8 = 0x82;
pub const OP_SERVER_TICK_SYNC: u8 = 0x86;
pub const OP_SERVER_EVENT_JSON: u8 = 0x84;
pub const OP_SERVER_PONG: u8 = 0x85;
pub const OP_SERVER_DEV_DIFF: u8 = 0x87;

// アクション結果ステータス
pub const STATUS_OK: u8 = 0;
pub const STATUS_WAR_CONFIRM: u8 = 1;
pub const STATUS_ERROR: u8 = 2;

/// AP 値に変化がない・未確定であることを示すワイヤープロトコル用センチネル値 (u32::MAX)
pub const AP_UNCHANGED: u32 = u32::MAX;
/// 1回の盤面更新で差分バッチ配信から全盤面 resync_required 通知へ切り替える変更セル数しきい値
pub const BOARD_DIFF_RESYNC_THRESHOLD: usize = 12_000;

/// DB 上の保有 AP をワイヤープロトコル表現 (0..=u32::MAX-1) へ安全にクランプする（AP_UNCHANGED との衝突を回避）
#[inline]
pub fn encode_wire_ap(ap: i64) -> u32 {
    ap.clamp(0, (AP_UNCHANGED - 1) as i64) as u32
}

/// 開戦確認の承認条件（相手勢力ID・確認時の自勢力ID・承認AP上限・確認対象勢力集合の版）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WarConfirm {
    pub target_faction: u16,
    pub actor_faction: u16,
    /// 承認時の消費AP上限。旧形式（未送信）の場合は None となり確定を拒否する。
    pub max_cost_ap: Option<u16>,
    /// 確認した即時交戦先・不可侵満了待ち勢力ID集合の FNV-1a 64-bit 版。旧形式は None。
    pub war_scope_version: Option<u64>,
}

impl WarConfirm {
    pub const fn new(target_faction: u16, actor_faction: u16, max_cost_ap: u16) -> Self {
        Self {
            target_faction,
            actor_faction,
            max_cost_ap: Some(max_cost_ap),
            war_scope_version: None,
        }
    }

    pub const fn with_scope(mut self, war_scope_version: u64) -> Self {
        self.war_scope_version = Some(war_scope_version);
        self
    }
}

/// 一括塗り等の条件付き操作制約（目標層上限・重ね塗り限定）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintCondition {
    pub expected_owner: Option<u16>,
    pub disable_alliance_support: bool,
    /// 目標層上限（0 は無指定、1..=255 は自領土が既にこの層以上なら無変更でスキップ）
    pub target_layers: u8,
    /// true の場合、自勢力マスへの重ね塗り (Reinforce) のみ許可し、奪取・獲得に化けないようにする
    pub reinforce_only: bool,
    /// 21バイトの一括重ね塗りのみ。見積もり時の開始層を下回ったら拒否する。
    pub start_layers: Option<u8>,
    /// 開戦確認なしの一括操作で許容する割引・端数精算後のAP
    pub max_cost_ap: Option<u16>,
}

/// クライアントからのセル操作リクエスト
/// - 基本8バイト: [opcode:u8, x:u16 LE, y:u16 LE, mode:u8, color_id:u8, confirm_war:u8]
/// - confirm_war=0: 省略(旧形式) / 期待所属(u16 LE) / 期待所属 + 条件([target_layers:u8, flags:u8])
/// - confirm_war=1: 相手・自勢力ID・承認AP上限(u16 LE×3) [+ 条件([target_layers:u8, flags:u8])]
#[derive(Clone, Copy, Debug)]
pub struct ClientActionMsg {
    pub x: u16,
    pub y: u16,
    pub mode: ActionMode,
    pub color_id: u8,
    /// 開戦確認の承認条件。旧形式（相手・自勢力ID・承認AP上限の欠落）は安全に拒否する。
    pub confirm_war: Option<WarConfirm>,
    /// 送信時の期待所属勢力ID。旧形式（未送信）は None。
    pub expected_faction_id: Option<u16>,
    /// 条件付き操作制約（目標層・重ね塗り限定）。未送信は None。
    pub condition: Option<PaintCondition>,
}

fn decode_paint_condition(target_layers: u8, flags: u8) -> Option<PaintCondition> {
    if (flags & !0x81) != 0 {
        return None;
    }
    Some(PaintCondition {
        expected_owner: None,
        disable_alliance_support: flags & 0x80 != 0,
        target_layers,
        max_cost_ap: None,
        start_layers: None,
        reinforce_only: (flags & 1) != 0,
    })
}

fn decode_action_tail(
    data: &[u8],
    base: usize,
) -> Option<(Option<WarConfirm>, Option<u16>, Option<PaintCondition>)> {
    match (data[7], &data[base..]) {
        (0, []) => Some((None, None, None)),
        (0, [a_lo, a_hi]) => Some((None, Some(u16::from_le_bytes([*a_lo, *a_hi])), None)),
        (0, [a_lo, a_hi, target_layers, flags]) => {
            let cond = decode_paint_condition(*target_layers, *flags)?;
            Some((None, Some(u16::from_le_bytes([*a_lo, *a_hi])), Some(cond)))
        }
        // 期待所属・条件の後ろにAP上限を追加できる（単発・一括共通）。
        (0, [a_lo, a_hi, layers, flags, lo, hi]) => {
            let mut cond = decode_paint_condition(*layers, *flags)?;
            cond.max_cost_ap = Some(u16::from_le_bytes([*lo, *hi]));
            Some((None, Some(u16::from_le_bytes([*a_lo, *a_hi])), Some(cond)))
        }
        (1, []) | (1, [_, _]) => Some((
            Some(WarConfirm {
                target_faction: 0,
                actor_faction: 0,
                max_cost_ap: None,
                war_scope_version: None,
            }),
            None,
            None,
        )),
        (1, [t_lo, t_hi, a_lo, a_hi]) => {
            let actor_faction = u16::from_le_bytes([*a_lo, *a_hi]);
            Some((
                Some(WarConfirm {
                    target_faction: u16::from_le_bytes([*t_lo, *t_hi]),
                    actor_faction,
                    max_cost_ap: None,
                    war_scope_version: None,
                }),
                Some(actor_faction),
                None,
            ))
        }
        (1, [t_lo, t_hi, a_lo, a_hi, c_lo, c_hi]) => {
            let actor_faction = u16::from_le_bytes([*a_lo, *a_hi]);
            Some((
                Some(WarConfirm::new(
                    u16::from_le_bytes([*t_lo, *t_hi]),
                    actor_faction,
                    u16::from_le_bytes([*c_lo, *c_hi]),
                )),
                Some(actor_faction),
                None,
            ))
        }
        (1, [t_lo, t_hi, a_lo, a_hi, c_lo, c_hi, target_layers, flags]) => {
            let actor_faction = u16::from_le_bytes([*a_lo, *a_hi]);
            let cond = decode_paint_condition(*target_layers, *flags)?;
            Some((
                Some(WarConfirm::new(
                    u16::from_le_bytes([*t_lo, *t_hi]),
                    actor_faction,
                    u16::from_le_bytes([*c_lo, *c_hi]),
                )),
                Some(actor_faction),
                Some(cond),
            ))
        }
        (
            1,
            [t_lo, t_hi, a_lo, a_hi, c_lo, c_hi, target_layers, flags, v0, v1, v2, v3, v4, v5, v6, v7],
        ) => {
            let actor_faction = u16::from_le_bytes([*a_lo, *a_hi]);
            let cond = decode_paint_condition(*target_layers, *flags)?;
            let scope_version = u64::from_le_bytes([*v0, *v1, *v2, *v3, *v4, *v5, *v6, *v7]);
            Some((
                Some(
                    WarConfirm::new(
                        u16::from_le_bytes([*t_lo, *t_hi]),
                        actor_faction,
                        u16::from_le_bytes([*c_lo, *c_hi]),
                    )
                    .with_scope(scope_version),
                ),
                Some(actor_faction),
                Some(cond),
            ))
        }
        _ => None,
    }
}

impl ClientActionMsg {
    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() < 8 || data[0] != OP_CLIENT_ACTION {
            return None;
        }
        let x = u16::from_le_bytes([data[1], data[2]]);
        let y = u16::from_le_bytes([data[3], data[4]]);
        let mode = ActionMode::from_u8(data[5])?;
        let color_id = data[6];
        let (confirm_war, expected_faction_id, condition) = decode_action_tail(data, 8)?;
        Some(Self {
            x,
            y,
            mode,
            color_id,
            confirm_war,
            expected_faction_id,
            condition,
        })
    }
}

/// クライアントからの複数選択バッチセル操作リクエスト
/// [opcode:u8, x:u16 LE, y:u16 LE, mode:u8, color_id:u8, confirm_war:u8, batch_id:u32 LE, ...]
#[derive(Clone, Copy, Debug)]
pub struct ClientBatchActionMsg {
    pub action: ClientActionMsg,
    pub batch_id: u32,
}

impl ClientBatchActionMsg {
    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() < 12 || data[0] != OP_CLIENT_BATCH_ACTION {
            return None;
        }
        let x = u16::from_le_bytes([data[1], data[2]]);
        let y = u16::from_le_bytes([data[3], data[4]]);
        let mode = ActionMode::from_u8(data[5])?;
        let color_id = data[6];
        // 非開戦の領有者付き20バイト形式に開始層を追加した場合だけ複数層を許可する。
        let (data, start_layers) = if data[7] == 0 && data.len() == 21 {
            (&data[..20], Some(data[20]))
        } else {
            (data, None)
        };
        // AP上限・条件付きの旧形式に領有者ID（および開戦対象集合の版）を付加した場合に取り出す。
        let (frame, owner, batch_scope) = match (data[7], data.len()) {
            (0, 20) | (1, 22) => {
                let (frame, tail) = data.split_at(data.len() - 2);
                let id = u16::from_le_bytes([tail[0], tail[1]]);
                if id == 0 { return None; }
                (frame, Some(id), None)
            }
            (1, 30) => {
                let (rest, scope_bytes) = data.split_at(data.len() - 8);
                let (frame, tail) = rest.split_at(rest.len() - 2);
                let id = u16::from_le_bytes([tail[0], tail[1]]);
                if id == 0 { return None; }
                let scope = u64::from_le_bytes(scope_bytes.try_into().ok()?);
                (frame, Some(id), Some(scope))
            }
            _ => (data, None, None),
        };
        let (mut confirm_war, expected_faction_id, mut condition) = decode_action_tail(frame, 12)?;
        if let Some(id) = owner {
            condition.as_mut()?.expected_owner = Some(id);
        }
        if let Some(start) = start_layers {
            let cond = condition.as_mut()?;
            if !matches!(mode, ActionMode::Paint | ActionMode::PaintColored)
                || expected_faction_id? == 0 || cond.expected_owner.is_none()
                || cond.max_cost_ap.is_none() || !cond.reinforce_only
                || start == 0 || start >= cond.target_layers
            {
                return None;
            }
            cond.start_layers = Some(start);
        }
        if let Some(scope) = batch_scope {
            if let Some(wc) = confirm_war.as_mut() {
                wc.war_scope_version = Some(scope);
            }
        }
        let batch_id = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
        if batch_id == 0 {
            return None;
        }
        Some(Self {
            action: ClientActionMsg {
                x,
                y,
                mode,
                color_id,
                confirm_war,
                expected_faction_id,
                condition,
            },
            batch_id,
        })
    }
}

/// クライアントからの複数選択バッチ終了通知 (5バイト固定)
/// [opcode:u8, batch_id:u32 LE]
#[derive(Clone, Copy, Debug)]
pub struct ClientBatchEndMsg {
    pub batch_id: u32,
}

impl ClientBatchEndMsg {
    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() != 5 || data[0] != OP_CLIENT_BATCH_END {
            return None;
        }
        let batch_id = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
        if batch_id == 0 {
            return None;
        }
        Some(Self { batch_id })
    }
}

/// セル差分バッチをバイナリフレームへエンコード
/// [0x81, board_version:u64 LE, count:u32 LE, (x:u16 LE, y:u16 LE, cell:8B) * count]
pub fn encode_cell_diff_batch(board_version: u64, updates: &[(u16, u16, Cell)]) -> Vec<u8> {
    // ヘッダ13バイト（opcode:1 + board_version:8 + count:4）＋各セル差分12バイト
    let mut buf = Vec::with_capacity(13 + updates.len() * 12);
    buf.push(OP_SERVER_CELL_DIFF);
    buf.extend_from_slice(&board_version.to_le_bytes());
    buf.extend_from_slice(&(updates.len() as u32).to_le_bytes());
    for &(x, y, cell) in updates {
        buf.extend_from_slice(&x.to_le_bytes());
        buf.extend_from_slice(&y.to_le_bytes());
        buf.extend_from_slice(&cell.to_le_bytes());
    }
    buf
}

/// 開発度差分バッチをバイナリフレームへエンコード
/// [0x87, dev_version:u64 LE, count:u32 LE, (x:u16 LE, y:u16 LE, dev:u8) * count]
pub fn encode_dev_diff_batch(dev_version: u64, updates: &[(u16, u16, u8)]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(13 + updates.len() * 5);
    buf.push(OP_SERVER_DEV_DIFF);
    buf.extend_from_slice(&dev_version.to_le_bytes());
    buf.extend_from_slice(&(updates.len() as u32).to_le_bytes());
    for &(x, y, dev) in updates {
        buf.extend_from_slice(&x.to_le_bytes());
        buf.extend_from_slice(&y.to_le_bytes());
        buf.push(dev);
    }
    buf
}

/// 単一アクション結果をエンコード
/// [0x82, status:u8, ap:u32 LE, target_faction:u16 LE, cost_ap:u16 LE, msg_len:u16 LE, msg_utf8...]
pub fn encode_action_result(
    status: u8,
    ap: u32,
    target_faction: u16,
    cost_ap: u16,
    message: &str,
) -> Vec<u8> {
    // 65,535バイト上限切り詰め時に UTF-8 文字境界を破壊しないよう調整
    let mut cut = message.len().min(u16::MAX as usize);
    while cut > 0 && !message.is_char_boundary(cut) {
        cut -= 1;
    }
    let len = cut as u16;
    let msg_bytes = &message.as_bytes()[..cut];
    // ヘッダ12バイト（opcode:1 + status:1 + ap:4 + target_faction:2 + cost_ap:2 + msg_len:2）
    let mut buf = Vec::with_capacity(12 + cut);
    buf.push(OP_SERVER_ACTION_RESULT);
    buf.push(status);
    buf.extend_from_slice(&ap.to_le_bytes());
    buf.extend_from_slice(&target_faction.to_le_bytes());
    buf.extend_from_slice(&cost_ap.to_le_bytes());
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(msg_bytes);
    buf
}

/// 単一アクション結果（AP確定版付き）をエンコード
/// 旧クライアント互換のため既存の [0x82, ..., msg_utf8...] の末尾に ap_version:u64 LE を付加する
pub fn encode_action_result_with_ap_version(
    status: u8,
    ap: u32,
    target_faction: u16,
    cost_ap: u16,
    message: &str,
    ap_version: u64,
) -> Vec<u8> {
    let mut buf = encode_action_result(status, ap, target_faction, cost_ap, message);
    buf.extend_from_slice(&ap_version.to_le_bytes());
    buf
}

/// 単一アクション結果（AP確定版・盤面確定情報付き）をエンコード
/// 旧クライアント互換のため末尾に ap_version:u64 LE + board_version:u64 LE + applied_owner:u16 LE + applied_layers:u8 を付加する
#[allow(clippy::too_many_arguments)]
pub fn encode_action_result_with_confirmation(
    status: u8,
    ap: u32,
    target_faction: u16,
    cost_ap: u16,
    message: &str,
    ap_version: u64,
    board_version: u64,
    applied_owner: u16,
    applied_layers: u8,
) -> Vec<u8> {
    let mut buf = encode_action_result_with_ap_version(
        status,
        ap,
        target_faction,
        cost_ap,
        message,
        ap_version,
    );
    buf.extend_from_slice(&board_version.to_le_bytes());
    buf.extend_from_slice(&applied_owner.to_le_bytes());
    buf.push(applied_layers);
    buf
}

/// 単一アクション結果フレーム末尾に付加された AP確定版を読み取る（旧形式は None）
pub fn decode_action_result_ap_version(reply: &[u8]) -> Option<u64> {
    if reply.len() < 12 || reply[0] != OP_SERVER_ACTION_RESULT {
        return None;
    }
    let msg_len = u16::from_le_bytes([reply[10], reply[11]]) as usize;
    let ver_offset = 12usize.checked_add(msg_len)?;
    let extra = reply.len().checked_sub(ver_offset)?;
    if extra != 8 && extra != 19 {
        return None;
    }
    let bytes: [u8; 8] = reply[ver_offset..ver_offset + 8].try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

/// ティック / フェーズ同期通知をエンコード
/// [0x86, phase:u8, tick_num:u32 LE, ap:u32 LE, next_tick_unix:i64 LE, season_id:i64 LE]
pub fn encode_tick_sync(
    phase: u8,
    tick_num: u32,
    ap: u32,
    next_tick_unix: i64,
    season_id: i64,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(26);
    buf.push(OP_SERVER_TICK_SYNC);
    buf.push(phase);
    buf.extend_from_slice(&tick_num.to_le_bytes());
    buf.extend_from_slice(&ap.to_le_bytes());
    buf.extend_from_slice(&next_tick_unix.to_le_bytes());
    buf.extend_from_slice(&season_id.to_le_bytes());
    buf
}

/// 外交・勢力イベント等の JSON ペイロードをバイナリフレームへエンコード
pub fn encode_event_json(json_str: &str) -> Vec<u8> {
    let bytes = json_str.as_bytes();
    let mut buf = Vec::with_capacity(1 + bytes.len());
    buf.push(OP_SERVER_EVENT_JSON);
    buf.extend_from_slice(bytes);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_wire_ap_clamps_without_colliding_with_sentinel() {
        assert_eq!(encode_wire_ap(-5), 0);
        assert_eq!(encode_wire_ap(0), 0);
        assert_eq!(encode_wire_ap(123), 123);
        assert_eq!(encode_wire_ap(99_990), 99_990);
        assert_eq!(encode_wire_ap(AP_UNCHANGED as i64), AP_UNCHANGED - 1);
        assert_ne!(encode_wire_ap(i64::MAX), AP_UNCHANGED);
    }

    #[test]
    fn client_action_msg_decode_validates_format_and_modes() {
        for (mode_byte, expected) in [
            (0u8, ActionMode::Paint),
            (1u8, ActionMode::Recolor),
            (2u8, ActionMode::PaintColored),
            (3u8, ActionMode::Develop),
        ] {
            let x = 0x1234u16.to_le_bytes();
            let y = 0xABCDu16.to_le_bytes();
            let frame = [OP_CLIENT_ACTION, x[0], x[1], y[0], y[1], mode_byte, 42, 1];
            let decoded = ClientActionMsg::decode(&frame).expect("valid 8-byte frame");
            assert_eq!(decoded.x, 0x1234);
            assert_eq!(decoded.y, 0xABCD);
            assert_eq!(decoded.mode, expected);
            assert_eq!(decoded.color_id, 42);
            assert_eq!(
                decoded.confirm_war,
                Some(WarConfirm {
                    target_faction: 0,
                    actor_faction: 0,
                    max_cost_ap: None,
                    war_scope_version: None,
                })
            );
            let legacy_target_only = [frame.as_slice(), &[1, 2]].concat();
            assert_eq!(
                ClientActionMsg::decode(&legacy_target_only).unwrap().confirm_war,
                Some(WarConfirm {
                    target_faction: 0,
                    actor_faction: 0,
                    max_cost_ap: None,
                    war_scope_version: None,
                })
            );
            let legacy_without_cost = [frame.as_slice(), &[1, 2, 3, 0]].concat();
            assert_eq!(
                ClientActionMsg::decode(&legacy_without_cost).unwrap().confirm_war,
                Some(WarConfirm {
                    target_faction: 513,
                    actor_faction: 3,
                    max_cost_ap: None,
                    war_scope_version: None,
                })
            );
            let extended = [frame.as_slice(), &[1, 2, 3, 0, 12, 0]].concat();
            assert_eq!(
                ClientActionMsg::decode(&extended).unwrap().confirm_war,
                Some(WarConfirm::new(513, 3, 12))
            );
        }

        // confirm_war = 0、長さ不正・opcode 不正・mode 不正は None または false
        let frame_no_war = [OP_CLIENT_ACTION, 1, 0, 2, 0, 0, 7, 0];
        let decoded_no_war = ClientActionMsg::decode(&frame_no_war).unwrap();
        assert_eq!(decoded_no_war.confirm_war, None);
        assert_eq!(decoded_no_war.expected_faction_id, None);
        let frame_no_war_with_actor = [OP_CLIENT_ACTION, 1, 0, 2, 0, 1, 7, 0, 42, 0];
        let decoded_with_actor = ClientActionMsg::decode(&frame_no_war_with_actor).unwrap();
        assert_eq!(decoded_with_actor.confirm_war, None);
        assert_eq!(decoded_with_actor.expected_faction_id, Some(42));

        assert!(ClientActionMsg::decode(&[OP_CLIENT_ACTION, 0, 0, 0, 0, 0, 0]).is_none());
        assert!(ClientActionMsg::decode(&[OP_CLIENT_ACTION, 0, 0, 0, 0, 0, 0, 0, 0]).is_none());
        assert!(ClientActionMsg::decode(&[OP_CLIENT_PING, 0, 0, 0, 0, 0, 0, 0]).is_none());
        assert!(ClientActionMsg::decode(&[OP_CLIENT_ACTION, 0, 0, 0, 0, 4, 0, 0]).is_none());
    }

    #[test]
    fn client_batch_msgs_decode_validates_format_mode_and_nonzero_batch_id() {
        let x = 321u16.to_le_bytes();
        let y = 654u16.to_le_bytes();
        let bid = 0x01020304u32.to_le_bytes();
        let frame = [
            OP_CLIENT_BATCH_ACTION,
            x[0],
            x[1],
            y[0],
            y[1],
            2,
            19,
            1,
            bid[0],
            bid[1],
            bid[2],
            bid[3],
        ];
        let decoded = ClientBatchActionMsg::decode(&frame).expect("valid 12-byte batch frame");
        assert_eq!(decoded.action.x, 321);
        assert_eq!(decoded.action.y, 654);
        assert_eq!(decoded.action.mode, ActionMode::PaintColored);
        assert_eq!(decoded.action.color_id, 19);
        assert_eq!(
            decoded.action.confirm_war,
            Some(WarConfirm {
                target_faction: 0,
                actor_faction: 0,
                max_cost_ap: None,
                war_scope_version: None,
            })
        );
        let legacy_target_only = [frame.as_slice(), &[2, 1]].concat();
        assert_eq!(
            ClientBatchActionMsg::decode(&legacy_target_only)
                .unwrap()
                .action
                .confirm_war,
            Some(WarConfirm {
                target_faction: 0,
                actor_faction: 0,
                max_cost_ap: None,
                war_scope_version: None,
            })
        );
        let legacy_without_cost = [frame.as_slice(), &[2, 1, 5, 0]].concat();
        assert_eq!(
            ClientBatchActionMsg::decode(&legacy_without_cost)
                .unwrap()
                .action
                .confirm_war,
            Some(WarConfirm {
                target_faction: 258,
                actor_faction: 5,
                max_cost_ap: None,
                war_scope_version: None,
            })
        );
        let extended = [frame.as_slice(), &[2, 1, 5, 0, 9, 0]].concat();
        let decoded_ext = ClientBatchActionMsg::decode(&extended).unwrap();
        assert_eq!(
            decoded_ext.action.confirm_war,
            Some(WarConfirm::new(258, 5, 9))
        );
        assert_eq!(decoded_ext.action.expected_faction_id, Some(5));
        let normal_batch_with_actor = [
            OP_CLIENT_BATCH_ACTION,
            x[0],
            x[1],
            y[0],
            y[1],
            0,
            19,
            0,
            bid[0],
            bid[1],
            bid[2],
            bid[3],
            77,
            0,
        ];
        let decoded_normal_batch = ClientBatchActionMsg::decode(&normal_batch_with_actor).unwrap();
        assert_eq!(decoded_normal_batch.action.confirm_war, None);
        assert_eq!(decoded_normal_batch.action.expected_faction_id, Some(77));
        assert_eq!(decoded_normal_batch.action.condition, None);

        let batch_with_cond = [normal_batch_with_actor.as_slice(), &[5, 1]].concat();
        let decoded_cond = ClientBatchActionMsg::decode(&batch_with_cond).unwrap();
        assert_eq!(
            decoded_cond.action.condition,
            Some(PaintCondition {
                expected_owner: None,
                disable_alliance_support: false,
                target_layers: 5,
                start_layers: None,
                reinforce_only: true,
                max_cost_ap: None,
            })
        );
        let guarded = [normal_batch_with_actor.as_slice(), &[1, 0, 10, 0, 3, 0]].concat();
        let cond = ClientBatchActionMsg::decode(&guarded).unwrap().action.condition.unwrap();
        assert_eq!((cond.max_cost_ap, cond.expected_owner), (Some(10), Some(3)));
        let mut multi = [normal_batch_with_actor.as_slice(), &[255, 0x81, 10, 0, 3, 0, 254]].concat();
        for mode in [ActionMode::Paint, ActionMode::PaintColored] {
            multi[5] = mode as u8;
            let cond = ClientBatchActionMsg::decode(&multi).unwrap().action.condition.unwrap();
            assert_eq!((cond.start_layers, cond.target_layers), (Some(254), 255));
            assert!(cond.disable_alliance_support && cond.reinforce_only);
        }
        for (index, value) in [(5, 1), (5, 3), (7, 1), (12, 0), (14, 254), (15, 0), (18, 0), (20, 0), (20, 255)] {
            let mut bad = multi.clone();
            bad[index] = value;
            assert!(ClientBatchActionMsg::decode(&bad).is_none(), "{index}={value}");
        }
        multi.push(0);
        assert!(ClientBatchActionMsg::decode(&multi).is_none());
        let off = [normal_batch_with_actor.as_slice(), &[5, 0x81]].concat();
        let condition = ClientBatchActionMsg::decode(&off).unwrap().action.condition.unwrap();
        assert!(condition.disable_alliance_support && condition.reinforce_only);
        // 未知の条件フラグビットは不正フレームとして拒否する
        let bad_cond = [normal_batch_with_actor.as_slice(), &[5, 2]].concat();
        assert!(ClientBatchActionMsg::decode(&bad_cond).is_none());
        assert_eq!(decoded.batch_id, 0x01020304);

        // batch_id=0、長さ不正、mode不正は None
        assert!(ClientBatchActionMsg::decode(&[
            OP_CLIENT_BATCH_ACTION,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        ])
        .is_none());
        assert!(ClientBatchActionMsg::decode(&[OP_CLIENT_BATCH_ACTION, 0, 0, 0, 0, 0, 0, 0]).is_none());
        assert!(ClientBatchActionMsg::decode(&[
            OP_CLIENT_BATCH_ACTION,
            0, 0, 0, 0, 9, 0, 0, 1, 0, 0, 0
        ])
        .is_none());

        let end_frame = [OP_CLIENT_BATCH_END, bid[0], bid[1], bid[2], bid[3]];
        let decoded_end = ClientBatchEndMsg::decode(&end_frame).expect("valid 5-byte end frame");
        assert_eq!(decoded_end.batch_id, 0x01020304);
        assert!(ClientBatchEndMsg::decode(&[OP_CLIENT_BATCH_END, 0, 0, 0, 0]).is_none());
        assert!(ClientBatchEndMsg::decode(&[OP_CLIENT_BATCH_END, 1, 0, 0]).is_none());
    }

    #[test]
    fn encode_cell_diff_batch_tick_sync_and_event_json_follow_binary_layout() {
        let empty = encode_cell_diff_batch(99, &[]);
        assert_eq!(empty.len(), 13);
        assert_eq!(empty[0], OP_SERVER_CELL_DIFF);
        assert_eq!(u64::from_le_bytes(empty[1..9].try_into().unwrap()), 99);
        assert_eq!(u32::from_le_bytes(empty[9..13].try_into().unwrap()), 0);

        let mut cell = Cell {
            terrain: 1,
            color_id: 17,
            layers: 3,
            flags: 0,
            faction_id: 42,
            old_core_faction: 5,
        };
        cell.set_core(true);
        cell.set_old_core_ttl(7);
        let batch = encode_cell_diff_batch(123456, &[(10, 20, cell)]);
        assert_eq!(batch.len(), 13 + 12);
        assert_eq!(batch[0], OP_SERVER_CELL_DIFF);
        assert_eq!(u64::from_le_bytes(batch[1..9].try_into().unwrap()), 123456);
        assert_eq!(u32::from_le_bytes(batch[9..13].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(batch[13..15].try_into().unwrap()), 10);
        assert_eq!(u16::from_le_bytes(batch[15..17].try_into().unwrap()), 20);
        assert_eq!(&batch[17..25], &cell.to_le_bytes());

        let tick = encode_tick_sync(1, 100_000, 95_000, 1_700_000_000, 3);
        assert_eq!(tick.len(), 26);
        assert_eq!(tick[0], OP_SERVER_TICK_SYNC);
        assert_eq!(tick[1], 1);
        assert_eq!(u32::from_le_bytes(tick[2..6].try_into().unwrap()), 100_000);
        assert_eq!(u32::from_le_bytes(tick[6..10].try_into().unwrap()), 95_000);
        assert_eq!(i64::from_le_bytes(tick[10..18].try_into().unwrap()), 1_700_000_000);
        assert_eq!(i64::from_le_bytes(tick[18..26].try_into().unwrap()), 3);

        let ev = encode_event_json(r#"{"type":"ok"}"#);
        assert_eq!(ev[0], OP_SERVER_EVENT_JSON);
        assert_eq!(&ev[1..], br#"{"type":"ok"}"#);
    }

    #[test]
    fn encode_action_result_truncates_safely_on_utf8_char_boundary() {
        let short = encode_action_result(STATUS_WAR_CONFIRM, 75_000, 12, 6, "開戦確認");
        assert_eq!(short[0], OP_SERVER_ACTION_RESULT);
        assert_eq!(short[1], STATUS_WAR_CONFIRM);
        assert_eq!(u32::from_le_bytes(short[2..6].try_into().unwrap()), 75_000);
        assert_eq!(u16::from_le_bytes(short[6..8].try_into().unwrap()), 12);
        assert_eq!(u16::from_le_bytes(short[8..10].try_into().unwrap()), 6);
        let short_len = u16::from_le_bytes(short[10..12].try_into().unwrap()) as usize;
        assert_eq!(std::str::from_utf8(&short[12..12 + short_len]).unwrap(), "開戦確認");

        // 3バイト文字「あ」のみで 65,535 をちょうど超えない最大境界と、先頭1バイトずらし時の境界切り詰めを確認
        let over_3 = "あ".repeat(22_000); // 66,000 bytes (先頭が常に3の倍数)
        let encoded = encode_action_result(STATUS_ERROR, 10, 0, 0, &over_3);
        let msg_len = u16::from_le_bytes(encoded[10..12].try_into().unwrap()) as usize;
        assert!(msg_len <= u16::MAX as usize);
        assert!(std::str::from_utf8(&encoded[12..12 + msg_len]).is_ok());

        let shifted = format!("a{}", "あ".repeat(22_000)); // 65,535 位置がマルチバイト途中になる配置
        let encoded_shifted = encode_action_result(STATUS_ERROR, 10, 0, 0, &shifted);
        let shifted_len = u16::from_le_bytes(encoded_shifted[10..12].try_into().unwrap()) as usize;
        assert_eq!(shifted_len, 65_533);
        assert!(std::str::from_utf8(&encoded_shifted[12..12 + shifted_len]).is_ok());
    }

    #[test]
    fn decode_single_non_war_max_cost_and_war_scope_frames() {
        // 課題3: 単発非開戦 (confirm_war=0) の 14バイトフレームに AP 上限を保持できる
        let mut single_non_war = vec![OP_CLIENT_ACTION, 10, 0, 20, 0, 0, 3, 0];
        single_non_war.extend_from_slice(&5u16.to_le_bytes()); // expected_actor
        single_non_war.extend_from_slice(&[0u8, 0u8]); // target_layers, flags
        single_non_war.extend_from_slice(&1u16.to_le_bytes()); // max_cost_ap
        assert_eq!(single_non_war.len(), 14);
        let decoded = ClientActionMsg::decode(&single_non_war).unwrap();
        assert!(decoded.confirm_war.is_none());
        assert_eq!(decoded.expected_faction_id, Some(5));
        assert_eq!(decoded.condition.unwrap().max_cost_ap, Some(1));

        // 課題2: 単発開戦確認 (24B) と一括開戦確認 (30B) に war_scope_version を保持できる
        let scope = crate::db::wars::compute_war_scope_version(&[2, 4], &[3]);
        let mut single_war = vec![OP_CLIENT_ACTION, 10, 0, 20, 0, 0, 3, 1];
        single_war.extend_from_slice(&2u16.to_le_bytes()); // target
        single_war.extend_from_slice(&1u16.to_le_bytes()); // actor
        single_war.extend_from_slice(&7u16.to_le_bytes()); // max_cost_ap
        single_war.extend_from_slice(&[0u8, 0u8]); // target_layers, flags
        single_war.extend_from_slice(&scope.to_le_bytes());
        assert_eq!(single_war.len(), 24);
        let decoded_war = ClientActionMsg::decode(&single_war).unwrap();
        let wc = decoded_war.confirm_war.unwrap();
        assert_eq!(wc.target_faction, 2);
        assert_eq!(wc.actor_faction, 1);
        assert_eq!(wc.max_cost_ap, Some(7));
        assert_eq!(wc.war_scope_version, Some(scope));

        let mut batch_war = vec![OP_CLIENT_BATCH_ACTION, 10, 0, 20, 0, 0, 3, 1];
        batch_war.extend_from_slice(&99u32.to_le_bytes()); // batch_id
        batch_war.extend_from_slice(&2u16.to_le_bytes()); // target
        batch_war.extend_from_slice(&1u16.to_le_bytes()); // actor
        batch_war.extend_from_slice(&7u16.to_le_bytes()); // max_cost_ap
        batch_war.extend_from_slice(&[0u8, 0u8]); // target_layers, flags
        batch_war.extend_from_slice(&2u16.to_le_bytes()); // expected_owner
        batch_war.extend_from_slice(&scope.to_le_bytes());
        assert_eq!(batch_war.len(), 30);
        let decoded_batch = ClientBatchActionMsg::decode(&batch_war).unwrap();
        assert_eq!(decoded_batch.batch_id, 99);
        assert_eq!(decoded_batch.action.condition.unwrap().expected_owner, Some(2));
        assert_eq!(decoded_batch.action.confirm_war.unwrap().war_scope_version, Some(scope));
    }

    #[test]
    fn encode_dev_diff_batch_encodes_header_and_entries() {
        let frame = encode_dev_diff_batch(0x0102_0304_0506_0708, &[(10, 20, 42), (300, 400, 0)]);
        assert_eq!(frame.len(), 13 + 2 * 5);
        assert_eq!(frame[0], OP_SERVER_DEV_DIFF);
        assert_eq!(u64::from_le_bytes(frame[1..9].try_into().unwrap()), 0x0102_0304_0506_0708);
        assert_eq!(u32::from_le_bytes(frame[9..13].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(frame[13..15].try_into().unwrap()), 10);
        assert_eq!(u16::from_le_bytes(frame[15..17].try_into().unwrap()), 20);
        assert_eq!(frame[17], 42);
        assert_eq!(u16::from_le_bytes(frame[18..20].try_into().unwrap()), 300);
        assert_eq!(u16::from_le_bytes(frame[20..22].try_into().unwrap()), 400);
        assert_eq!(frame[22], 0);
    }
}
