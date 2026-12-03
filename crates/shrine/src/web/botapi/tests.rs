use std::{sync::Arc, time::Duration};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use shrine_bancho::{Reader, ServerPacketId, split_packets, types::Message};
use tokio::sync::mpsc;
use tower::ServiceExt;

use crate::bots::{self, BotChat};
use crate::config::Config;
use crate::online::{ClientKind, Identity, Session, SessionState};
use crate::state::{App, AppState};
use crate::{chat, crypto, users};

const EVENTS: &str = "/api/bot/v1/events?wait=0";
const MESSAGES: &str = "/api/bot/v1/messages";
const CHANNEL: &str = "/api/bot/v1/channels/%23osu";
const PASSWORD: &str = "hello test password";

struct TestApp {
    app: AppState,
    router: Router,
    dir: std::path::PathBuf,
}

impl TestApp {
    async fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("shrine-bots-{}", uuid::Uuid::new_v4()));
        let app = App::new(Config { data_dir: dir.clone(), ..Config::example() }).await.unwrap();
        let router = crate::web::router(app.clone(), false);
        Self { app, router, dir }
    }

    async fn bot(&self, name: &str) -> (i32, String) {
        let mut tx = self.app.db.begin().await.unwrap();
        let (id, token) = bots::create(&mut tx, name, None).await.unwrap();
        tx.commit().await.unwrap();
        BotChat::refresh(&self.app).await.unwrap();
        (id as i32, token)
    }

    async fn rotate(&self, name: &str) -> String {
        let mut tx = self.app.db.begin().await.unwrap();
        let (_, token) = bots::rotate(&mut tx, name).await.unwrap();
        tx.commit().await.unwrap();
        token
    }

    async fn player(&self, name: &str, hash: &str) -> users::User {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO users(username, username_safe, email, password_hash, country, created_at, last_seen)
             VALUES (?, ?, ?, ?, 'DE', 0, 0) RETURNING id",
        )
        .bind(name)
        .bind(users::safe_name(name))
        .bind(format!("{name}@example.test"))
        .bind(hash)
        .fetch_one(&self.app.db)
        .await
        .unwrap();
        users::by_id(&self.app.db, id).await.unwrap().unwrap()
    }

    fn session(&self, user: &users::User, kind: ClientKind) -> Arc<Session> {
        let session = Arc::new(Session::new(uuid::Uuid::new_v4().to_string(), kind, Identity::from_user(user), SessionState::default()));
        self.app.online.insert(session.clone());
        session
    }

    async fn call(&self, method: Method, path: &str, token: Option<&str>, body: Option<Value>) -> Response {
        bot_call(&self.router, method, path, token, body).await
    }

    async fn oauth(&self, name: &str) -> Response {
        let form: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "password")
            .append_pair("username", name)
            .append_pair("password", PASSWORD)
            .finish();
        self.router
            .clone()
            .oneshot(
                Request::post("/oauth/token")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(form))
                    .unwrap(),
            )
            .await
            .unwrap()
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).unwrap();
    }
}

async fn bot_call(router: &Router, method: Method, path: &str, token: Option<&str>, body: Option<Value>) -> Response {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = if let Some(body) = body {
        req = req.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    } else {
        Body::empty()
    };
    router.clone().oneshot(req.body(body).unwrap()).await.unwrap()
}

