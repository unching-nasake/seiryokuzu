use super::{
    build_push_http_client, build_vapid_auth_header, encrypt_web_push_payload,
    ssrf::{is_allowed_push_host, normalize_push_endpoint}, PushDispatchJob, PushSendOutcome,
    StoredPushSubscription, VapidKeys, MAX_PUSH_PAYLOAD_BYTES, MAX_SHUTDOWN_DRAIN_JOBS,
    PUSH_HOST_BACKOFF_DURATION, PUSH_HOST_FAILURE_THRESHOLD, PUSH_HOST_MAX_ENTRIES,
    PUSH_MAX_CONCURRENCY, PUSH_MAX_HOST_CONCURRENCY, PUSH_MAX_HOST_PENDING,
    PUSH_SHUTDOWN_DRAIN_TIMEOUT, PUSH_SPAWN_BUDGET,
};
use chrono::Utc;
use sqlx::{Row, SqlitePool};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch, Semaphore};
use url::Url;

/// Web Push 送信 HTTP レスポンスステータスを「恒久的購読エラー」と「配信先一時障害」へ分類する
pub(super) fn classify_push_http_status(status: reqwest::StatusCode) -> PushSendOutcome {
    if status.is_success() {
        PushSendOutcome::Sent
    } else if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::GONE {
        PushSendOutcome::Gone
    } else if status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status == reqwest::StatusCode::REQUEST_TIMEOUT
    {
        tracing::debug!("Web Push 送信が一時エラーを返しました: {}", status);
        PushSendOutcome::TransientFailure
    } else if status.is_client_error() || status.is_redirection() {
        // リダイレクトは追跡禁止。特定 URL の移転をホスト全体の障害に数えない。
        // RFC 8030 に基づき 404/410 のみ購読自動削除とし、400/401/403（VAPID設定ミスや時刻ズレ等）は削除しない
        tracing::debug!(
            "Web Push 送信がクライアントエラーを返しました (status={})",
            status
        );
        PushSendOutcome::PermanentClientError
    } else {
        tracing::debug!("Web Push 送信がサーバー側エラーを返しました: {}", status);
        PushSendOutcome::TransientFailure
    }
}

const FIRST_RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug)]
pub(super) struct PushAttempt {
    pub(super) outcome: PushSendOutcome,
    pub(super) retry_after: Option<Duration>,
}

impl From<PushSendOutcome> for PushAttempt {
    fn from(outcome: PushSendOutcome) -> Self {
        Self { outcome, retry_after: None }
    }
}

// 受理済みか不明な POST は再送しない。明示的な一時拒否でも長い待機や不正な指定は見送る。
pub(super) fn push_retry_delay(
    status: reqwest::StatusCode,
    retry_after: Option<&reqwest::header::HeaderValue>,
    now: chrono::DateTime<Utc>,
) -> Option<Duration> {
    use reqwest::StatusCode;
    if !matches!(status, StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE) {
        return None;
    }
    let Some(header) = retry_after else {
        return (status != StatusCode::TOO_MANY_REQUESTS).then_some(FIRST_RETRY_DELAY);
    };
    let value = header.to_str().ok()?.trim();
    let delay = if value.bytes().all(|b| b.is_ascii_digit()) {
        Duration::from_secs(value.parse().ok()?)
    } else {
        chrono::DateTime::parse_from_rfc2822(value).ok()?
            .signed_duration_since(now).to_std().unwrap_or_default()
    };
    (delay <= MAX_RETRY_DELAY).then_some(delay.max(FIRST_RETRY_DELAY))
}

/// 再送は最大1回。待ち時間中はタスク数の上限だけを維持し、送信枠は他の配信に譲る。
pub(super) async fn deliver_push<Fut>(
    ttl_secs: u32,
    mut shutdown: Option<watch::Receiver<bool>>,
    mut attempt: impl FnMut(u32, Option<watch::Receiver<bool>>) -> Fut,
) -> Option<PushSendOutcome>
where
    Fut: std::future::Future<Output = Option<PushAttempt>>,
{
    let started = tokio::time::Instant::now();
    let first = attempt(ttl_secs, shutdown.clone()).await?;
    let (Some(delay), Some(rx)) = (first.retry_after, shutdown.as_mut()) else {
        // 終了時の残ジョブ処理には停止監視がない。猶予を初回送信に残す。
        return Some(first.outcome);
    };
    let ttl = Duration::from_secs(u64::from(ttl_secs));
    if started.elapsed() + delay >= ttl {
        return Some(first.outcome);
    }
    tokio::select! {
        biased;
        _ = rx.wait_for(|stop| *stop) => return Some(first.outcome),
        _ = tokio::time::sleep(delay) => {}
    }
    let remaining = ttl.saturating_sub(started.elapsed()).as_secs() as u32;
    if remaining == 0 {
        return Some(first.outcome);
    }
    attempt(remaining, shutdown).await.map(|last| last.outcome)
}

