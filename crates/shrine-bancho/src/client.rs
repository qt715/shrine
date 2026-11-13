//! Decoding of packets sent by the client.

use crate::types::{MatchData, Message, Status};
use crate::{ClientPacketId, RawPacket, Reader, Result};

#[derive(Debug, Clone, PartialEq)]
pub enum ClientPacket {
    ChangeAction(Status),
    SendPublicMessage(Message),
    Logout,
    RequestStatusUpdate,
    Ping,
    StartSpectating(i32),
    StopSpectating,
    /// Raw replay frame bundle, forwarded verbatim to spectators.
    SpectateFrames(Vec<u8>),
    ErrorReport(String),
    CantSpectate,
    SendPrivateMessage(Message),
    PartLobby,
    JoinLobby,
    CreateMatch(MatchData),
    JoinMatch {
        id: i32,
        password: String,
    },
    PartMatch,
    MatchChangeSlot(i32),
    MatchReady,
    MatchLock(i32),
    MatchChangeSettings(MatchData),
    MatchStart,
    /// Raw score frame; the server rewrites the slot byte before relaying.
    MatchScoreUpdate(Vec<u8>),
    MatchComplete,
    MatchChangeMods(i32),
    MatchLoadComplete,
    MatchNoBeatmap,
    MatchNotReady,
    MatchFailed,
    MatchHasBeatmap,
    MatchSkipRequest,
    ChannelJoin(String),
    BeatmapInfoRequest,
    MatchTransferHost(i32),
    FriendAdd(i32),
    FriendRemove(i32),
    MatchChangeTeam,
    ChannelPart(String),
    ReceiveUpdates(i32),
    SetAwayMessage(Message),
    IrcOnly,
    UserStatsRequest(Vec<i32>),
    MatchInvite(i32),
    MatchChangePassword(MatchData),
    TournamentMatchInfoRequest(i32),
    UserPresenceRequest(Vec<i32>),
    UserPresenceRequestAll,
    ToggleBlockNonFriendDms(bool),
    TournamentJoinMatchChannel(i32),
    TournamentLeaveMatchChannel(i32),
}

impl ClientPacket {
    /// Decodes one framed packet. Unknown ids yield `Ok(None)`.
    pub fn decode(raw: &RawPacket<'_>) -> Result<Option<Self>> {
        use ClientPacket as P;
        use ClientPacketId as Id;
        let Ok(id) = Id::try_from(raw.id) else {
            return Ok(None);
        };
        let r = &mut Reader::new(raw.payload);
        let packet = match id {
            Id::ChangeAction => P::ChangeAction(Status::read(r)?),
            Id::SendPublicMessage => P::SendPublicMessage(Message::read(r)?),
            Id::Logout => P::Logout,
            Id::RequestStatusUpdate => P::RequestStatusUpdate,
            Id::Ping => P::Ping,
            Id::StartSpectating => P::StartSpectating(r.i32()?),
            Id::StopSpectating => P::StopSpectating,
            Id::SpectateFrames => P::SpectateFrames(raw.payload.to_vec()),
            Id::ErrorReport => P::ErrorReport(r.string()?),
            Id::CantSpectate => P::CantSpectate,
            Id::SendPrivateMessage => P::SendPrivateMessage(Message::read(r)?),
            Id::PartLobby => P::PartLobby,
            Id::JoinLobby => P::JoinLobby,
            Id::CreateMatch => P::CreateMatch(MatchData::read(r)?),
            Id::JoinMatch => P::JoinMatch { id: r.i32()?, password: r.string()? },
            Id::PartMatch => P::PartMatch,
            Id::MatchChangeSlot => P::MatchChangeSlot(r.i32()?),
            Id::MatchReady => P::MatchReady,
            Id::MatchLock => P::MatchLock(r.i32()?),
            Id::MatchChangeSettings => P::MatchChangeSettings(MatchData::read(r)?),
            Id::MatchStart => P::MatchStart,
            Id::MatchScoreUpdate => P::MatchScoreUpdate(raw.payload.to_vec()),
            Id::MatchComplete => P::MatchComplete,
            Id::MatchChangeMods => P::MatchChangeMods(r.i32()?),
            Id::MatchLoadComplete => P::MatchLoadComplete,
            Id::MatchNoBeatmap => P::MatchNoBeatmap,
            Id::MatchNotReady => P::MatchNotReady,
            Id::MatchFailed => P::MatchFailed,
            Id::MatchHasBeatmap => P::MatchHasBeatmap,
            Id::MatchSkipRequest => P::MatchSkipRequest,
            Id::ChannelJoin => P::ChannelJoin(r.string()?),
            Id::BeatmapInfoRequest => P::BeatmapInfoRequest,
            Id::MatchTransferHost => P::MatchTransferHost(r.i32()?),
            Id::FriendAdd => P::FriendAdd(r.i32()?),
            Id::FriendRemove => P::FriendRemove(r.i32()?),
            Id::MatchChangeTeam => P::MatchChangeTeam,
            Id::ChannelPart => P::ChannelPart(r.string()?),
            Id::ReceiveUpdates => P::ReceiveUpdates(r.i32()?),
            Id::SetAwayMessage => P::SetAwayMessage(Message::read(r)?),
            Id::IrcOnly => P::IrcOnly,
            Id::UserStatsRequest => P::UserStatsRequest(r.i32_list()?),
            Id::MatchInvite => P::MatchInvite(r.i32()?),
            Id::MatchChangePassword => P::MatchChangePassword(MatchData::read(r)?),
            Id::TournamentMatchInfoRequest => P::TournamentMatchInfoRequest(r.i32()?),
            Id::UserPresenceRequest => P::UserPresenceRequest(r.i32_list()?),
            Id::UserPresenceRequestAll => P::UserPresenceRequestAll,
            Id::ToggleBlockNonFriendDms => P::ToggleBlockNonFriendDms(r.i32()? != 0),
            Id::TournamentJoinMatchChannel => P::TournamentJoinMatchChannel(r.i32()?),
            Id::TournamentLeaveMatchChannel => P::TournamentLeaveMatchChannel(r.i32()?),
        };
        Ok(Some(packet))
    }
}