async fn decode(response: Response) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn tokens_rotate_and_remove_without_releasing_the_name() {
    let t = TestApp::new().await;
    let (id, token) = t.bot("Helper").await;
    assert_eq!(t.call(Method::GET, EVENTS, None, None).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(t.call(Method::GET, EVENTS, Some(&token), None).await.status(), StatusCode::OK);
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT token_hash FROM bot_tokens WHERE bot_id = ?").bind(id).fetch_one(&t.app.db).await.unwrap();
    assert_eq!(stored, bots::hash(&token));

    let replacement = t.rotate("helper").await;
    assert_eq!(t.call(Method::GET, EVENTS, Some(&token), None).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(t.call(Method::GET, EVENTS, Some(&replacement), None).await.status(), StatusCode::OK);
    let mut tx = t.app.db.begin().await.unwrap();
    bots::remove(&mut tx, "helper").await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(t.call(Method::GET, EVENTS, Some(&replacement), None).await.status(), StatusCode::UNAUTHORIZED);
    BotChat::refresh(&t.app).await.unwrap();
    assert!(!t.app.bots.is_bot(id));
    let register = Request::post("/users")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("user%5Busername%5D=helper&user%5Buser_email%5D=new%40example.test&user%5Bpassword%5D=greatpassword&check=1"))
        .unwrap();
    let validation = t.router.clone().oneshot(register).await.unwrap();
    assert_eq!(validation.status(), StatusCode::BAD_REQUEST);
    assert_eq!(decode(validation).await["form_error"]["user"]["username"], json!(["Username is already taken."]));
}

#[tokio::test]
async fn channel_send_uses_stable_packets_and_lazer_events() {
    let t = TestApp::new().await;
    let player = t.player("Player", "*").await;
    let stable = t.session(&player, ClientKind::Stable);
    let lazer = t.session(&player, ClientKind::Lazer);
    let (tx, mut rx) = mpsc::unbounded_channel();
    *lazer.lazer_events.lock() = Some(tx);
    t.app.online.join_channel(&stable, "#osu");
    t.app.online.join_channel(&lazer, "#osu");
    let (id, token) = t.bot("Helper").await;
    let presence = stable.dequeue();
    let present = split_packets(&presence)
        .map(Result::unwrap)
        .any(|p| p.id == ServerPacketId::UserPresence as u16 && Reader::new(p.payload).i32().unwrap() == id);
    assert!(present);
    assert_eq!(t.app.online.users().iter().map(|s| s.id()).collect::<Vec<_>>(), [player.id32()]);

    let payload = json!({"channel":"#osu", "text":"hi from the bot"});
    let response = t.call(Method::POST, MESSAGES, Some(&token), Some(payload.clone())).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(t.call(Method::PUT, CHANNEL, Some(&token), None).await.status(), StatusCode::NO_CONTENT);
    assert_eq!(t.app.online.channel("#osu").unwrap().lock().user_count(), 1);
    let response = t.call(Method::POST, MESSAGES, Some(&token), Some(payload)).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let message_id = decode(response).await["message_id"].as_i64().unwrap();

    let data = stable.dequeue();
    let packet = split_packets(&data).map(Result::unwrap).find(|p| p.id == ServerPacketId::SendMessage as u16).unwrap();
    let msg = Message::read(&mut Reader::new(packet.payload)).unwrap();
    assert_eq!((msg.sender_id, msg.sender.as_str(), msg.recipient.as_str(), msg.text.as_str()), (id, "Helper", "#osu", "hi from the bot"));
    let event = rx.try_recv().unwrap();
    assert_eq!(event["event"], "chat.message.new");
    assert_eq!(event["data"]["messages"][0]["content"], "hi from the bot");
    assert_eq!(event["data"]["messages"][0]["message_id"], message_id);
    assert_eq!(event["data"]["users"][0]["id"], id);
    assert_eq!(event["data"]["users"][0]["is_bot"], true);

    chat::send_public(&t.app, &stable, "#osu", "not for the bot").await.unwrap();
    let message_id = chat::send_public(&t.app, &stable, "#osu", "!helper ping").await.unwrap();
    let batch = decode(t.call(Method::GET, "/api/bot/v1/events?wait=0&prefix=%21helper", Some(&token), None).await).await;
    assert_eq!(
        batch["messages"],
        json!([{"message_id":message_id,"sender_id":player.id,"sender":"Player","channel":"#osu","target_id":null,"text":"!helper ping"}])
    );
    assert_eq!(t.call(Method::DELETE, CHANNEL, Some(&token), None).await.status(), StatusCode::NO_CONTENT);
    chat::send_public(&t.app, &stable, "#osu", "!helper after leaving").await.unwrap();
    assert_eq!(decode(t.call(Method::GET, EVENTS, Some(&token), None).await).await, json!({"messages":[]}));
}

#[tokio::test]
async fn player_pm_wakes_an_open_poll_and_bot_respects_pm_blocks() {
    let t = TestApp::new().await;
    let player = t.player("Player", "*").await;
    let stable = t.session(&player, ClientKind::Stable);
    let (id, token) = t.bot("Helper").await;
    let bot = t.app.bots.get(id).unwrap();
    let poll = tokio::spawn({
        let (router, token) = (t.router.clone(), token.clone());
        async move { bot_call(&router, Method::GET, "/api/bot/v1/events", Some(&token), None).await }
    });
    wait_for_poll(&bot).await;
    assert_eq!(t.call(Method::GET, EVENTS, Some(&token), None).await.status(), StatusCode::CONFLICT);
    let target = users::by_id(&t.app.db, id.into()).await.unwrap().unwrap();
    let message_id = chat::send_private(&t.app, &stable, target, "hello bot").await.unwrap().unwrap();
    let response = tokio::time::timeout(Duration::from_secs(2), poll).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        decode(response).await["messages"],
        json!([{"message_id":message_id,"sender_id":player.id,"sender":"Player","channel":null,"target_id":id,"text":"hello bot"}])
    );
    assert_eq!(decode(t.call(Method::GET, EVENTS, Some(&token), None).await).await, json!({"messages":[]}));

    let payload = json!({"target_id":player.id, "text":"hello player"});
    let response = t.call(Method::POST, MESSAGES, Some(&token), Some(payload.clone())).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let data = stable.dequeue();
    let packet = split_packets(&data).map(Result::unwrap).find(|p| p.id == ServerPacketId::SendMessage as u16).unwrap();
    let message = Message::read(&mut Reader::new(packet.payload)).unwrap();
    assert_eq!((message.sender_id, message.recipient.as_str(), message.text.as_str()), (id, "Player", "hello player"));
    stable.state.lock().block_non_friend_pms = true;
    assert_eq!(t.call(Method::POST, MESSAGES, Some(&token), Some(payload)).await.status(), StatusCode::FORBIDDEN);
}