pub(super) fn log_push_send_error(error: &reqwest::Error) {
    // reqwest のエラー表示には購読 URL が含まれるため、固定の分類名だけを記録する。
    let kind = if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else if error.is_builder() {
        "builder"
    } else if error.is_body() {
        "body"
    } else {
        "request"
    };
    tracing::debug!(kind, "Web Push HTTP 送信エラー");
}

/// 単一の Web Push 購読先へ通知を POST 送信する
async fn send_single_push(
    client: &reqwest::Client,
    vapid: &VapidKeys,
    extra_allowed_hosts: &[String],
    sub: &StoredPushSubscription,
    payload_bytes: &[u8],
    ttl_secs: u32,
    urgency: &str,
) -> PushAttempt {
    let Ok(parsed) = normalize_push_endpoint(&sub.endpoint) else {
        return PushSendOutcome::Gone.into();
    };
    if !is_allowed_push_host(parsed.host_str().unwrap_or_default(), extra_allowed_hosts) {
        // 一時的な設定漏れで有効な購読を削除しない。
        return PushSendOutcome::PermanentClientError.into();
    }
    let endpoint = parsed.to_string();
    let encrypted = match encrypt_web_push_payload(payload_bytes, &sub.p256dh, &sub.auth) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("Web Push ペイロード暗号化に失敗しました: {}", e);
            return PushSendOutcome::PermanentClientError.into();
        }
    };
    let auth_header = match build_vapid_auth_header(vapid, &endpoint, Utc::now().timestamp()) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!("VAPID Authorization ヘッダ生成に失敗しました: {}", e);
            return PushSendOutcome::PermanentClientError.into();
        }
    };

    let resp = match client
        .post(&endpoint)
        .header(reqwest::header::AUTHORIZATION, auth_header)
        .header(reqwest::header::CONTENT_ENCODING, "aes128gcm")
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
        .header("TTL", ttl_secs.to_string())
        .header("Urgency", urgency)
        .body(encrypted)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            log_push_send_error(&e);
            return PushAttempt {
                outcome: PushSendOutcome::TransientFailure,
                // 接続成立前の失敗だけ再送する。送信後のタイムアウトは受理済みかもしれない。
                retry_after: e.is_connect().then_some(FIRST_RETRY_DELAY),
            };
        }
    };

    PushAttempt {
        outcome: classify_push_http_status(resp.status()),
        retry_after: push_retry_delay(
            resp.status(), resp.headers().get(reqwest::header::RETRY_AFTER), Utc::now(),
        ),
    }
}

/// 送信開始後に再登録された購読は新しい ID を持つため削除しない。
pub(crate) async fn delete_expired_push_subscription(
    pool: &SqlitePool,
    id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM push_subscriptions WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

const PUSH_SUB_QUERY_CHUNK_SIZE: usize = 500;
// ホスト別・全体の送信枠を保持するため、接続プール待ちも含めて制限する。
const PUSH_SUBSCRIPTION_CHECK_TIMEOUT: Duration = Duration::from_millis(100);

/// 指定ユーザー群の登録済み Web Push 購読を取得する
pub(super) async fn fetch_subscriptions_for_users(
    pool: &SqlitePool,
    user_ids: &[i64],
) -> Result<Vec<StoredPushSubscription>, sqlx::Error> {
    if user_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for chunk in user_ids.chunks(PUSH_SUB_QUERY_CHUNK_SIZE) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT id, endpoint, p256dh, auth FROM push_subscriptions WHERE user_id IN (",
        );
        let mut sep = qb.separated(", ");
        for &uid in chunk {
            sep.push_bind(uid);
        }
        sep.push_unseparated(")");
        let rows = qb.build().fetch_all(pool).await?;
        out.extend(rows.into_iter().map(|r| StoredPushSubscription {
            id: r.get("id"),
            endpoint: r.get("endpoint"),
            p256dh: r.get("p256dh"),
            auth: r.get("auth"),
        }));
    }
    Ok(out)
}

