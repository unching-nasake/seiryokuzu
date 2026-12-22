use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

mod cooldowns_and_admin;
mod notifications_and_lifecycle;

async fn assert_invalidated_request(response: axum::response::Response) -> String {
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["code"], "join_request_invalidated");
    json["error"].as_str().unwrap().to_owned()
}
