use super::*;
use crate::config::Config;
use crate::state::App;
use serde_json::json;

fn room() -> Room {
    Room::new(
        Settings { name: "test".into(), item: 1, password: "secret".into(), kind: 1, queue: 0, auto_start: 0, auto_skip: false, max: None },
        vec![item(1, 1)],
        1,
        "realtime".into(),
    )
}
fn item(id: i64, owner: i32) -> Item {
    Item {
        id,
        owner,
        map: 75,
        checksum: "abc".into(),
        ruleset: 0,
        required: json!([]),
        allowed: json!([]),
        expired: false,
        order: id,
        played: None,
        stars: 3.5,
        freestyle: false,
    }
}
fn app() -> AppState {
    let config = Config::example();
    let db = sqlx::sqlite::SqlitePoolOptions::new().connect_lazy("sqlite::memory:").unwrap();
    let beatmaps = crate::beatmaps::Beatmaps::new(db.clone(), reqwest::Client::new(), &config);
    Arc::new(App {
        config,
        db,
        reader: crate::fastdb::Reader::new(std::path::Path::new(":memory:")).unwrap(),
        online: crate::online::Online::new(),
        bots: Default::default(),
        matches: Default::default(),
        auth: Default::default(),
        beatmaps,
        lazer: Default::default(),
        avatar_versions: Default::default(),
        banner_versions: Default::default(),
        ranking_countries: Default::default(),
        webhooks: Default::default(),
        boards: Default::default(),
    })
}
#[test]
fn room_and_nested_shapes() {
    let mut room = room();
    room.users.push(User::new(1));
    let mut w = Writer::new();
    room.write(&mut w);
    let mut r = super::super::msgpack::Reader::new(&w.buf);
    assert_eq!(r.array_len().unwrap(), 9);
    assert_eq!(r.int().unwrap(), 0);
    assert_eq!(r.int().unwrap(), 0);
    let settings = Settings::read(&mut r).unwrap();
    assert_eq!(settings.item, 1);
    assert_eq!(settings.password, "secret");
    assert_eq!(r.array_len().unwrap(), 1);
    let from = r.pos();
    r.skip().unwrap();
    assert_eq!(r.slice(from, r.pos()), &[0x99, 1, 0, 0x92, 0, 0xc0, 0x90, 0xc0, 0xc0, 0xc0, 0xc2, 0]);
    r.skip().unwrap();
    let from = r.pos();
    r.skip().unwrap();
    assert_eq!(r.slice(from, r.pos()), &[0x92, 3, 0x93, 0xc0, 0xc2, 0xc0]);
    assert_eq!(r.array_len().unwrap(), 1);
    let item = Item::read(&mut r).unwrap();
    assert_eq!(item.map, 75);
    assert_eq!(item.stars, 3.5);
    assert_eq!(r.array_len().unwrap(), 0);
    assert_eq!(r.int().unwrap(), 0);
    assert_eq!(r.pos(), w.buf.len());
}
#[test]
fn mods_with_settings_roundtrip_and_datetime_shape() {
    let mut item = item(1, 1);
    item.required = json!([{"acronym":"DT","settings":{"speed_change":1.5}}]);
    item.played = Some(1_700_000_000);
    let mut w = Writer::new();
    item.write(&mut w);
    let read = Item::read(&mut super::super::msgpack::Reader::new(&w.buf)).unwrap();
    assert_eq!(read.required, item.required);
    let mut w = Writer::new();
    w.datetime(1_700_000_000);
    assert_eq!(w.buf, [0x92, 0xd6, 0xff, 0x65, 0x53, 0xf1, 0x00, 0]);
}
#[test]
fn countdown_and_team_union_shapes() {
    let mut w = Writer::new();
    Countdown { id: 7, tag: 0, deadline: crate::online::now() + 20, stage: None }.write(&mut w);
    let mut r = super::super::msgpack::Reader::new(&w.buf);
    assert_eq!(r.array_len().unwrap(), 2);
    assert_eq!(r.int().unwrap(), 0);
    assert_eq!(r.array_len().unwrap(), 2);
    assert_eq!(r.int().unwrap(), 7);
    assert!(r.int().unwrap() > 0);
    let mut room = room();
    room.settings.kind = 2;
    let mut w = Writer::new();
    room.write_match(&mut w);
    assert_eq!(w.buf, [0x92, 0, 0x93, 0x92, 0x92, 0, 0xa3, b'R', b'e', b'd', 0x92, 1, 0xa4, b'B', b'l', b'u', b'e', 0xc2, 0xc0]);
}
#[test]
fn state_transitions_reject_server_owned_and_out_of_order() {
    let mut user = User::new(1);
    assert!(user.change_state(5).is_err());
    assert!(user.change_state(1).unwrap());
    assert!(user.change_state(2).is_err());
    user.state = 2;
    assert!(!user.change_state(0).unwrap());
    assert!(user.change_state(4).is_err());
    assert!(user.change_state(3).unwrap());
    assert!(user.change_state(4).unwrap());
    user.state = 5;
    assert!(user.change_state(6).unwrap());
    assert!(user.change_state(7).is_err());
}
#[test]
fn rating_distribution_always_spans_a_range() {
    // A single bucket would make lazer's RatingDistributionGraph divide by zero.
    let one = matchmaking::rating_distribution(&[1500.0, 1510.0]);
    assert_eq!(one.into_iter().collect::<Vec<_>>(), vec![(1500, 2), (1525, 0)]);
    let two = matchmaking::rating_distribution(&[1480.0, 1530.0]);
    assert_eq!(two.into_iter().collect::<Vec<_>>(), vec![(1475, 1), (1525, 1)]);
    assert!(matchmaking::rating_distribution(&[]).is_empty());
}
#[tokio::test]
async fn ready_load_and_leave_edges() {
    let app = app();
    let mut room = room();
    join(&app, &mut room, 1, "secret").unwrap();
    join(&app, &mut room, 2, "secret").unwrap();
    for user in &mut room.users {
        user.change_state(1).unwrap();
    }
    start(&app, &mut room).unwrap();
    assert_eq!(room.state, 1);
    assert!(room.users.iter().all(|u| u.state == 2));
    room.users[0].change_state(3).unwrap();
    room.users[0].change_state(4).unwrap();
    leave(&app, &mut room, 2, false);
    assert_eq!(room.state, 2);
    assert_eq!(room.users[0].state, 5);
    join(&app, &mut room, 2, "secret").unwrap();
    leave(&app, &mut room, 1, false);
    assert_eq!(room.host, 2);
}
#[tokio::test]
async fn results_ready_without_score_submissions() {
    // lazer skips submission for plays without hits; the room must still reach results.
    let app = app();
    let mut room = room();
    join(&app, &mut room, 1, "secret").unwrap();
    join(&app, &mut room, 2, "secret").unwrap();
    for user in &mut room.users {
        user.change_state(1).unwrap();
    }
    start(&app, &mut room).unwrap();
    for user in &mut room.users {
        user.change_state(3).unwrap();
        user.change_state(4).unwrap();
    }
    update_gameplay(&app, &mut room);
    assert_eq!(room.state, 2);
    for user in &mut room.users {
        user.change_state(6).unwrap();
    }
    update_gameplay(&app, &mut room);
    assert_eq!(room.state, 0);
    assert!(room.users.iter().all(|u| u.state == 7));
    assert_eq!(room.results_item, None);
}
#[test]
fn round_robin_interleaves_owners_and_preserves_first_round_order() {
    let mut room = room();
    room.settings.queue = 2;
    room.playlist = vec![item(1, 1), item(2, 1), item(3, 2), item(4, 2), item(5, 3)];
    room.reorder();
    let mut items = room.playlist.clone();
    items.sort_by_key(|i| i.order);
    assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), [1, 3, 5, 2, 4]);
    room.playlist[0].expired = true;
    room.reorder();
    assert_eq!(room.settings.item, 3);
}

