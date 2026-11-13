macro_rules! packet_ids {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $value:literal,)* }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(u16)]
        pub enum $name {
            $($variant = $value,)*
        }

        impl TryFrom<u16> for $name {
            type Error = u16;

            fn try_from(value: u16) -> Result<Self, u16> {
                match value {
                    $($value => Ok(Self::$variant),)*
                    other => Err(other),
                }
            }
        }
    };
}

packet_ids! {
    /// Packets sent by the osu!stable client.
    ClientPacketId {
        ChangeAction = 0,
        SendPublicMessage = 1,
        Logout = 2,
        RequestStatusUpdate = 3,
        Ping = 4,
        StartSpectating = 16,
        StopSpectating = 17,
        SpectateFrames = 18,
        ErrorReport = 20,
        CantSpectate = 21,
        SendPrivateMessage = 25,
        PartLobby = 29,
        JoinLobby = 30,
        CreateMatch = 31,
        JoinMatch = 32,
        PartMatch = 33,
        MatchChangeSlot = 38,
        MatchReady = 39,
        MatchLock = 40,
        MatchChangeSettings = 41,
        MatchStart = 44,
        MatchScoreUpdate = 47,
        MatchComplete = 49,
        MatchChangeMods = 51,
        MatchLoadComplete = 52,
        MatchNoBeatmap = 54,
        MatchNotReady = 55,
        MatchFailed = 56,
        MatchHasBeatmap = 59,
        MatchSkipRequest = 60,
        ChannelJoin = 63,
        BeatmapInfoRequest = 68,
        MatchTransferHost = 70,
        FriendAdd = 73,
        FriendRemove = 74,
        MatchChangeTeam = 77,
        ChannelPart = 78,
        ReceiveUpdates = 79,
        SetAwayMessage = 82,
        IrcOnly = 84,
        UserStatsRequest = 85,
        MatchInvite = 87,
        MatchChangePassword = 90,
        TournamentMatchInfoRequest = 93,
        UserPresenceRequest = 97,
        UserPresenceRequestAll = 98,
        ToggleBlockNonFriendDms = 99,
        TournamentJoinMatchChannel = 108,
        TournamentLeaveMatchChannel = 109,
    }
}

packet_ids! {
    /// Packets sent by the server to osu!stable.
    ServerPacketId {
        UserId = 5,
        SendMessage = 7,
        Pong = 8,
        HandleIrcChangeUsername = 9,
        HandleIrcQuit = 10,
        UserStats = 11,
        UserLogout = 12,
        SpectatorJoined = 13,
        SpectatorLeft = 14,
        SpectateFrames = 15,
        VersionUpdate = 19,
        SpectatorCantSpectate = 22,
        GetAttention = 23,
        Notification = 24,
        UpdateMatch = 26,
        NewMatch = 27,
        DisposeMatch = 28,
        ToggleBlockNonFriendDms = 34,
        MatchJoinSuccess = 36,
        MatchJoinFail = 37,
        FellowSpectatorJoined = 42,
        FellowSpectatorLeft = 43,
        AllPlayersLoaded = 45,
        MatchStart = 46,
        MatchScoreUpdate = 48,
        MatchTransferHost = 50,
        MatchAllPlayersLoaded = 53,
        MatchPlayerFailed = 57,
        MatchComplete = 58,
        MatchSkip = 61,
        Unauthorized = 62,
        ChannelJoinSuccess = 64,
        ChannelInfo = 65,
        ChannelKick = 66,
        ChannelAutoJoin = 67,
        BeatmapInfoReply = 69,
        Privileges = 71,
        FriendsList = 72,
        ProtocolVersion = 75,
        MainMenuIcon = 76,
        Monitor = 80,
        MatchPlayerSkipped = 81,
        UserPresence = 83,
        Restart = 86,
        MatchInvite = 88,
        ChannelInfoEnd = 89,
        MatchChangePassword = 91,
        SilenceEnd = 92,
        UserSilenced = 94,
        UserPresenceSingle = 95,
        UserPresenceBundle = 96,
        UserDmBlocked = 100,
        TargetIsSilenced = 101,
        VersionUpdateForced = 102,
        SwitchServer = 103,
        AccountRestricted = 104,
        Rtx = 105,
        MatchAbort = 106,
        SwitchTournamentServer = 107,
    }
}
