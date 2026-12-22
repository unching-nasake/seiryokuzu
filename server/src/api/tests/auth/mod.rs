use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

mod register_and_login;
mod session_and_logout;
mod status_notifications_and_rules;

fn empty_logout() -> Json<LogoutPayload> {
    Json(LogoutPayload { push_endpoints: vec![] })
}