async fn wait_for_poll(bot: &bots::Bot) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while bot.poll.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn long_poll_token_rotation_revokes_open_receiver_and_keeps_bounded_inbox() {
    let t = TestApp::new().await;
    let (id, token) = t.bot("Helper").await;
    let bot = t.app.bots.get(id).unwrap();
    let poll = tokio::spawn({
        let (router, token) = (t.router.clone(), token.clone());
        async move { bot_call(&router, Method::GET, "/api/bot/v1/events", Some(&token), None).await }
    });
    wait_for_poll(&bot).await;
    let replacement = t.rotate("Helper").await;
    BotChat::refresh(&t.app).await.unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), poll).await.unwrap().unwrap().status(), StatusCode::UNAUTHORIZED);
    let target = users::by_id(&t.app.db, id.into()).await.unwrap().unwrap();
    let player = t.player("Player", "*").await;
    let stable = t.session(&player, ClientKind::Stable);
    for i in 0..130 {
        chat::send_private(&t.app, &stable, target.clone(), &i.to_string()).await.unwrap();
    }
    let batch = decode(t.call(Method::GET, EVENTS, Some(&replacement), None).await).await;
    assert_eq!(batch["dropped"], 2);
    let messages = batch["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 128);
    assert_eq!(messages.first().unwrap()["text"], "2");
    assert_eq!(messages.last().unwrap()["text"], "129");
}

