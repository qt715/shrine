//! `POST /users`: in-game registration for both stable and lazer.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::form::FormFields;
use crate::fastjson::Json;
use crate::state::AppState;
use crate::users;

pub async fn register(State(app): State<AppState>, form: FormFields) -> Response {
    if !app.config.server.allow_registration {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Registration is disabled on this server."}))).into_response();
    }
    let username = form.text("user[username]").unwrap_or_default().trim().to_owned();
    let email = form.text("user[user_email]").unwrap_or_default().trim().to_owned();
    let password = form.text("user[password]").unwrap_or_default().to_owned();
    // stable validates first with check=1, then submits again with check=0.
    let check_only = form.text("check") == Some("1");

    let mut name_errors = Vec::new();
    let mut email_errors = Vec::new();
    let mut password_errors = Vec::new();
    if let Err(e) = users::validate_username(&username) {
        name_errors.push(e.to_owned());
    } else {
        match users::by_name(&app.db, &username).await {
            Ok(Some(_)) => name_errors.push("Username is already taken.".to_owned()),
            Ok(None) => {}
            Err(e) => return internal(e),
        }
    }
    if !email.contains('@') || email.len() > 254 {
        email_errors.push("Invalid email address.".to_owned());
    } else {
        let taken: Result<Option<(i64,)>, _> =
            sqlx::query_as("SELECT id FROM users WHERE email = ?").bind(email.to_lowercase()).fetch_optional(&app.db).await;
        match taken {
            Ok(Some(_)) => email_errors.push("Email is already in use.".to_owned()),
            Ok(None) => {}
            Err(e) => return internal(e.into()),
        }
    }
    if let Err(e) = users::validate_password(&password) {
        password_errors.push(e.to_owned());
    }
    let keys = crate::throttle::registration_keys(crate::web::client_ip());
    if crate::throttle::REGISTRATIONS.blocked(&keys) {
        name_errors.push("Too many accounts were created from your network recently. Please try again later.".to_owned());
    }
    if !(name_errors.is_empty() && email_errors.is_empty() && password_errors.is_empty()) {
        let body = json!({"form_error": {"user": {"username": name_errors, "user_email": email_errors, "password": password_errors}}});
        return (StatusCode::BAD_REQUEST, Json(body)).into_response();
    }
    if check_only {
        return "ok".into_response();
    }
    match users::create(&app.db, &username, &email, &password, "XX").await {
        Ok(id) => {
            crate::throttle::REGISTRATIONS.record(&keys);
            tracing::info!(user = %username, id, "registered");
            app.webhooks.emit(crate::webhooks::Event::Registration { user_id: id, username });
            "ok".into_response()
        }
        Err(e) => internal(e),
    }
}

fn internal(e: anyhow::Error) -> Response {
    tracing::error!("registration failed: {e:#}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Internal server error."}))).into_response()
}
