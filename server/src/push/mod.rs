mod ssrf;
mod vapid;
mod worker;

#[cfg(test)]
mod tests;

pub use ssrf::*;
pub use vapid::*;
pub use worker::*;

#[cfg(test)]
use ssrf::{is_public_ipv6, SafePublicDnsResolver};
#[cfg(test)]
use worker::{
    acquire_permit_with_interrupt, classify_push_http_status, fetch_subscriptions_for_users,
    prepare_active_push_job, try_spawn_one_from_active_job, PushHostControls,
};

use p256::ecdsa::SigningKey;
use std::time::Duration;

pub const MAX_PUSH_SUBSCRIPTIONS_PER_USER: i64 = 5;
pub const MAX_PUSH_ENDPOINT_LEN: usize = 1024;
pub const MAX_PUSH_PAYLOAD_BYTES: usize = 3000;
pub const PUSH_QUEUE_CAPACITY: usize = 1024;
pub const PUSH_MAX_CONCURRENCY: usize = 16;
const PUSH_SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_SHUTDOWN_DRAIN_JOBS: usize = 16;
const PUSH_MAX_HOST_CONCURRENCY: usize = 4;
const PUSH_MAX_HOST_PENDING: usize = PUSH_MAX_HOST_CONCURRENCY * 2;
const PUSH_SPAWN_BUDGET: usize = PUSH_MAX_CONCURRENCY * 4;
const PUSH_HOST_FAILURE_THRESHOLD: u32 = 3;
const PUSH_HOST_BACKOFF_DURATION: Duration = Duration::from_secs(60);
const PUSH_HOST_MAX_ENTRIES: usize = 2048;
const DEFAULT_VAPID_SUBJECT: &str = "mailto:noreply@seiryokuzu.local";
const SETTING_VAPID_PRIVATE_KEY: &str = "vapid_private_key";

/// VAPID 署名鍵および公開鍵（非圧縮 SEC1 65バイト Base64URL）
#[derive(Clone)]
pub struct VapidKeys {
    pub public_key_b64: String,
    pub signing_key: SigningKey,
    pub subject: String,
}

impl std::fmt::Debug for VapidKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VapidKeys")
            .field("public_key_b64", &self.public_key_b64)
            .field("signing_key", &"[REDACTED]")
            .field("subject", &"[REDACTED]")
            .finish()
    }
}

/// Service Worker へ配信する通知 JSON ペイロード
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct PushPayload {
    pub title: String,
    pub body: String,
    pub tag: String,
    pub kind: String,
    pub url: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PushGeneration {
    pub expected: u64,
    pub current: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub lifecycle: std::sync::Arc<tokio::sync::RwLock<()>>,
}

/// 非同期 Push ワーカーへ投入する送信ジョブ
#[derive(Clone, Debug)]
pub struct PushDispatchJob {
    pub(crate) generation: PushGeneration,
    pub user_ids: Vec<i64>,
    pub payload: PushPayload,
    pub ttl_secs: u32,
    pub urgency: &'static str,
}

#[derive(Clone, Debug)]
pub(super) struct StoredPushSubscription {
    pub(super) id: i64,
    pub(super) endpoint: String,
    pub(super) p256dh: String,
    pub(super) auth: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushSendOutcome {
    Sent,
    Gone,
    PermanentClientError,
    TransientFailure,
}