#[derive(Clone, Debug)]
struct HostFailureState {
    consecutive_failures: u32,
    backoff_until: Option<tokio::time::Instant>,
    last_seen: tokio::time::Instant,
}

/// 同一 Push サービスホストによるワーカー占有・詰まりを防ぐためのホスト別並列度・待機上限・バックオフ管理
pub(super) struct PushHostControls {
    semaphores: Mutex<HashMap<String, (Arc<Semaphore>, Arc<Semaphore>)>>,
    failures: Mutex<HashMap<String, HostFailureState>>,
}

impl PushHostControls {
    pub(super) fn new() -> Self {
        Self {
            semaphores: Mutex::new(HashMap::new()),
            failures: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn endpoint_host(endpoint: &str) -> Option<String> {
        Url::parse(endpoint).ok().and_then(|u| {
            u.host_str()
                .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
                .filter(|h| !h.is_empty())
        })
    }

    pub(super) fn is_backed_off(&self, host: &str) -> bool {
        let now = tokio::time::Instant::now();
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(until) = failures.get(host).and_then(|entry| entry.backoff_until) {
            if until > now {
                return true;
            }
            // 前回の連続失敗を持ち越すと、解除後の1件だけで再び全購読が止まる。
            failures.remove(host);
        }
        false
    }

    pub(super) fn get_host_semaphores(&self, host: &str) -> (Arc<Semaphore>, Arc<Semaphore>) {
        let mut sems = self.semaphores.lock().unwrap_or_else(|e| e.into_inner());
        if sems.len() >= PUSH_HOST_MAX_ENTRIES && !sems.contains_key(host) {
            sems.retain(|_, (s, p)| Arc::strong_count(s) > 1 || Arc::strong_count(p) > 1);
            if sems.len() >= PUSH_HOST_MAX_ENTRIES {
                if let Some(drop_key) = sems.keys().next().cloned() {
                    sems.remove(&drop_key);
                }
            }
        }
        let pair = sems.entry(host.to_string()).or_insert_with(|| {
            // 通知が集中する FCM には全体枠の半分まで割り当てる。
            let concurrency = if host == "fcm.googleapis.com" {
                PUSH_MAX_CONCURRENCY / 2
            } else {
                PUSH_MAX_HOST_CONCURRENCY
            };
            (
                Arc::new(Semaphore::new(concurrency)),
                Arc::new(Semaphore::new(PUSH_MAX_HOST_PENDING)),
            )
        });
        (Arc::clone(&pair.0), Arc::clone(&pair.1))
    }

    #[cfg(test)]
    pub(super) fn get_host_semaphore(&self, host: &str) -> Arc<Semaphore> {
        self.get_host_semaphores(host).0
    }

    pub(super) fn record_outcome(&self, host: &str, outcome: PushSendOutcome) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        match outcome {
            PushSendOutcome::Sent | PushSendOutcome::Gone => {
                failures.remove(host);
            }
            PushSendOutcome::PermanentClientError => {
                // 購読固有 4xx やローカル暗号化失敗はホスト障害ではないため他ユーザー向けサーキットブレーカーを動かさない
            }
            PushSendOutcome::TransientFailure => {
                let now = tokio::time::Instant::now();
                if failures.len() >= PUSH_HOST_MAX_ENTRIES && !failures.contains_key(host) {
                    failures.retain(|_, st| st.backoff_until.is_some_and(|until| until > now));
                    if failures.len() >= PUSH_HOST_MAX_ENTRIES {
                        if let Some(oldest) = failures
                            .iter()
                            .min_by_key(|(_, st)| st.last_seen)
                            .map(|(k, _)| k.clone())
                        {
                            failures.remove(&oldest);
                        }
                    }
                }
                let st = failures.entry(host.to_string()).or_insert(HostFailureState {
                    consecutive_failures: 0,
                    backoff_until: None,
                    last_seen: now,
                });
                st.last_seen = now;
                st.consecutive_failures = st.consecutive_failures.saturating_add(1);
                if st.consecutive_failures >= PUSH_HOST_FAILURE_THRESHOLD {
                    st.backoff_until = Some(now + PUSH_HOST_BACKOFF_DURATION);
                }
            }
        }
    }
}

/// 期限またはシャットダウン通知を監視しながらセマフォ許可を取得する
pub(super) async fn acquire_permit_with_interrupt(
    sem: &Arc<Semaphore>,
    deadline: Option<tokio::time::Instant>,
    shutdown_rx: Option<&mut watch::Receiver<bool>>,
) -> Option<tokio::sync::OwnedSemaphorePermit> {
    if let Some(dl) = deadline {
        return tokio::time::timeout_at(dl, Arc::clone(sem).acquire_owned())
            .await
            .ok()
            .and_then(Result::ok);
    }
    let Some(rx) = shutdown_rx else {
        return Arc::clone(sem).acquire_owned().await.ok();
    };
    if *rx.borrow() {
        return None;
    }
    let acq = Arc::clone(sem).acquire_owned();
    tokio::pin!(acq);
    loop {
        tokio::select! {
            res = rx.changed() => {
                if res.is_err() || *rx.borrow() {
                    return None;
                }
            }
            permit = &mut acq => {
                return permit.ok();
            }
        }
    }
}

pub(super) struct HostPushQueue {
    host: Option<String>,
    host_sems: Option<(Arc<Semaphore>, Arc<Semaphore>)>,
    subs: std::collections::VecDeque<StoredPushSubscription>,
}

/// ホスト別キュー（URL パースを購読あたり 1 回に限定）を構築する
fn group_subscriptions_by_host(
    subs: Vec<StoredPushSubscription>,
    host_controls: &PushHostControls,
) -> Vec<HostPushQueue> {
    let mut index_by_host: HashMap<Option<String>, usize> = HashMap::new();
    let mut queues: Vec<HostPushQueue> = Vec::new();
    for sub in subs {
        let host = PushHostControls::endpoint_host(&sub.endpoint);
        if let Some(&idx) = index_by_host.get(&host) {
            queues[idx].subs.push_back(sub);
        } else {
            let idx = queues.len();
            let host_sems = host
                .as_deref()
                .map(|h| host_controls.get_host_semaphores(h));
            index_by_host.insert(host.clone(), idx);
            let mut deque = std::collections::VecDeque::new();
            deque.push_back(sub);
            queues.push(HostPushQueue {
                host,
                host_sems,
                subs: deque,
            });
        }
    }
    queues
}

/// 同時にインターリーブ投入するアクティブジョブ上限（大規模勢力ジョブによる後続ジョブ詰まり防止）
const PUSH_MAX_ACTIVE_JOBS: usize = 16;

pub(super) struct ActivePushJob {
    pub(super) queues: Vec<HostPushQueue>,
    cursor: usize,
    payload_bytes: Arc<Vec<u8>>,
    ttl_secs: u32,
    urgency: &'static str,
}

pub(super) async fn prepare_active_push_job(
    pool: &SqlitePool,
    host_controls: &PushHostControls,
    job: PushDispatchJob,
) -> Option<ActivePushJob> {
    // 世代更新の DB コミットと採番の隙間を含め、全チャンク取得まで切替を排除する。
    let generation = &job.generation;
    let guard = generation.lifecycle.read().await;
    if generation.current.load(Ordering::Acquire) != generation.expected {
        return None;
    }
    let subs = match fetch_subscriptions_for_users(pool, &job.user_ids).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("Web Push 購読情報の取得に失敗しました: {}", e);
            return None;
        }
    };
    drop(guard);
    if subs.is_empty() {
        return None;
    }
    let payload_bytes = match serde_json::to_vec(&job.payload) {
        Ok(b) if b.len() <= MAX_PUSH_PAYLOAD_BYTES => Arc::new(b),
        Ok(_) => {
            tracing::warn!("Web Push ペイロードが上限超過のためスキップしました");
            return None;
        }
        Err(e) => {
            tracing::warn!("Web Push ペイロードの JSON 化に失敗しました: {}", e);
            return None;
        }
    };
    let queues = group_subscriptions_by_host(subs, host_controls);
    if queues.is_empty() {
        return None;
    }
    Some(ActivePushJob {
        queues,
        cursor: 0,
        payload_bytes,
        ttl_secs: job.ttl_secs,
        urgency: job.urgency,
    })
}

