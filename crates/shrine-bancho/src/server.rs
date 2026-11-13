//! Encoders for packets sent to the client. Each function returns one framed
//! packet; concatenate them to build a response body.

use crate::types::{MatchData, Message};
use crate::{ServerPacketId as Id, Writer};

fn packet(id: Id, body: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    w.packet(id, body);
    w.into_bytes()
}

fn empty(id: Id) -> Vec<u8> {
    packet(id, |_| {})
}

fn int(id: Id, v: i32) -> Vec<u8> {
    packet(id, |w| {
        w.i32(v);
    })
}

fn string(id: Id, v: &str) -> Vec<u8> {
    packet(id, |w| {
        w.string(v);
    })
}

/// Static profile information shown on user panels.
#[derive(Debug, Clone, PartialEq)]
pub struct Presence {
    pub user_id: i32,
    pub username: String,
    pub utc_offset: i8,
    pub country: u8,
    /// Client privilege bits (see [`crate::types::client_privileges`]).
    pub privileges: u8,
    pub mode: u8,
    pub longitude: f32,
    pub latitude: f32,
    pub global_rank: i32,
}

/// Live status plus per-mode statistics.
#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    pub user_id: i32,
    pub action: u8,
    pub info_text: String,
    pub map_md5: String,
    pub mods: u32,
    pub mode: u8,
    pub map_id: i32,
    pub ranked_score: i64,
    /// 0.0 ..= 1.0
    pub accuracy: f32,
    pub playcount: i32,
    pub total_score: i64,
    pub global_rank: i32,
    pub pp: u16,
}

pub fn login_reply(user_id_or_code: i32) -> Vec<u8> {
    int(Id::UserId, user_id_or_code)
}

pub fn protocol_version(v: i32) -> Vec<u8> {
    int(Id::ProtocolVersion, v)
}

pub fn privileges(bits: i32) -> Vec<u8> {
    int(Id::Privileges, bits)
}

pub fn notification(text: &str) -> Vec<u8> {
    string(Id::Notification, text)
}

pub fn pong() -> Vec<u8> {
    empty(Id::Pong)
}

pub fn restart(ms: i32) -> Vec<u8> {
    int(Id::Restart, ms)
}

pub fn send_message(m: &Message) -> Vec<u8> {
    packet(Id::SendMessage, |w| m.write(w))
}

pub fn channel_info(name: &str, topic: &str, user_count: i16) -> Vec<u8> {
    packet(Id::ChannelInfo, |w| {
        w.string(name).string(topic).i16(user_count);
    })
}

pub fn channel_info_end() -> Vec<u8> {
    empty(Id::ChannelInfoEnd)
}

pub fn channel_join_success(name: &str) -> Vec<u8> {
    string(Id::ChannelJoinSuccess, name)
}

pub fn channel_kick(name: &str) -> Vec<u8> {
    string(Id::ChannelKick, name)
}

pub fn friends_list(ids: &[i32]) -> Vec<u8> {
    packet(Id::FriendsList, |w| {
        w.i32_list(ids);
    })
}

pub fn silence_end(seconds: i32) -> Vec<u8> {
    int(Id::SilenceEnd, seconds)
}

pub fn main_menu_icon(image_url: &str, click_url: &str) -> Vec<u8> {
    string(Id::MainMenuIcon, &format!("{image_url}|{click_url}"))
}

pub fn user_presence(p: &Presence) -> Vec<u8> {
    packet(Id::UserPresence, |w| {
        w.i32(p.user_id)
            .string(&p.username)
            .u8((i16::from(p.utc_offset) + 24) as u8)
            .u8(p.country)
            .u8(p.privileges | (p.mode.min(3) << 5))
            .f32(p.longitude)
            .f32(p.latitude)
            .i32(p.global_rank);
    })
}

pub fn user_stats(s: &Stats) -> Vec<u8> {
    packet(Id::UserStats, |w| {
        w.i32(s.user_id)
            .u8(s.action)
            .string(&s.info_text)
            .string(&s.map_md5)
            .u32(s.mods)
            .u8(s.mode)
            .i32(s.map_id)
            .i64(s.ranked_score)
            .f32(s.accuracy)
            .i32(s.playcount)
            .i64(s.total_score)
            .i32(s.global_rank)
            .u16(s.pp);
    })
}

pub fn user_logout(user_id: i32) -> Vec<u8> {
    packet(Id::UserLogout, |w| {
        w.i32(user_id).u8(0);
    })
}

pub fn user_presence_bundle(ids: &[i32]) -> Vec<u8> {
    packet(Id::UserPresenceBundle, |w| {
        w.i32_list(ids);
    })
}