#[test]
fn matchmaking_and_ranked_states_preserve_union_and_dictionary_wrappers() {
    let mut room = room();
    room.settings.kind = 4;
    room.matchmaking = Some(model::Matchmaking {
        pool: 1,
        stage: 2,
        round: 1,
        players: [(1, model::RankedUser::new(1500)), (2, model::RankedUser::new(1500))].into(),
        cards: Default::default(),
        drawn: Default::default(),
        active: 1,
        rated: true,
        winner: None,
        selections: Default::default(),
        discarded: Default::default(),
        accepted: Default::default(),
    });
    let mut w = Writer::new();
    room.write_match(&mut w);
    let mut r = super::super::msgpack::Reader::new(&w.buf);
    assert_eq!(r.array_len().unwrap(), 2);
    assert_eq!(r.int().unwrap(), 2);
    assert_eq!(r.array_len().unwrap(), 7);
    assert_eq!(r.int().unwrap(), 2);
    assert_eq!(r.int().unwrap(), 1);
    assert_eq!(r.float().unwrap(), 0.5);
    r.skip().unwrap();
    assert_eq!(r.int().unwrap(), 1);
    assert_eq!(r.float().unwrap(), 3.5);
    assert!(r.nil().unwrap());
    assert_eq!(r.pos(), w.buf.len());
    room.settings.kind = 3;
    let mut w = Writer::new();
    room.write_match(&mut w);
    let mut r = super::super::msgpack::Reader::new(&w.buf);
    assert_eq!(r.array_len().unwrap(), 2);
    assert_eq!(r.int().unwrap(), 1);
    assert_eq!(r.array_len().unwrap(), 6);
    assert_eq!(r.int().unwrap(), 2);
    assert_eq!(r.int().unwrap(), 1);
    r.skip().unwrap();
    assert_eq!(r.int().unwrap(), 1);
    assert_eq!(r.array_len().unwrap(), 1);
    r.skip().unwrap();
    assert_eq!(r.int().unwrap(), 1);
    assert_eq!(r.pos(), w.buf.len());
}