#[tokio::test]
async fn rate_limit_is_per_bot() {
    let t = TestApp::new().await;
    let (_, token) = t.bot("Helper").await;
    let (_, other) = t.bot("Other Bot").await;
    let responses = futures_util::future::join_all((0..30).map(|_| t.call(Method::GET, EVENTS, Some(&token), None))).await;
    let limited = responses.iter().find(|r| r.status() == StatusCode::TOO_MANY_REQUESTS).unwrap();
    assert_eq!(limited.headers().get(header::RETRY_AFTER).unwrap(), "1");
    assert_eq!(t.call(Method::GET, EVENTS, Some(&other), None).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn bots_cannot_use_player_login_even_with_a_valid_password() {
    let t = TestApp::new().await;
    let (id, _) = t.bot("Login Bot").await;
    let md5 = crypto::md5_hex(PASSWORD);
    let hash = users::hash_password(&md5).await.unwrap();
    let player = t.player("Valid Player", &hash).await;
    sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?").bind(hash).bind(id).execute(&t.app.db).await.unwrap();
    for (name, code) in [("Login Bot", shrine_bancho::types::login_reply::AUTHENTICATION_FAILED), ("Valid Player", player.id32())] {
        let req = Request::post("/")
            .header(header::HOST, "c.shrine.localhost")
            .body(Body::from(format!("{name}\n{md5}\nb20201227|0|0||0\n")))
            .unwrap();
        let resp = t.router.clone().oneshot(req).await.unwrap();
        let data = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let packet = split_packets(&data).map(Result::unwrap).find(|p| p.id == ServerPacketId::UserId as u16).unwrap();
        assert_eq!(Reader::new(packet.payload).i32().unwrap(), code);
    }
    assert_eq!(t.oauth("Login Bot").await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(t.oauth("Valid Player").await.status(), StatusCode::OK);
}

#[tokio::test]
async fn bots_have_presence_but_do_not_displace_ranked_players() {
    let t = TestApp::new().await;
    let hash = users::hash_password(&crypto::md5_hex(PASSWORD)).await.unwrap();
    let player = t.player("Ranked Player", &hash).await;
    let (id, _) = t.bot("Ranked Bot").await;
    sqlx::query("INSERT INTO user_stats(user_id,mode,pp,playcount,ranked_score) VALUES (?,0,500,5,50000),(?,0,50,1,500)")
        .bind(id)
        .bind(player.id)
        .execute(&t.app.db)
        .await
        .unwrap();
    let oauth = decode(t.oauth(&player.username).await).await;
    let token = oauth["access_token"].as_str().unwrap();
    let profile = decode(t.call(Method::GET, &format!("/api/v2/users/{id}"), Some(token), None).await).await;
    assert_eq!(profile["is_bot"], true);
    assert_eq!(profile["is_online"], true);
    for kind in ["performance", "score"] {
        let response = t.call(Method::GET, &format!("/api/v2/rankings/osu/{kind}"), Some(token), None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let ranks = decode(response).await;
        let ranking = ranks["ranking"].as_array().unwrap();
        assert_eq!(ranking.len(), 1);
        assert_eq!(ranking[0]["user"]["id"], player.id);
        assert_eq!(ranking[0]["global_rank"], 1);
        let web = t.call(Method::GET, &format!("/rankings/osu/{kind}"), None, None).await;
        let body = to_bytes(web.into_body(), 1024 * 1024).await.unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("Ranked Player") && !html.contains("Ranked Bot"));
    }
    for client in [crate::scores::STABLE, crate::scores::LAZER] {
        sqlx::query(
            "INSERT INTO scores (user_id,beatmap_id,beatmap_md5,mode,client,score,max_combo,n300,n100,n50,
                                 ngeki,nkatu,nmiss,mods,accuracy,grade,perfect,passed,created_at)
             VALUES (?,1,'map',0,?,2000,1,1,0,0,0,0,0,0,1,'X',1,1,0),
                    (?,1,'map',0,?,1000,1,1,0,0,0,0,0,0,1,'X',1,1,0)",
        )
        .bind(id)
        .bind(client)
        .bind(player.id)
        .bind(client)
        .execute(&t.app.db)
        .await
        .unwrap();
        for scope in [crate::scores::Scope::Global, crate::scores::Scope::Mods(0)] {
            let board = crate::scores::leaderboard(&t.app.db, "map", 0, client, &scope, 10).await.unwrap();
            assert_eq!(board.iter().map(|score| score.user_id).collect::<Vec<_>>(), [player.id]);
        }
        let (_, rank) = crate::scores::personal_best(&t.app.db, "map", 0, client, player.id, None).await.unwrap().unwrap();
        assert_eq!(rank, 1);
    }
}
