# Threat model: 勢力図
<!-- threat-model-format: 1 -->

運用責任者の確認前の草案。`(assumed)` は公開環境の想定と保護の優先順位を示す。現行の本番設定を確認した記録ではない。

## System

ブラウザの Preact クライアントが HTTP と WebSocket で Rust サーバーと通信する。サーバーは盤面と権限を管理し、SQLite にゲーム状態を保存する。公開時は [ビルド・配信ガイドの本番公開時の必須前提](deployment.md#本番公開時の必須前提) に従い、TLS を終端するプロキシを経由し、管理者の接続元を制限する構成を想定する (assumed)。

## Principals

- P1 未ログインの閲覧者は公開情報を参照する。ブラウザからの入力は利用者が変更できる。
- P2 プレイヤーは自分のゲーム操作を選ぶ。所属、役職、残り AP はサーバーが決める。
- P3 勢力主・副主は所属勢力の管理権限を持つ。サイトの管理権限は別に扱う。
- P4 サイト管理者はゲーム設定、マップ再生成、監査ログ、バックアップ作成を扱う。
- P5 運用担当者は配信構成、秘密情報、保存先、復旧作業を管理する。

## Assets

- A1 アカウント、認証情報、非公開の申請・外交・管理記録
- A2 シーズン、所属、AP、盤面、外交状態の整合性
- A3 SQLite DB、バックアップ、監査用の書き出しと復旧可能性

## Wanted

- W1 現在の所属・役職に応じて閲覧範囲が切り替わること。S1、S3 (assumed)
- W2 ゲーム操作と AP 消費の結果が一致すること。S2 (assumed)
- W3 保存したゲーム状態を復旧でき、保管データが公開配信から分離されること。S3 (assumed)

## Not wanted

所有者が指定した除外項目はない。

## Validation

変更時は、対象の役職と操作、変更前後の期待結果、対応する回帰テストを記録する。テストには架空のユーザーと一時 DB を使う。実行手順は [README](../README.md#テスト実行)、実環境での確認項目は[運用手順](security-operations.md)を参照する。

| 状態の変化 | 期待結果 | 回帰テスト |
| --- | --- | --- |
| 加入前 → 加入 → 脱退・追放 | 勢力詳細は所属中だけ閲覧可能。勢力主は引き続き閲覧可能 | [join_leave_and_kick_record_faction_player_logs](../server/src/api/tests/logs/player_logs_and_filters.rs) |
| 一般 → 副主 → 一般 | 昇格中の管理権限は降格時に解除され、勢力方針の一般権限に戻る | [demoting_vice_leader_does_not_leave_residual_permissions](../server/src/api/tests/factions/membership_and_roles.rs) |
| 副主 → 降格 → 脱退 | 管理権限者限定の申請拒否ログは実行者本人にも非公開になる | [reject_log_hidden_after_manager_demotion_and_leave](../server/src/api/tests/logs/player_logs_and_filters.rs) |
| アカウント削除 | 削除済みユーザーへ非公開ログを返さない | [get_player_logs_treats_deleted_cached_user_as_anonymous](../server/src/api/tests/logs/events_rankings_and_visibility.rs) |
| 期限切れ | 期限切れのセッションは無効になる | [expired_sessions_are_rejected_and_deleted](../server/src/state/tests/session.rs) |
| プレイヤーの WebSocket 初期化中・待機中にセッションが期限切れ | 初期化中に失効を検知したら認証済みの接続完了を通知しない。認証枠を返し、匿名接続に移る場合は失効を通知する | [初期化中の失効](../server/src/ws/tests/connection.rs)、[待機中の実接続](../server/src/ws/tests/e2e.rs) |
| プレイヤー・管理者がログインを中断 | 照合前は予約した試行枠を返し、照合開始後は結果に応じて失敗回数を確定する | [login_verification_settles_limits_after_request_drop](../server/src/api/tests/auth/register_and_login.rs) |
| レート制限の記録が上限に達した状態で並行更新 | 既存の記録はそのまま更新し、新規の記録は空き枠を確保してから追加する | [rate_limiter_at_capacity_does_not_skip_concurrent_eviction](../server/src/auth/tests.rs) |
| プレイヤーの塗り・色変更の休止中に履歴を定期整理 | 操作枠の補充が終わるまで記録を残す | [periodic_action_cleanup_waits_for_refill_of_each_mode](../server/src/runtime/tasks.rs) |
| 管理者が色変更のペナルティを無効化 → 再有効化 | 休止中の利用者も以前のカウントとペナルティを引き継がない。通常枠の残量は維持する | [個別・一括設定](../server/src/api/tests/admin_config_phase/rules_and_ap_config.rs)、[集計期間](../server/src/auth/tests.rs) |
| 管理者が許可済みオリジンから更新 | `X-Admin-Session-Id` を許可し、送信された値が現在のセッションと異なる場合は更新を拒否する | [CORS 事前確認](../server/src/runtime/tests/router.rs)、[更新時の照合](../server/src/api/tests/admin_ops/login_and_auth.rs) |
| 管理者セッションを使った監視中に期限切れ・失効 | 監視情報を返さず、キャッシュが残っていても認証失敗を一度だけ数える | [metrics_charges_expired_and_revoked_cached_admin_sessions_only_once](../server/src/runtime/tests/router.rs) |
| 管理者の接続元の記録が上限に到達 → 再ログイン | 既存の接続元は時刻だけ更新する。新規追加時は期限切れを先に整理し、同時に追加しても上限を守る | [trusted_admin_ip_refresh_at_capacity_preserves_other_logins](../server/src/api/tests/admin_ops/login_and_auth.rs) |
| プレイヤー・管理者が同じ接続元からログを連続検索 | 検索枠の補充前は最初の 8 回が成功し、9 回目は 429 を返す。検索条件なしの閲覧は引き続き可能 | [一般・管理者の検索制限](../server/src/api/tests/logs/player_logs_and_filters.rs) |
| 登録時の Turnstile 読み込み・検証の失敗 → 再試行 | スクリプトの読み込み失敗後は再取得できる。検証応答が HTTP 200 以外の場合や成功とエラーが混在する場合は登録せず、登録枠を返す | [読み込み](../client/src/shared/turnstile.test.ts)、[模擬応答](../server/src/turnstile.rs)、[登録処理](../server/src/api/tests/auth/register_and_login.rs) |

## Surfaces

### S1 所属・認証・ログ

- paths: `server/src/api/factions/**`, `server/src/api/faction_settings.rs`, `server/src/api/logs.rs`, `server/src/state/session.rs`, `client/src/shared/logExport.ts`
- reached by: P1, P2, P3, P4
- input: 勢力の選択、役職変更、ログの検索条件、書き出し対象
- invariants:
  - I1 勢力詳細は現在の所属に限定する。`server/src/api/factions/members.rs` の `get_faction_detail`。
  - I2 一般向けのログは公開範囲に従う。管理者限定ログを混ぜない。`server/src/api/logs.rs` の `get_player_logs`。
  - I3 CSV の各セルは数式として扱われないように整形する。`client/src/shared/logExport.ts` の `escapeCsvCell`。
- sinks: 勢力の管理操作、閲覧結果、書き出しファイル

### S2 盤面と AP

- paths: `server/src/ws/action/**`, `server/src/board/action.rs`, `server/src/state/auto_paint/**`, `client/src/shared/multiPaint/**`
- reached by: P2, P3
- input: セル座標、塗り方、色、複数選択の範囲
- invariants:
  - I4 サーバーが開催状態と操作可否を判定し、AP が足りない操作で盤面を変更しない。`server/src/ws/action/mod.rs` の `process_cell_action_exec` と [AP 不足時のテスト](../server/src/ws/tests/action_paint/core_and_extinction.rs)。
- sinks: 所持 AP、領土、盤面の差分配信

### S3 管理操作と永続化

- paths: `server/src/api/admin/**`, `server/src/config.rs`, `server/src/state/schedule.rs`, `server/src/db/**`, `server/src/runtime/**`, `deploy/**`
- reached by: P4, P5
- input: 管理操作、ゲーム設定、配信・保存先
- invariants:
  - I5 本番では静的配信ディレクトリ配下の DB・バックアップ配置を起動時に拒否する。`server/src/config.rs` の `validate_static_dir_safety`。
  - I6 バックアップは未保存の盤面を保存してから作成する。`server/src/state/schedule.rs` の `create_db_backup`。通常再起動と別 DB への復旧を [bootstrap_server_resumes_existing_season_preserving_entities_and_board](../server/src/runtime/tests/startup.rs) で検証する。
- sinks: ゲーム状態、管理者向け記録、バックアップ

### S4 認証とセッション

- paths: `server/src/auth/**`, `server/src/api/auth_api.rs`, `server/src/api/admin/auth.rs`, `server/src/api/session_rotation.rs`, `server/src/state/session.rs`, `server/src/db/sessions.rs`, `server/src/ws/connection.rs`, `server/src/ws/connection/sender.rs`, `server/src/runtime/router.rs`, `server/src/runtime/tasks.rs`, `client/src/shared/api.ts`, `client/src/ui/admin/adminSession.ts`
- reached by: P1, P2, P3, P4, P5
- input: 登録・ログイン情報、セッション Cookie、接続元と転送ヘッダ
- invariants:
  - I7 信頼するプロキシの範囲を限定し、本番で転送元を使う場合は前段が上書きするヘッダを明示する。[接続元の判定](../server/src/auth/tests.rs) と [ログイン回数・セッション数の制限](../server/src/api/tests/auth/register_and_login.rs) を検証する。
  - I8 WS の再検証で失効が確定したら認証枠を解放し、匿名で接続を続ける場合は失効を通知する。管理画面は現在の操作への 401 で私的状態を消去する。[WS の失効処理](../server/src/ws/tests/connection.rs) と [管理画面の判定](../client/src/ui/admin/adminSession.test.ts) を検証する。
- sinks: セッション、認証枠、利用者別イベント、管理画面

### S5 Turnstile による登録確認

- paths: `server/src/turnstile.rs`, `server/src/api/auth_api.rs`, `server/src/runtime/startup.rs`, `client/src/shared/turnstile.ts`
- reached by: P1, P5
- input: 登録時の確認トークン、Siteverify 応答、想定ホスト名
- invariants:
  - I9 有効時は外部照会前に登録頻度を制限し、検証失敗・通信障害・設定したホスト名との不一致では登録を許可しない。秘密鍵を公開レスポンスに含めない。[登録 API](../server/src/api/tests/auth/register_and_login.rs) と [模擬 Siteverify サーバー](../server/src/turnstile.rs) で検証する。
  - I10 検証用 HTTP クライアントはリダイレクトを禁止し、接続と要求に期限を設ける。構築できなければ起動を中止する。
- sinks: Siteverify への送信、アカウント作成

### S6 Web Push と通知の遷移先

- paths: `server/src/api/auth_api.rs`, `server/src/push/**`, `client/public/sw.js`
- reached by: P2, P3, P5
- input: 購読 URL、暗号鍵、許可ホスト、DNS 応答、通知内の URL
- invariants:
  - I11 登録時と配信時に HTTPS とホスト許可を確認する。接続時にも DNS 解決先を制限し、リダイレクトを追わない。許可設定から外れただけの購読は送信を止めて保持する。[URL・DNS・購読削除のテスト](../server/src/push/tests.rs) で検証する。
  - I12 通知を開く際は同一オリジンの HTTP(S) に限定し、既存の管理画面タブを通知表示に流用しない。[Service Worker のテスト](../client/src/shared/sw.test.ts) で検証する。
- sinks: 購読 DB、外部配信先、ブラウザの遷移先

### S7 稼働監視

- paths: `server/src/runtime/ops.rs`, `server/src/runtime/router.rs`
- reached by: P1, P4, P5
- input: 監視リクエスト、接続元、監視用 Bearer トークン、管理者セッション
- invariants:
  - I13 `/metrics` は監視トークンまたは管理者認証を要求する。`/readyz` と `/metrics` は接続元ごとに頻度を制限する。
  - I14 バックグラウンド処理が停止したら `/healthz` は 503 を返す。`/readyz` は停止処理中や DB 疎通失敗時も受け入れ不可とする。[監視ルートの認証・状態・回数制限テスト](../server/src/runtime/tests/router.rs) で検証する。
- sinks: 稼働状態、トラフィックの受け入れ判定、集計メトリクス