/// The plaintext login body sent with the first request (no `osu-token`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRequest {
    pub username: String,
    pub password_md5: String,
    pub osu_version: String,
    pub utc_offset: i8,
    pub display_city: bool,
    pub client_hashes: ClientHashes,
    pub block_non_friend_pms: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClientHashes {
    pub osu_path_md5: String,
    pub adapters: String,
    pub adapters_md5: String,
    pub uninstall_md5: String,
    pub disk_signature_md5: String,
}

impl LoginRequest {
    /// Parses `username\npassword_md5\nversion|utc|city|hashes|pm_private\n`.
    pub fn parse(body: &str) -> Option<Self> {
        let mut lines = body.lines();
        let username = lines.next()?.trim().to_owned();
        let password_md5 = lines.next()?.trim().to_ascii_lowercase();
        let info = lines.next()?;
        let mut fields = info.split('|');
        let osu_version = fields.next()?.to_owned();
        let utc_offset = fields.next()?.trim().parse::<i32>().ok()?.clamp(-24, 24) as i8;
        let display_city = fields.next()? == "1";
        let hashes = fields.next()?;
        let block_non_friend_pms = fields.next().is_some_and(|v| v.trim() == "1");
        let mut h = hashes.trim_end_matches(':').split(':');
        let client_hashes = ClientHashes {
            osu_path_md5: h.next().unwrap_or_default().to_owned(),
            adapters: h.next().unwrap_or_default().to_owned(),
            adapters_md5: h.next().unwrap_or_default().to_owned(),
            uninstall_md5: h.next().unwrap_or_default().to_owned(),
            disk_signature_md5: h.next().unwrap_or_default().to_owned(),
        };
        if username.is_empty() || password_md5.len() != 32 || !password_md5.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self { username, password_md5, osu_version, utc_offset, display_city, client_hashes, block_non_friend_pms })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::split_packets;

    #[test]
    fn parses_login_body() {
        let body = "Sylvia\n5f4dcc3b5aa765d61d8327deb882cf99\nb20250107.2cuttingedge|2|0|a:runningunderwine:b:c:d:|1\n";
        let login = LoginRequest::parse(body).unwrap();
        assert_eq!(login.username, "Sylvia");
        assert_eq!(login.osu_version, "b20250107.2cuttingedge");
        assert_eq!(login.utc_offset, 2);
        assert!(!login.display_city);
        assert_eq!(login.client_hashes.adapters, "runningunderwine");
        assert_eq!(login.client_hashes.disk_signature_md5, "d");
        assert!(login.block_non_friend_pms);
    }

    #[test]
    fn rejects_malformed_login() {
        assert!(LoginRequest::parse("only-a-name\n").is_none());
        assert!(LoginRequest::parse("a\nnot-md5\nb1|0|0|::::|0\n").is_none());
    }

    #[test]
    fn decodes_concatenated_packets() {
        // ping + channel join "#osu" + stats request [2, 3]
        let mut data = vec![4, 0, 0, 0, 0, 0, 0];
        data.extend([63, 0, 0, 6, 0, 0, 0, 0x0b, 4, b'#', b'o', b's', b'u']);
        data.extend([85, 0, 0, 10, 0, 0, 0, 2, 0, 2, 0, 0, 0, 3, 0, 0, 0]);
        let packets: Vec<_> = split_packets(&data).map(|p| ClientPacket::decode(&p.unwrap()).unwrap().unwrap()).collect();
        assert_eq!(packets, vec![ClientPacket::Ping, ClientPacket::ChannelJoin("#osu".into()), ClientPacket::UserStatsRequest(vec![2, 3])]);
    }
}