/// アクティブジョブから非ブロッキングで 1 件だけ送信タスクを投入する（他ジョブを待たせないラウンドロビン用）
#[allow(clippy::too_many_arguments)]
pub(super) fn try_spawn_one_from_active_job(
    active: &mut ActivePushJob,
    pool: &SqlitePool,
    client: &reqwest::Client,
    vapid: &Arc<VapidKeys>,
    extra_allowed_hosts: &Arc<Vec<String>>,
    spawn_budget: &Arc<Semaphore>,
    sem: &Arc<Semaphore>,
    host_controls: &Arc<PushHostControls>,
    sent_count: &Arc<AtomicU64>,
    failed_count: &Arc<AtomicU64>,
    tasks: &mut tokio::task::JoinSet<()>,
    deadline: Option<tokio::time::Instant>,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> bool {
    let mut idx = 0usize;
    let round_len = active.queues.len();
    let mut visited = 0usize;
    while visited < round_len && !active.queues.is_empty() {
        visited += 1;
        if idx >= active.queues.len() {
            idx = 0;
        }
        let pos = (active.cursor + idx) % active.queues.len();
        if active.queues[pos]
            .host
            .as_deref()
            .is_some_and(|h| host_controls.is_backed_off(h))
        {
            let dropped = active.queues.remove(pos).subs.len() as u64;
            failed_count.fetch_add(dropped, Ordering::Relaxed);
            continue;
        }
        let pending_permit = match active.queues[pos].host_sems {
            Some((_, ref pending_sem)) => match Arc::clone(pending_sem).try_acquire_owned() {
                Ok(p) => Some(p),
                Err(_) => {
                    idx += 1;
                    continue;
                }
            },
            None => None,
        };
        let Ok(spawn_permit) = Arc::clone(spawn_budget).try_acquire_owned() else {
            return false;
        };
        let Some(sub) = active.queues[pos].subs.pop_front() else {
            active.queues.remove(pos);
            continue;
        };
        let host = active.queues[pos].host.clone();
        let host_sem = active.queues[pos]
            .host_sems
            .as_ref()
            .map(|(active_sem, _)| Arc::clone(active_sem));
        if active.queues[pos].subs.is_empty() {
            active.queues.remove(pos);
        }
        if !active.queues.is_empty() {
            active.cursor = (pos + 1) % active.queues.len();
        } else {
            active.cursor = 0;
        }

        let client_c = client.clone();
        let vapid_c = Arc::clone(vapid);
        let extra_hosts_c = Arc::clone(extra_allowed_hosts);
        let pool_c = pool.clone();
        let sem_c = Arc::clone(sem);
        let host_controls_c = Arc::clone(host_controls);
        let payload_c = Arc::clone(&active.payload_bytes);
        let sent_c = Arc::clone(sent_count);
        let failed_c = Arc::clone(failed_count);
        let task_shutdown_rx = shutdown_rx.cloned();
        let ttl_secs = active.ttl_secs;
        let urgency = active.urgency;
        tasks.spawn(async move {
            let _pending_permit = pending_permit;
            let _spawn_permit = spawn_permit;
            let attempt = async |ttl: u32, mut stop: Option<watch::Receiver<bool>>| {
                let failed = || Some(PushAttempt::from(PushSendOutcome::TransientFailure));
                let _host_permit = if let Some(ref hs) = host_sem {
                    let Some(p) = acquire_permit_with_interrupt(hs, deadline, stop.as_mut()).await else {
                        return failed();
                    };
                    Some(p)
                } else {
                    None
                };
                let Some(_global_permit) = acquire_permit_with_interrupt(&sem_c, deadline, stop.as_mut()).await else {
                    return failed();
                };
                // 枠や再送の待機中に生じた障害・解除・同一配信先への再登録を毎回確認する。
                if host.as_deref().is_some_and(|h| host_controls_c.is_backed_off(h)) {
                    return failed();
                }
                let check = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM push_subscriptions WHERE id = ?)",
                )
                .bind(sub.id)
                .fetch_one(&pool_c);
                match tokio::time::timeout(PUSH_SUBSCRIPTION_CHECK_TIMEOUT, check).await {
                    Ok(Ok(true)) => {}
                    Ok(Ok(false)) => return None,
                    Ok(Err(e)) => {
                        tracing::warn!("Web Push 送信前の購読確認に失敗しました: {}", e);
                        return failed();
                    }
                    Err(_) => {
                        tracing::debug!("Web Push 送信前の購読確認がタイムアウトしました");
                        return failed();
                    }
                }
                let result = send_single_push(
                    &client_c, &vapid_c, &extra_hosts_c, &sub, &payload_c, ttl, urgency,
                ).await;
                if let Some(ref h) = host {
                    host_controls_c.record_outcome(h, result.outcome);
                }
                Some(result)
            };
            let Some(outcome) = deliver_push(ttl_secs, task_shutdown_rx, attempt).await else {
                return;
            };
            match outcome {
                PushSendOutcome::Sent => {
                    sent_c.fetch_add(1, Ordering::Relaxed);
                }
                PushSendOutcome::Gone => {
                    if let Err(e) = delete_expired_push_subscription(&pool_c, sub.id).await {
                        tracing::warn!("失効 Web Push 購読の削除に失敗しました: {}", e);
                    }
                }
                PushSendOutcome::PermanentClientError | PushSendOutcome::TransientFailure => {
                    failed_c.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
        return true;
    }
    false
}

/// 通常処理中に停止通知が来た場合は、取得中のジョブにも残りの停止猶予だけを使う。
async fn enqueue_or_begin_shutdown(
    pool: &SqlitePool,
    controls: &PushHostControls,
    job: PushDispatchJob,
    active_jobs: &mut VecDeque<ActivePushJob>,
    rx: &mut mpsc::Receiver<PushDispatchJob>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Option<tokio::time::Instant> {
    let prepare = prepare_active_push_job(pool, controls, job);
    tokio::pin!(prepare);
    tokio::select! {
        biased;
        _ = async { let _ = shutdown_rx.wait_for(|stop| *stop).await; } => {
            let deadline = tokio::time::Instant::now() + PUSH_SHUTDOWN_DRAIN_TIMEOUT;
            // 取得中のジョブを待つ前に受付を閉じ、受付済みのキューだけを残す。
            rx.close();
            if let Ok(Some(active)) = tokio::time::timeout_at(deadline, prepare).await {
                active_jobs.push_back(active);
            }
            Some(deadline)
        }
        active = &mut prepare => {
            if let Some(active) = active {
                active_jobs.push_back(active);
            }
            None
        }
    }
}

/// Web Push 配信ジョブを処理するバックグラウンドワーカー
pub async fn run_push_worker(
    pool: SqlitePool,
    vapid: VapidKeys,
    extra_allowed_hosts: Vec<String>,
    sent_count: Arc<AtomicU64>,
    failed_count: Arc<AtomicU64>,
    mut rx: mpsc::Receiver<PushDispatchJob>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let client = match build_push_http_client() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("Web Push ワーカー初期化に失敗しました: {}", e);
            return;
        }
    };
    let spawn_budget = Arc::new(Semaphore::new(PUSH_SPAWN_BUDGET));
    let sem = Arc::new(Semaphore::new(PUSH_MAX_CONCURRENCY));
    let host_controls = Arc::new(PushHostControls::new());
    let vapid = Arc::new(vapid);
    let extra_allowed_hosts = Arc::new(extra_allowed_hosts);
    let mut tasks = tokio::task::JoinSet::new();
    let mut active_jobs: VecDeque<ActivePushJob> = VecDeque::new();
    let mut rx_closed = false;
    let mut shutdown_deadline = None;

    'worker: loop {
        while tasks.try_join_next().is_some() {}
        if *shutdown_rx.borrow() {
            break;
        }

        // 空き枠があれば後続ジョブを非ブロッキングで取り込み、大規模ジョブと並行にラウンドロビン配信する
        while !rx_closed && active_jobs.len() < PUSH_MAX_ACTIVE_JOBS {
            match rx.try_recv() {
                Ok(job) => {
                    shutdown_deadline = enqueue_or_begin_shutdown(
                        &pool, &host_controls, job, &mut active_jobs, &mut rx, &mut shutdown_rx,
                    ).await;
                    if shutdown_deadline.is_some() {
                        break 'worker;
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    rx_closed = true;
                    break;
                }
            }
        }

        if active_jobs.is_empty() {
            if rx_closed {
                break;
            }
            let job = tokio::select! {
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                maybe_job = rx.recv() => {
                    match maybe_job {
                        Some(j) => j,
                        None => break,
                    }
                }
            };
            shutdown_deadline = enqueue_or_begin_shutdown(
                &pool, &host_controls, job, &mut active_jobs, &mut rx, &mut shutdown_rx,
            ).await;
            if shutdown_deadline.is_some() {
                break 'worker;
            }
            continue;
        }

        // 全アクティブジョブから 1 件ずつ交互に投入し、特定ジョブのヘッドオブライン詰まりを防ぐ
        let mut spawned_any = false;
        let round_jobs = active_jobs.len();
        for _ in 0..round_jobs {
            let Some(mut active) = active_jobs.pop_front() else {
                break;
            };
            let spawned = try_spawn_one_from_active_job(
                &mut active,
                &pool,
                &client,
                &vapid,
                &extra_allowed_hosts,
                &spawn_budget,
                &sem,
                &host_controls,
                &sent_count,
                &failed_count,
                &mut tasks,
                None,
                Some(&shutdown_rx),
            );
            if spawned {
                spawned_any = true;
            }
            if !active.queues.is_empty() {
                active_jobs.push_back(active);
            }
        }

        if !spawned_any && !active_jobs.is_empty() {
            // 枠満杯で 1 件も投入できなかった場合は、タスク完了・新規ジョブ到着・シャットダウンのいずれかを待機
            let can_accept_more = !rx_closed && active_jobs.len() < PUSH_MAX_ACTIVE_JOBS;
            tokio::select! {
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                maybe_job = rx.recv(), if can_accept_more => {
                    match maybe_job {
                        Some(job) => {
                            shutdown_deadline = enqueue_or_begin_shutdown(
                                &pool, &host_controls, job, &mut active_jobs, &mut rx, &mut shutdown_rx,
                            ).await;
                            if shutdown_deadline.is_some() {
                                break 'worker;
                            }
                        }
                        None => {
                            rx_closed = true;
                        }
                    }
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {}
                _ = tokio::time::sleep(Duration::from_millis(20)), if tasks.is_empty() => {}
            }
        }
    }

    // シャットダウン時は猶予デッドライン内で残ジョブ投入と進行中タスクの完了（410 Gone時のDB削除含む）を待機する
    rx.close();
    let deadline = shutdown_deadline
        .unwrap_or_else(|| tokio::time::Instant::now() + PUSH_SHUTDOWN_DRAIN_TIMEOUT);
    for _ in 0..MAX_SHUTDOWN_DRAIN_JOBS {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        match rx.try_recv() {
            Ok(job) => {
                let prepare = prepare_active_push_job(&pool, &host_controls, job);
                match tokio::time::timeout_at(deadline, prepare).await {
                    Ok(Some(active)) => active_jobs.push_back(active),
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
            Err(_) => break,
        }
    }
    while !active_jobs.is_empty() && tokio::time::Instant::now() < deadline {
        while tasks.try_join_next().is_some() {}
        let mut spawned_any = false;
        let round_jobs = active_jobs.len();
        for _ in 0..round_jobs {
            let Some(mut active) = active_jobs.pop_front() else {
                break;
            };
            if try_spawn_one_from_active_job(
                &mut active,
                &pool,
                &client,
                &vapid,
                &extra_allowed_hosts,
                &spawn_budget,
                &sem,
                &host_controls,
                &sent_count,
                &failed_count,
                &mut tasks,
                Some(deadline),
                None,
            ) {
                spawned_any = true;
            }
            if !active.queues.is_empty() {
                active_jobs.push_back(active);
            }
        }
        if !spawned_any && !active_jobs.is_empty() {
            if !tasks.is_empty() {
                if tokio::time::timeout_at(deadline, tasks.join_next()).await.is_err() {
                    break;
                }
            } else {
                break;
            }
        }
    }
    if tokio::time::timeout_at(deadline, async {
        while tasks.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        tracing::warn!(
            "Web Push ワーカーのシャットダウン完了待機がタイムアウトしました（残タスク {} 件を中断します）",
            tasks.len()
        );
        tasks.shutdown().await;
    }
}