pub fn user_dm_blocked(target: &str) -> Vec<u8> {
    packet(Id::UserDmBlocked, |w| {
        Message { recipient: target.to_owned(), ..Message::default() }.write(w);
    })
}

pub fn spectator_joined(user_id: i32) -> Vec<u8> {
    int(Id::SpectatorJoined, user_id)
}

pub fn spectator_left(user_id: i32) -> Vec<u8> {
    int(Id::SpectatorLeft, user_id)
}

pub fn fellow_spectator_joined(user_id: i32) -> Vec<u8> {
    int(Id::FellowSpectatorJoined, user_id)
}

pub fn fellow_spectator_left(user_id: i32) -> Vec<u8> {
    int(Id::FellowSpectatorLeft, user_id)
}

pub fn spectator_cant_spectate(user_id: i32) -> Vec<u8> {
    int(Id::SpectatorCantSpectate, user_id)
}

pub fn spectate_frames(raw: &[u8]) -> Vec<u8> {
    packet(Id::SpectateFrames, |w| {
        w.bytes(raw);
    })
}

pub fn new_match(m: &MatchData) -> Vec<u8> {
    packet(Id::NewMatch, |w| m.write(w, false))
}

pub fn update_match(m: &MatchData, include_password: bool) -> Vec<u8> {
    packet(Id::UpdateMatch, |w| m.write(w, include_password))
}

pub fn dispose_match(id: i32) -> Vec<u8> {
    int(Id::DisposeMatch, id)
}

pub fn match_join_success(m: &MatchData) -> Vec<u8> {
    packet(Id::MatchJoinSuccess, |w| m.write(w, true))
}

pub fn match_join_fail() -> Vec<u8> {
    empty(Id::MatchJoinFail)
}

pub fn match_start(m: &MatchData) -> Vec<u8> {
    packet(Id::MatchStart, |w| m.write(w, true))
}

pub fn match_score_update(raw: &[u8]) -> Vec<u8> {
    packet(Id::MatchScoreUpdate, |w| {
        w.bytes(raw);
    })
}

pub fn match_transfer_host() -> Vec<u8> {
    empty(Id::MatchTransferHost)
}

pub fn match_all_players_loaded() -> Vec<u8> {
    empty(Id::MatchAllPlayersLoaded)
}

pub fn match_player_failed(slot: i32) -> Vec<u8> {
    int(Id::MatchPlayerFailed, slot)
}

pub fn match_complete() -> Vec<u8> {
    empty(Id::MatchComplete)
}

pub fn match_skip() -> Vec<u8> {
    empty(Id::MatchSkip)
}

pub fn match_player_skipped(user_id: i32) -> Vec<u8> {
    int(Id::MatchPlayerSkipped, user_id)
}

pub fn match_invite(m: &Message) -> Vec<u8> {
    packet(Id::MatchInvite, |w| m.write(w))
}

pub fn match_change_password(password: &str) -> Vec<u8> {
    string(Id::MatchChangePassword, password)
}

pub fn match_abort() -> Vec<u8> {
    empty(Id::MatchAbort)
}

pub fn get_attention() -> Vec<u8> {
    empty(Id::GetAttention)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Reader, split_packets};

    #[test]
    fn presence_packs_mode_into_privileges_byte() {
        let p = Presence {
            user_id: 3,
            username: "Shrine".into(),
            utc_offset: -5,
            country: 0,
            privileges: 1 | 4,
            mode: 2,
            longitude: 0.0,
            latitude: 0.0,
            global_rank: 1,
        };
        let bytes = user_presence(&p);
        let raw = split_packets(&bytes).next().unwrap().unwrap();
        assert_eq!(raw.id, Id::UserPresence as u16);
        let mut r = Reader::new(raw.payload);
        assert_eq!(r.i32().unwrap(), 3);
        assert_eq!(r.string().unwrap(), "Shrine");
        assert_eq!(r.u8().unwrap(), 19);
        assert_eq!(r.u8().unwrap(), 0);
        assert_eq!(r.u8().unwrap(), 0b0100_0101);
    }

    #[test]
    fn stats_payload_size_matches_stable() {
        let s = Stats {
            user_id: 1,
            action: 0,
            info_text: String::new(),
            map_md5: String::new(),
            mods: 0,
            mode: 0,
            map_id: 0,
            ranked_score: 0,
            accuracy: 1.0,
            playcount: 0,
            total_score: 0,
            global_rank: 0,
            pp: 0,
        };
        // 4+1+1+1+4+1+4+8+4+4+8+4+2 with two empty strings
        assert_eq!(user_stats(&s).len(), 7 + 46);
    }
}
