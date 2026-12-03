# Shrine: osu!lazer SignalR and multiplayer HTTP contract

This is a source transcription of [ppy/osu](https://github.com/ppy/osu) as of commit `8b7b8da` (November 2026), not an implementation or a claim of a successful live connection. All local citations are relative to that checkout. External citations pin the exact package tags. No game build or runtime test was performed.

## 1. Connection and framing

### Endpoint, negotiation, authentication

- All three URLs are used **as supplied**, not under APIUrl/api/v2: Spectator/OnlineSpectatorClient.cs:26–34, Metadata/OnlineMetadataClient.cs:49–59, Multiplayer/OnlineMultiplayerClient.cs:38–48 (all under osu.Game/Online). With the supplied configuration these are http://osu.<host>/signalr/{spectator,metadata,multiplayer}. HubClientConnector.cs:55–65 calls WithUrl(endpoint); APIAccess.cs:495–496 constructs this same connector for every hub.
- The project pins **Microsoft.AspNetCore.SignalR.Client 10.0.13**, Protocols.MessagePack 10.0.13, Protocols.NewtonsoftJson 10.0.13, **MessagePack 3.1.12** (osu.Game/osu.Game.csproj:28–31). Merely referencing NewtonsoftJson does not select the JSON hub protocol. HubClientConnector.cs:67–70 explicitly adds MessagePack for **every hub**; comments claiming metadata/multiplayer do not use MessagePack in their Online clients are stale.
- Default transport setup sends **POST {endpoint}/negotiate?negotiateVersion=1**, no application form/JSON body. The HTTP negotiation version is independent of the hub protocol version. [HttpConnection.cs:33,439–480](https://github.com/dotnet/aspnetcore/blob/v10.0.13/src/SignalR/clients/csharp/Http.Connections.Client/src/HttpConnection.cs#L439) appends /negotiate, retaining any existing query. SkipNegotiation is not set; [HttpConnectionOptions.cs:56,181](https://github.com/dotnet/aspnetcore/blob/v10.0.13/src/SignalR/clients/csharp/Http.Connections.Client/src/HttpConnectionOptions.cs#L56) enables all transports by default. The response must advertise Binary for the selected transport; WebSockets and LongPolling are viable. Standard SSE only supports Text and is unsuitable for this Binary protocol (HttpConnection.cs:365–425 checks advertised transfer formats).
- A normal negotiation response includes negotiateVersion:1, connectionId, connectionToken, availableTransports with transport and transferFormats. The WebSocket URL is ws://osu.<host>/signalr/<hub>?id=<connectionToken> (wss for https). Long polling uses GET {endpoint}?id=..., POST there to send, DELETE there to disconnect. These are transport operations, not individual hub-method HTTP routes.
- **Important correction: native .NET WebSockets use Authorization: Bearer <token>, not access_token in the query.** Only browser WebSockets use access_token because browsers cannot set headers. Verified [WebSocketsTransport.cs:235–258](https://github.com/dotnet/aspnetcore/blob/v10.0.13/src/SignalR/clients/csharp/Http.Connections.Client/src/Internal/WebSocketsTransport.cs#L235). HTTP negotiation/poll/send requests use the bearer header via [AccessTokenHttpMessageHandler.cs:25–75](https://github.com/dotnet/aspnetcore/blob/v10.0.13/src/SignalR/clients/csharp/Http.Connections.Client/src/Internal/AccessTokenHttpMessageHandler.cs#L25). The token comes from API.AccessToken at request time. Headers **X-Osu-Version-Hash** and **X-Client-Session-ID** (API.SessionIdentifier.ToString()) are configured at HubClientConnector.cs:19–20,62–64 and copied into native WebSocket requests (WebSocketsTransport.cs:111–126). Authentication, version acceptance, and session enforcement are server policies; their exact server implementation is UNVERIFIED in this client-only checkout. Never log bearer tokens.

### Protocol and timeout

[MessagePackHubProtocol.cs:22–33,54–56](https://github.com/dotnet/aspnetcore/blob/v10.0.13/src/SignalR/common/Protocols.MessagePack/src/Protocol/MessagePackHubProtocol.cs#L22) names the protocol messagepack and declares version **2**. However [HubConnection.cs:498–527](https://github.com/dotnet/aspnetcore/blob/v10.0.13/src/SignalR/clients/csharp/Client.Core/src/HubConnection.cs#L498) deliberately downgrades the handshake to **version 1 when stateful reconnect is not enabled**, as here. Initial client bytes are UTF-8 JSON **{"protocol":"messagepack","version":1} followed by byte 1e**; server success is **{} followed by 1e**. This handshake is JSON even on a Binary transport. No stateful reconnect/Ack/Sequence negotiation is enabled by this connector.

[HubConnection.cs:47–57](https://github.com/dotnet/aspnetcore/blob/v10.0.13/src/SignalR/clients/csharp/Client.Core/src/HubConnection.cs#L47): server timeout 30 seconds, client keepalive 15 seconds, handshake timeout 15 seconds. The game does not override these. Send periodic hub Ping messages before 30 seconds of server silence (15 seconds is conventional), and accept client Pings. LongPolling has separate transport polling semantics; UNVERIFIED here whether every long-poll-specific timeout path suppresses the hub timeout.

osu.Game/Online/SignalRUnionWorkaroundResolver.cs:21–22,41–62 configures MessagePackSerializerOptions.Standard.WithResolver(new SignalRUnionWorkaroundResolver()). No LZ4/compression setting is enabled. Resolver first redirects the concrete types in SignalRWorkaroundTypes.cs:24–73 to their declared union base formatter, and also adds base-to-base entries. Redirected serialization/deserialization uses StandardResolver.Options. All other types use StandardResolver.Instance. This replaces SignalR's usual DynamicEnumAsStringResolver/ContractlessStandardResolver; **enums here are numeric**, not strings. The redirected types are exactly the concrete members of the union tables below (including matchmaking queue statuses), not an extra $type JSON property. A search of osu.Game found no SignalRDerivedTypeWorkaroundJsonConverter implementation.

### Retry and unavailable hubs

PersistentEndpointClientConnector.cs:39,54–80,85–155 starts automatically, connects only when API state is Online or RequiresSecondFactorAuth, and disposes connections on Offline/Failing. Attempts run in Task.Run, not synchronously on login/gameplay. Failure (including 404/auth refusal) logs a connecting line and a failure with exception; delay begins at 3000 ms times random [0.75,1.25], multiplies by 1.5, caps the base at 120000 ms (actual randomized delay up to ~150 seconds). It retries indefinitely while API remains online; it is recurring log traffic, not a tight loop. Each attempt rebuilds the connection/token. Closed connections trigger disconnect, delay on exception, and a fresh connect (163–176). No WithAutomaticReconnect is configured. Explicit reconnect resets the delay. A hub refusing connections does not itself block API login or solo gameplay, but disables presence/spectator/multiplayer functionality. A special hub error **Server is shutting down.** causes spectator Begin and multiplayer Create/Join to reconnect and retry (OnlineSpectatorClient.cs:68–81; OnlineMultiplayerClient.cs:114–149). Do not use this string for permanent unavailability. DisconnectRequested ultimately disconnects and logs API out (HubClientConnector.cs:79–82), so do not send it merely to reject an individual operation.

### Binary hub frames

[MessagePackHubProtocolWorker.cs:24–26,425–554](https://github.com/dotnet/aspnetcore/blob/v10.0.13/src/SignalR/common/Protocols.MessagePack/src/Protocol/MessagePackHubProtocolWorker.cs#L425) and [BinaryMessageFormatter.cs:24–42](https://github.com/dotnet/aspnetcore/blob/v10.0.13/src/SignalR/common/Shared/BinaryMessageFormatter.cs#L24): every MessagePack message has a **base-128 unsigned varint byte-length prefix**, low 7 bits per byte, high bit continuation; length excludes the prefix. Multiple frames can share one transport payload; a frame can span transport reads.

|Kind|MessagePack array (after prefix)|
|---|---|
|Invocation|[1, headersMap, invocationIdOrNil, targetString, argumentsArray, streamIdsArray]|
|Completion, Task success|[3, headersMap, invocationId, 2]|
|Completion, Task<T> success|[3, headersMap, invocationId, 3, result]|
|Completion, failure|[3, headersMap, invocationId, 1, errorString]|
|Ping|[6]|
|Close|[7, errorOrNil, allowReconnectBool]|

The client writer **always writes six Invocation elements and streamIds**, empty [] here. Its parser also accepts old five-element invocations. SendAsync has nil invocationId (do not reply); InvokeAsync has a string id and requires exactly one correlated Completion, including for Task methods without results. Client callbacks in the interfaces below return Task but are registered with On handlers for notifications; ordinarily send them with nil invocationId, not a server RPC awaiting a value. There is no application stream parameter in the requested hub interfaces.

## 2. RPC method inventories

Every method below is a SignalR target on its hub endpoint, **not an HTTP request path**. Parameters are positional MessagePack values in declaration order, no form/query/JSON body. Task means a void Completion when invoked with an id; Task<T> means a result Completion of T. All callback interfaces inherit DisconnectRequested() and ServerShuttingDown(), both Task (osu.Game/Online/IStatefulUserHubClient.cs:28,41).

### IStatefulUserHubClient

|Exact C# signature|Source|
|---|---|
|`Task DisconnectRequested();`|`osu.Game/Online/IStatefulUserHubClient.cs:28`|
|`Task ServerShuttingDown();`|`osu.Game/Online/IStatefulUserHubClient.cs:41`|

### Spectator/ISpectatorServer

|Exact C# signature|Source|
|---|---|
|`Task BeginPlaySession(long? scoreToken, SpectatorState state);`|`osu.Game/Online/Spectator/ISpectatorServer.cs:22`|
|`Task SendFrameData(FrameDataBundle data);`|`osu.Game/Online/Spectator/ISpectatorServer.cs:29`|
|`Task EndPlaySession(SpectatorState state);`|`osu.Game/Online/Spectator/ISpectatorServer.cs:36`|
|`Task BeginPlaySessionV2(long? scoreToken, SpectatorState state);`|`osu.Game/Online/Spectator/ISpectatorServer.cs:47`|
|`Task SendFrameDataV2(long? scoreToken, FrameDataBundle data);`|`osu.Game/Online/Spectator/ISpectatorServer.cs:54`|
|`Task EndPlaySessionV2(long? scoreToken, SpectatedUserState finalState);`|`osu.Game/Online/Spectator/ISpectatorServer.cs:61`|
|`Task StartWatchingUser(int userId);`|`osu.Game/Online/Spectator/ISpectatorServer.cs:70`|
|`Task EndWatchingUser(int userId);`|`osu.Game/Online/Spectator/ISpectatorServer.cs:76`|

### Spectator/ISpectatorClient

|Exact C# signature|Source|
|---|---|
|`Task UserBeganPlaying(int userId, SpectatorState state);`|`osu.Game/Online/Spectator/ISpectatorClient.cs:18`|
|`Task UserFinishedPlaying(int userId, SpectatorState state);`|`osu.Game/Online/Spectator/ISpectatorClient.cs:25`|
|`Task UserSentFrames(int userId, FrameDataBundle data);`|`osu.Game/Online/Spectator/ISpectatorClient.cs:32`|
|`Task UserScoreProcessed(int userId, long scoreId);`|`osu.Game/Online/Spectator/ISpectatorClient.cs:39`|
|`Task UserStartedWatching(SpectatorUser[] user);`|`osu.Game/Online/Spectator/ISpectatorClient.cs:45`|
|`Task UserEndedWatching(int userId);`|`osu.Game/Online/Spectator/ISpectatorClient.cs:51`|

### Metadata/IMetadataServer

|Exact C# signature|Source|
|---|---|
|`Task<BeatmapUpdates> GetChangesSince(int queueId);`|`osu.Game/Online/Metadata/IMetadataServer.cs:25`|
|`Task UpdateActivity(UserActivity? activity);`|`osu.Game/Online/Metadata/IMetadataServer.cs:30`|
|`Task UpdateStatus(UserStatus? status);`|`osu.Game/Online/Metadata/IMetadataServer.cs:35`|
|`Task BeginWatchingUserPresence();`|`osu.Game/Online/Metadata/IMetadataServer.cs:40`|
|`Task EndWatchingUserPresence();`|`osu.Game/Online/Metadata/IMetadataServer.cs:45`|
|`Task<MultiplayerPlaylistItemStats[]> BeginWatchingMultiplayerRoom(long id);`|`osu.Game/Online/Metadata/IMetadataServer.cs:50`|
|`Task EndWatchingMultiplayerRoom(long id);`|`osu.Game/Online/Metadata/IMetadataServer.cs:55`|
|`Task RefreshFriends();`|`osu.Game/Online/Metadata/IMetadataServer.cs:60`|

### Metadata/IMetadataClient

|Exact C# signature|Source|
|---|---|
|`Task BeatmapSetsUpdated(BeatmapUpdates updates);`|`osu.Game/Online/Metadata/IMetadataClient.cs:17`|
|`Task UserPresenceUpdated(int userId, UserPresence? status);`|`osu.Game/Online/Metadata/IMetadataClient.cs:22`|
|`Task FriendPresenceUpdated(int userId, UserPresence? presence);`|`osu.Game/Online/Metadata/IMetadataClient.cs:27`|
|`Task DailyChallengeUpdated(DailyChallengeInfo? info);`|`osu.Game/Online/Metadata/IMetadataClient.cs:33`|
|`Task MultiplayerRoomScoreSet(MultiplayerRoomScoreSetEvent roomScoreSetEvent);`|`osu.Game/Online/Metadata/IMetadataClient.cs:39`|

### Multiplayer/IMultiplayerLoungeServer

|Exact C# signature|Source|
|---|---|
|`Task<MultiplayerRoom> CreateRoom(MultiplayerRoom room);`|`osu.Game/Online/Multiplayer/IMultiplayerLoungeServer.cs:18`|
|`Task<MultiplayerRoom> JoinRoom(long roomId);`|`osu.Game/Online/Multiplayer/IMultiplayerLoungeServer.cs:26`|
|`Task<MultiplayerRoom> JoinRoomWithPassword(long roomId, string password);`|`osu.Game/Online/Multiplayer/IMultiplayerLoungeServer.cs:35`|

### Multiplayer/IMultiplayerRoomServer

|Exact C# signature|Source|
|---|---|
|`Task LeaveRoom();`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:19`|
|`Task TransferHost(int userId);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:27`|
|`Task KickUser(int userId);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:35`|
|`Task ChangeSettings(MultiplayerRoomSettings settings);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:43`|
|`Task ChangeState(MultiplayerUserState newState);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:51`|
|`Task ChangeBeatmapAvailability(BeatmapAvailability newBeatmapAvailability);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:57`|
|`Task ChangeUserStyle(int? beatmapId, int? rulesetId);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:64`|
|`Task ChangeUserMods(IEnumerable<APIMod> newMods);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:70`|
|`Task SendMatchRequest(MatchUserRequest request);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:76`|
|`Task StartMatch();`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:84`|
|`Task AbortMatch();`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:89`|
|`Task AbortGameplay();`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:94`|
|`Task AddPlaylistItem(MultiplayerPlaylistItem item);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:100`|
|`Task EditPlaylistItem(MultiplayerPlaylistItem item);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:106`|
|`Task RemovePlaylistItem(long playlistItemId);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:112`|
|`Task VoteToSkipIntro();`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:117`|
|`Task InvitePlayer(int userId);`|`osu.Game/Online/Multiplayer/IMultiplayerRoomServer.cs:125`|

### Multiplayer/IMultiplayerClient

|Exact C# signature|Source|
|---|---|
|`Task RoomStateChanged(MultiplayerRoomState state);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:22`|
|`Task UserJoined(MultiplayerRoomUser user);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:28`|
|`Task UserLeft(MultiplayerRoomUser user);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:34`|
|`Task UserKicked(MultiplayerRoomUser user);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:43`|
|`Task Invited(int invitedBy, long roomID, string password);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:51`|
|`Task HostChanged(int userId);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:57`|
|`Task SettingsChanged(MultiplayerRoomSettings newSettings);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:63`|
|`Task UserStateChanged(int userId, MultiplayerUserState state);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:70`|
|`Task MatchUserStateChanged(int userId, MatchUserState state);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:77`|
|`Task MatchRoomStateChanged(MatchRoomState state);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:83`|
|`Task MatchEvent(MatchServerEvent e);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:89`|
|`Task UserBeatmapAvailabilityChanged(int userId, BeatmapAvailability beatmapAvailability);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:96`|
|`Task UserStyleChanged(int userId, int? beatmapId, int? rulesetId);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:104`|
|`Task UserModsChanged(int userId, IEnumerable<APIMod> mods);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:111`|
|`Task LoadRequested();`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:116`|
|`Task GameplayStarted();`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:122`|
|`Task GameplayAborted(GameplayAbortReason reason);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:128`|
|`Task ResultsReady();`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:133`|
|`Task PlaylistItemAdded(MultiplayerPlaylistItem item);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:139`|
|`Task PlaylistItemRemoved(long playlistItemId);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:145`|
|`Task PlaylistItemChanged(MultiplayerPlaylistItem item);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:151`|
|`Task UserVotedToSkipIntro(int userId, bool voted);`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:156`|
|`Task VoteToSkipIntroPassed();`|`osu.Game/Online/Multiplayer/IMultiplayerClient.cs:161`|

### Matchmaking/IMatchmakingServer

|Exact C# signature|Source|
|---|---|
|`Task<MatchmakingPool[]> GetMatchmakingPoolsOfType(MatchmakingPoolType type);`|`osu.Game/Online/Matchmaking/IMatchmakingServer.cs:16`|
|`Task<MatchmakingJoinLobbyResponse> MatchmakingJoinLobbyWithParams(MatchmakingJoinLobbyRequest request);`|`osu.Game/Online/Matchmaking/IMatchmakingServer.cs:21`|
|`Task MatchmakingLeaveLobby();`|`osu.Game/Online/Matchmaking/IMatchmakingServer.cs:26`|
|`Task MatchmakingJoinQueue(int poolId);`|`osu.Game/Online/Matchmaking/IMatchmakingServer.cs:31`|
|`Task MatchmakingLeaveQueue();`|`osu.Game/Online/Matchmaking/IMatchmakingServer.cs:36`|
|`Task MatchmakingAcceptInvitation();`|`osu.Game/Online/Matchmaking/IMatchmakingServer.cs:41`|
|`Task<MatchmakingIssueDuelResponse> MatchmakingIssueDuel(MatchmakingIssueDuelRequest request);`|`osu.Game/Online/Matchmaking/IMatchmakingServer.cs:47`|
|`Task<MatchmakingAcceptDuelResponse> MatchmakingAcceptDuel(MatchmakingAcceptDuelRequest request);`|`osu.Game/Online/Matchmaking/IMatchmakingServer.cs:53`|
|`Task MatchmakingDeclineInvitation();`|`osu.Game/Online/Matchmaking/IMatchmakingServer.cs:58`|
|`Task MatchmakingToggleSelection(long playlistItemId);`|`osu.Game/Online/Matchmaking/IMatchmakingServer.cs:64`|
|`Task MatchmakingSkipToNextStage();`|`osu.Game/Online/Matchmaking/IMatchmakingServer.cs:69`|

### Matchmaking/IMatchmakingClient

|Exact C# signature|Source|
|---|---|
|`Task MatchmakingQueueJoined();`|`osu.Game/Online/Matchmaking/IMatchmakingClient.cs:14`|
|`Task MatchmakingQueueLeft();`|`osu.Game/Online/Matchmaking/IMatchmakingClient.cs:19`|
|`Task MatchmakingRoomInvited();`|`osu.Game/Online/Matchmaking/IMatchmakingClient.cs:31`|
|`Task MatchmakingRoomInvitedWithParams(MatchmakingRoomInvitationParams invitation);`|`osu.Game/Online/Matchmaking/IMatchmakingClient.cs:39`|
|`Task MatchmakingDuelIssued(MatchmakingDuelIssuedParams issue);`|`osu.Game/Online/Matchmaking/IMatchmakingClient.cs:45`|
|`Task MatchmakingRoomReady(long roomId, string password);`|`osu.Game/Online/Matchmaking/IMatchmakingClient.cs:50`|
|`Task MatchmakingLobbyStatusChanged(MatchmakingLobbyStatus status);`|`osu.Game/Online/Matchmaking/IMatchmakingClient.cs:55`|
|`Task MatchmakingQueueStatusChanged(MatchmakingQueueStatus status);`|`osu.Game/Online/Matchmaking/IMatchmakingClient.cs:60`|
|`Task MatchmakingItemSelected(int userId, long playlistItemId);`|`osu.Game/Online/Matchmaking/IMatchmakingClient.cs:67`|
|`Task MatchmakingItemDeselected(int userId, long playlistItemId);`|`osu.Game/Online/Matchmaking/IMatchmakingClient.cs:74`|

### RankedPlay/IRankedPlayServer

|Exact C# signature|Source|
|---|---|
|`Task DiscardCards(RankedPlayCardItem[] cards);`|`osu.Game/Online/RankedPlay/IRankedPlayServer.cs:14`|
|`Task PlayCard(RankedPlayCardItem card);`|`osu.Game/Online/RankedPlay/IRankedPlayServer.cs:20`|

### RankedPlay/IRankedPlayClient

|Exact C# signature|Source|
|---|---|
|`Task RankedPlayCardAdded(int userId, RankedPlayCardItem card);`|`osu.Game/Online/RankedPlay/IRankedPlayClient.cs:17`|
|`Task RankedPlayCardRemoved(int userId, RankedPlayCardItem card);`|`osu.Game/Online/RankedPlay/IRankedPlayClient.cs:24`|
|`Task RankedPlayCardRevealed(RankedPlayCardItem card, MultiplayerPlaylistItem item);`|`osu.Game/Online/RankedPlay/IRankedPlayClient.cs:31`|
|`Task RankedPlayCardPlayed(RankedPlayCardItem card);`|`osu.Game/Online/RankedPlay/IRankedPlayClient.cs:37`|

IMultiplayerServer inherits both IMultiplayerLoungeServer and IMultiplayerRoomServer (osu.Game/Online/Multiplayer/IMultiplayerServer.cs:9). In addition, OnlineMultiplayerClient binds the matchmaking/ranked-play methods tabulated above on the **same multiplayer connection** (OnlineMultiplayerClient.cs:80–96,339–455). Obsolete MatchmakingRoomInvited() remains in the interface but is **not bound** by this client; use MatchmakingRoomInvitedWithParams instead. The V1 spectator methods remain in the interface but **this checkout calls V2**.

### Calls on connection and awaited results

- **Spectator:** restores StartWatchingUser subscriptions and, if already playing, resends BeginPlaySessionV2 on reconnection (SpectatorClient.cs:107–125). Normal solo begin awaits InvokeAsync BeginPlaySessionV2(scoreToken,state); failure clears recording state (202–242). Frame batches use SendAsync SendFrameDataV2(scoreToken,bundle), no Completion; EndPlaySessionV2(scoreToken,finalState) uses InvokeAsync and therefore requires void Completion (OnlineSpectatorClient.cs:56–123). Start/EndWatchingUser are also InvokeAsync. No unconditional Begin call just from connecting.
- **Metadata:** on successful connection, if presence is currently watched calls BeginWatchingUserPresence(); for non-guest sends UpdateActivity(current-or-null), UpdateStatus(current); if persisted queue id >= 0, loops **awaiting GetChangesSince(queueId)** until returned BeatmapSetIDs.Length==0 (OnlineMetadataClient.cs:105–163). Return a non-null BeatmapUpdates and non-null empty ids to terminate. Updates to status/activity invoke server methods and require void Completion even though the surrounding caller FireAndForget's the task (189–215). BeginWatchingUserPresence returns **Task, not a presence list**. Deliver presence via UserPresenceUpdated/FriendPresenceUpdated callbacks. BeginWatchingMultiplayerRoom(id) awaits **MultiplayerPlaylistItemStats[]**, not a Room; EndWatchingMultiplayerRoom and RefreshFriends also await void Completion (272–303). On disconnect clears presences, room watches, and daily challenge (107–116).
- **Multiplayer:** no automatic lounge registration/JoinRoom call on connection; it binds callbacks and IsConnected (OnlineMultiplayerClient.cs:52–100). CreateRoom awaits MultiplayerRoom; normal join always invokes **JoinRoomWithPassword(id,password-or-empty)** even without a password, not JoinRoom (103–149). Every listed in-room method uses InvokeAsync and expects void Completion (153–336); SendMatchRequest's name does not imply SendAsync. Disconnect causes LeaveRoom/local cleanup (MultiplayerClient.cs:217–225).

## 3. MessagePack schema rules and safety

All listed game [MessagePackObject] models use **integer [Key(n)]** and therefore encode as **arrays**, not maps with PascalCase or JSON names. Each table below retains the exact C# declaration, including type, nullable annotations, and initializer. Omitted numeric/bool slots are not JSON-style required-property violations, but an array must preserve positional holes with nil (never shift indexes). Short-array/default/constructor behavior is formatter-dependent: do not rely on omission for non-null collections; emit all documented fields. Explicit nil for non-null value types is invalid; nullable value types/reference unions use nil. Reference-type nullability annotations and C# required are not JsonRequired. No JsonRequired/Required.Always appears in the requested Room/Spectator/Metadata/Multiplayer models. For HTTP Newtonsoft models, missing non-nullable value types default normally; explicit null is different.

Union values encode **[unionId, concreteArray]**, or nil, not maps. Derived members include inherited numbered slots. Base types can themselves have union attributes; the tables distinguish those from concrete payload members. Enum fields and dictionary enum keys encode numeric integers. Dictionary fields encode MessagePack maps except **APIMod.Settings**, whose custom formatter is a crucial exception below.

TimeSpan is signed .NET ticks (100 ns). DateTimeOffset is **[timestamp-extension of local wall-clock ticks interpreted as UTC, offsetMinutes(int16)]**, NOT an ISO string or a Unix-millisecond integer, and not simply a UTC timestamp when offset is nonzero. Guid is a 36-character hyphenated string. Verified exact library [StandardClassLibraryFormatter.cs:229–315](https://github.com/MessagePack-CSharp/MessagePack-CSharp/blob/v3.1.12/src/MessagePack/Formatters/StandardClassLibraryFormatter.cs#L229). Prefer offset 0 for server-generated ReceivedTime.

### APIMod.Settings: nonstandard sequence, do not use a normal map

osu.Game/Online/API/ModSettingsDictionaryFormatter.cs:15–44 writes **array header = dictionary entry count**, then **two values per entry: key string, primitive value**. The reader likewise reads count, then consumes count key/value pairs. Thus for {speed_change:1.5}, the bytes start **91 ac 73 70 65 65 64 5f 63 68 61 6e 67 65 cb 3f f8 00 00 00 00 00 00**: nominal array length one but two values consumed by the custom formatter. This is intentionally reported exactly as source, not corrected to a map or a length-two array. General-purpose MessagePack tree decoders will lose alignment for non-empty settings unless they model this custom reader. Empty settings are 90. Null serialization returns without writing any value (line 17), so never send null Settings; do not replace this quirk with ordinary maps. Values pass through GetUnderlyingSettingValue and PrimitiveObjectFormatter (19–28). APIMod's JSON representation remains {"acronym":"DT","settings":{"speed_change":1.5}}; these JSON names are NOT MessagePack keys (APIMod.cs:20–27). Settings JSON is omitted when empty (48).

### Null/default values that cause consumer failures

- SpectatorState.Mods must be non-null (NotNull and SequenceEqual at SpectatorState.cs:26–41); MaximumStatistics should be an actual map. SpectatorScoreProcessor.cs:123 enumerates mods and :159–160 uses header Statistics and state MaximumStatistics.
- FrameDataBundle.Frames must be a list: SpectatorClient.cs:161–166 immediately reads Count and indexes the last frame. Header should be non-null for non-empty frames; it is assigned to the last replay frame. ReceivedTime is documented as server receipt time, not gameplay Time (FrameHeader.cs:55–59).
- Metadata BeatmapUpdates.BeatmapSetIDs must be an array: OnlineMetadataClient.cs:143–151,168 dereferences Length. UserPresence nullable outer value and nullable Status are deliberately accepted: missing/null Status removes the user from the presence dictionary (232–263); to show online use Status=2. Activity may be nil.
- MultiplayerRoom requires non-null Settings, Users, Playlist, ActiveCountdowns. Host/MatchState may be nil. Successful join requires Users include the local user and **Playlist contains exactly one item whose ID equals Settings.PlaylistItemId**: setupJoinedRoom populates users, maps playlist, calls Single, and uses LocalUser (MultiplayerClient.cs:282–315); CurrentPlaylistItem also calls Single (MultiplayerRoom.cs:87–89). Return an error Completion instead of a partial/nil room for a refused join.
- Settings.Name/Password must be strings: Equals directly dereferences both (MultiplayerRoomSettings.cs:61–62). RequiredMods/AllowedMods and user Mods must be arrays; conversions call ToArray/SequenceEqual (MultiplayerPlaylistItem.cs:93–105,115–132). StandardMatchRoomState has an unused **key 0 hole**, so its concrete array is [nil,Locked,Slots], not [Locked,Slots]. TeamVersus inherits keys 1/2 and uses key 0 for Teams. RankedPlayRoomState's ActiveUser/WinningUser dictionary lookups require referenced IDs in Users (:59–63).

### Spectator, presence, metadata, multiplayer and nested key tables

#### FrameDataBundle

Source: `osu.Game/Online/Spectator/FrameDataBundle.cs`. `public class FrameDataBundle`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public FrameHeader Header { get; set; }`|`osu.Game/Online/Spectator/FrameDataBundle.cs:19`|
|1|`public IList<LegacyReplayFrame> Frames { get; set; }`|`osu.Game/Online/Spectator/FrameDataBundle.cs:22`|

#### FrameHeader

Source: `osu.Game/Online/Spectator/FrameHeader.cs`. `public class FrameHeader`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public long TotalScore { get; set; }`|`osu.Game/Online/Spectator/FrameHeader.cs:23`|
|1|`public double Accuracy { get; set; }`|`osu.Game/Online/Spectator/FrameHeader.cs:29`|
|2|`public int Combo { get; set; }`|`osu.Game/Online/Spectator/FrameHeader.cs:35`|
|3|`public int MaxCombo { get; set; }`|`osu.Game/Online/Spectator/FrameHeader.cs:41`|
|4|`public Dictionary<HitResult, int> Statistics { get; set; }`|`osu.Game/Online/Spectator/FrameHeader.cs:47`|
|5|`public ScoreProcessorStatistics ScoreProcessorStatistics { get; set; }`|`osu.Game/Online/Spectator/FrameHeader.cs:53`|
|6|`public DateTimeOffset ReceivedTime { get; set; }`|`osu.Game/Online/Spectator/FrameHeader.cs:59`|
|7|`public APIMod[] Mods { get; set; }`|`osu.Game/Online/Spectator/FrameHeader.cs:69`|
|8|`public long? TotalScoreWithoutMods { get; set; }`|`osu.Game/Online/Spectator/FrameHeader.cs:80`|
|9|`public int[]? Pauses { get; set; }`|`osu.Game/Online/Spectator/FrameHeader.cs:91`|

#### SpectatorState

Source: `osu.Game/Online/Spectator/SpectatorState.cs`. `public class SpectatorState : IEquatable<SpectatorState>`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int? BeatmapID { get; set; }`|`osu.Game/Online/Spectator/SpectatorState.cs:21`|
|1|`public int? RulesetID { get; set; }`|`osu.Game/Online/Spectator/SpectatorState.cs:24`|
|2|`public IEnumerable<APIMod> Mods { get; set; } = Enumerable.Empty<APIMod>();`|`osu.Game/Online/Spectator/SpectatorState.cs:28`|
|3|`public SpectatedUserState State { get; set; }`|`osu.Game/Online/Spectator/SpectatorState.cs:31`|
|4|`public Dictionary<HitResult, int> MaximumStatistics { get; set; } = new Dictionary<HitResult, int>();`|`osu.Game/Online/Spectator/SpectatorState.cs:34`|

#### SpectatorUser

Source: `osu.Game/Online/Spectator/SpectatorUser.cs`. `public class SpectatorUser : IUser, IEquatable<SpectatorUser>`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int OnlineID { get; set; }`|`osu.Game/Online/Spectator/SpectatorUser.cs:15`|
|1|`public string Username { get; set; } = string.Empty;`|`osu.Game/Online/Spectator/SpectatorUser.cs:18`|

Not serialized ([IgnoreMember]):
- `public CountryCode CountryCode => CountryCode.Unknown;` — `osu.Game/Online/Spectator/SpectatorUser.cs:21`.
- `public bool IsBot => false;` — `osu.Game/Online/Spectator/SpectatorUser.cs:24`.

#### BeatmapUpdates

Source: `osu.Game/Online/Metadata/BeatmapUpdates.cs`. `public class BeatmapUpdates`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int[] BeatmapSetIDs { get; set; }`|`osu.Game/Online/Metadata/BeatmapUpdates.cs:17`|
|1|`public int LastProcessedQueueID { get; set; }`|`osu.Game/Online/Metadata/BeatmapUpdates.cs:20`|

#### DailyChallengeInfo

Source: `osu.Game/Online/Metadata/DailyChallengeInfo.cs`. `public struct DailyChallengeInfo`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public long RoomID { get; set; }`|`osu.Game/Online/Metadata/DailyChallengeInfo.cs:14`|

#### MultiplayerPlaylistItemStats

Source: `osu.Game/Online/Metadata/MultiplayerPlaylistItemStats.cs`. `public class MultiplayerPlaylistItemStats`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public long PlaylistItemID { get; set; }`|`osu.Game/Online/Metadata/MultiplayerPlaylistItemStats.cs:19`|
|1|`public long[] TotalScoreDistribution { get; set; } = new long[TOTAL_SCORE_DISTRIBUTION_BINS];`|`osu.Game/Online/Metadata/MultiplayerPlaylistItemStats.cs:27`|
|2|`public long CumulativeScore { get; set; }`|`osu.Game/Online/Metadata/MultiplayerPlaylistItemStats.cs:33`|
|3|`public ulong LastProcessedScoreID { get; set; }`|`osu.Game/Online/Metadata/MultiplayerPlaylistItemStats.cs:39`|

#### MultiplayerRoomScoreSetEvent

Source: `osu.Game/Online/Metadata/MultiplayerRoomScoreSetEvent.cs`. `public class MultiplayerRoomScoreSetEvent`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public long RoomID { get; set; }`|`osu.Game/Online/Metadata/MultiplayerRoomScoreSetEvent.cs:17`|
|1|`public long PlaylistItemID { get; set; }`|`osu.Game/Online/Metadata/MultiplayerRoomScoreSetEvent.cs:23`|
|2|`public long ScoreID { get; set; }`|`osu.Game/Online/Metadata/MultiplayerRoomScoreSetEvent.cs:29`|
|3|`public int UserID { get; set; }`|`osu.Game/Online/Metadata/MultiplayerRoomScoreSetEvent.cs:35`|
|4|`public long TotalScore { get; set; }`|`osu.Game/Online/Metadata/MultiplayerRoomScoreSetEvent.cs:41`|
|5|`public int? NewRank { get; set; }`|`osu.Game/Online/Metadata/MultiplayerRoomScoreSetEvent.cs:48`|

#### ChangeSlotRequest

Source: `osu.Game/Online/Multiplayer/ChangeSlotRequest.cs`. `public class ChangeSlotRequest : MatchUserRequest`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public byte SlotID { get; set; }`|`osu.Game/Online/Multiplayer/ChangeSlotRequest.cs:18`|

#### CountdownStartedEvent

Source: `osu.Game/Online/Multiplayer/Countdown/CountdownStartedEvent.cs`. `public class CountdownStartedEvent : MatchServerEvent`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public readonly MultiplayerCountdown Countdown;`|`osu.Game/Online/Multiplayer/Countdown/CountdownStartedEvent.cs:19`|

#### CountdownStoppedEvent

Source: `osu.Game/Online/Multiplayer/Countdown/CountdownStoppedEvent.cs`. `public class CountdownStoppedEvent : MatchServerEvent`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public readonly int ID;`|`osu.Game/Online/Multiplayer/Countdown/CountdownStoppedEvent.cs:19`|

#### StartMatchCountdownRequest

Source: `osu.Game/Online/Multiplayer/Countdown/StartMatchCountdownRequest.cs`. `public class StartMatchCountdownRequest : MatchUserRequest`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public TimeSpan Duration { get; set; }`|`osu.Game/Online/Multiplayer/Countdown/StartMatchCountdownRequest.cs:19`|

#### StopCountdownRequest

Source: `osu.Game/Online/Multiplayer/Countdown/StopCountdownRequest.cs`. `public class StopCountdownRequest : MatchUserRequest`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public readonly int ID;`|`osu.Game/Online/Multiplayer/Countdown/StopCountdownRequest.cs:16`|

#### ForceGameplayStartCountdown

Source: `osu.Game/Online/Multiplayer/ForceGameplayStartCountdown.cs`. `public sealed class ForceGameplayStartCountdown : MultiplayerCountdown`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int ID { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:27`|
|1|`public TimeSpan TimeRemaining { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:36`|

#### MatchRoomState

Source: `osu.Game/Online/Multiplayer/MatchRoomState.cs`. `public abstract class MatchRoomState`. 

|Union attribute|Source|
|---|---|
|`[Union(0, typeof(TeamVersusRoomState))]`|`osu.Game/Online/Multiplayer/MatchRoomState.cs:18`|
|`[Union(1, typeof(MatchmakingRoomState))]`|`osu.Game/Online/Multiplayer/MatchRoomState.cs:19`|
|`[Union(2, typeof(RankedPlayRoomState))]`|`osu.Game/Online/Multiplayer/MatchRoomState.cs:20`|
|`[Union(3, typeof(StandardMatchRoomState))]`|`osu.Game/Online/Multiplayer/MatchRoomState.cs:21`|

No concrete keys declared (abstract union; use the tagged concrete array).

#### MatchServerEvent

Source: `osu.Game/Online/Multiplayer/MatchServerEvent.cs`. `public abstract class MatchServerEvent`. 

|Union attribute|Source|
|---|---|
|`[Union(0, typeof(CountdownStartedEvent))]`|`osu.Game/Online/Multiplayer/MatchServerEvent.cs:18`|
|`[Union(1, typeof(CountdownStoppedEvent))]`|`osu.Game/Online/Multiplayer/MatchServerEvent.cs:19`|
|`[Union(2, typeof(MatchmakingAvatarActionEvent))]`|`osu.Game/Online/Multiplayer/MatchServerEvent.cs:20`|
|`[Union(3, typeof(RankedPlayCardHandReplayEvent))]`|`osu.Game/Online/Multiplayer/MatchServerEvent.cs:21`|
|`[Union(4, typeof(RollEvent))]`|`osu.Game/Online/Multiplayer/MatchServerEvent.cs:22`|

No concrete keys declared (abstract union; use the tagged concrete array).

#### MatchStartCountdown

Source: `osu.Game/Online/Multiplayer/MatchStartCountdown.cs`. `public sealed class MatchStartCountdown : MultiplayerCountdown`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int ID { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:27`|
|1|`public TimeSpan TimeRemaining { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:36`|

#### MatchmakingRoomState

Source: `osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRoomState.cs`. `public class MatchmakingRoomState : MatchRoomState`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public MatchmakingStage Stage { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRoomState.cs:22`|
|1|`public int CurrentRound { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRoomState.cs:28`|
|2|`public long[] CandidateItems { get; set; } = [];`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRoomState.cs:37`|
|3|`public long CandidateItem { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRoomState.cs:46`|
|4|`public MatchmakingUserList Users { get; set; } = new MatchmakingUserList();`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRoomState.cs:52`|
|5|`public long GameplayItem { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRoomState.cs:61`|

#### MatchmakingRound

Source: `osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRound.cs`. `public class MatchmakingRound`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public required int Round { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRound.cs:22`|
|1|`public int Placement { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRound.cs:28`|
|2|`public long TotalScore { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRound.cs:34`|
|3|`public double Accuracy { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRound.cs:40`|
|4|`public int MaxCombo { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRound.cs:46`|
|5|`public IDictionary<HitResult, int> Statistics { get; set; } = new Dictionary<HitResult, int>();`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRound.cs:52`|

#### MatchmakingRoundList

Source: `osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRoundList.cs`. `public class MatchmakingRoundList : IEnumerable<MatchmakingRound>`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public IDictionary<int, MatchmakingRound> RoundsDictionary { get; set; } = new Dictionary<int, MatchmakingRound>();`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRoundList.cs:22`|

Not serialized ([IgnoreMember]):
- `public int Count => RoundsDictionary.Count;` — `osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingRoundList.cs:28`.

#### MatchmakingUser

Source: `osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingUser.cs`. `public class MatchmakingUser`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public required int UserId { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingUser.cs:20`|
|1|`public int? Placement { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingUser.cs:26`|
|2|`public int Points { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingUser.cs:32`|
|3|`public MatchmakingRoundList Rounds { get; set; } = new MatchmakingRoundList();`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingUser.cs:38`|
|4|`public DateTimeOffset? AbandonedAt { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingUser.cs:44`|

#### MatchmakingUserList

Source: `osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingUserList.cs`. `public class MatchmakingUserList : IEnumerable<MatchmakingUser>`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public IDictionary<int, MatchmakingUser> UserDictionary { get; set; } = new Dictionary<int, MatchmakingUser>();`|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingUserList.cs:22`|

Not serialized ([IgnoreMember]):
- `public int Count => UserDictionary.Count;` — `osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingUserList.cs:28`.

#### RankedPlayCardItem

Source: `osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayCardItem.cs`. `public class RankedPlayCardItem : IEquatable<RankedPlayCardItem>`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public Guid ID { get; set; } = Guid.NewGuid();`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayCardItem.cs:18`|

#### RankedPlayDamageInfo

Source: `osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayDamageInfo.cs`. `public class RankedPlayDamageInfo : IEquatable<RankedPlayDamageInfo>`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int Damage { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayDamageInfo.cs:22`|
|1|`public int RawDamage { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayDamageInfo.cs:33`|
|2|`public int OldLife { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayDamageInfo.cs:39`|
|3|`public int NewLife { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayDamageInfo.cs:45`|
|4|`public int DirectDamage { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayDamageInfo.cs:51`|
|5|`public double Multiplier { get; set; } = 1;`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayDamageInfo.cs:57`|
|6|`public int BonusDamage { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayDamageInfo.cs:63`|

#### RankedPlayRoomState

Source: `osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayRoomState.cs`. `public class RankedPlayRoomState : MatchRoomState`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public RankedPlayStage Stage { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayRoomState.cs:18`|
|1|`public int CurrentRound { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayRoomState.cs:24`|
|2|`public double DamageMultiplier { get; set; } = 0.5;`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayRoomState.cs:30`|
|3|`public Dictionary<int, RankedPlayUserInfo> Users { get; set; } = [];`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayRoomState.cs:36`|
|4|`public int? ActiveUserId { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayRoomState.cs:42`|
|5|`public double StarRating { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayRoomState.cs:48`|
|6|`public int? WinningUserId { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayRoomState.cs:54`|

Not serialized ([IgnoreMember]):
- `public RankedPlayUserInfo? ActiveUser => ActiveUserId == null ? null : Users[ActiveUserId.Value];` — `osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayRoomState.cs:60`.
- `public RankedPlayUserInfo? WinningUser => WinningUserId == null ? null : Users[WinningUserId.Value];` — `osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayRoomState.cs:63`.

#### RankedPlayUserInfo

Source: `osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayUserInfo.cs`. `public class RankedPlayUserInfo`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public required int Rating { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayUserInfo.cs:18`|
|1|`public int Life { get; set; } = 1_000_000;`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayUserInfo.cs:24`|
|2|`public List<RankedPlayCardItem> Hand { get; set; } = [];`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayUserInfo.cs:30`|
|3|`public int RatingAfter { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayUserInfo.cs:36`|
|4|`public RankedPlayDamageInfo? DamageInfo;`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayUserInfo.cs:45`|
|5|`public int RoundsWon { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayUserInfo.cs:51`|
|6|`public double DamageMultiplier { get; set; } = 0.5;`|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayUserInfo.cs:57`|

#### ChangeTeamRequest

Source: `osu.Game/Online/Multiplayer/MatchTypes/TeamVersus/ChangeTeamRequest.cs`. `public class ChangeTeamRequest : MatchUserRequest`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int TeamID { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/TeamVersus/ChangeTeamRequest.cs:12`|

#### MultiplayerTeam

Source: `osu.Game/Online/Multiplayer/MatchTypes/TeamVersus/MultiplayerTeam.cs`. `public class MultiplayerTeam`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int ID { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/TeamVersus/MultiplayerTeam.cs:14`|
|1|`public string Name { get; set; } = string.Empty;`|`osu.Game/Online/Multiplayer/MatchTypes/TeamVersus/MultiplayerTeam.cs:17`|

#### TeamVersusRoomState

Source: `osu.Game/Online/Multiplayer/MatchTypes/TeamVersus/TeamVersusRoomState.cs`. `public class TeamVersusRoomState : StandardMatchRoomState`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public List<MultiplayerTeam> Teams { get; set; } = new List<MultiplayerTeam>();`|`osu.Game/Online/Multiplayer/MatchTypes/TeamVersus/TeamVersusRoomState.cs:13`|
|1|`public bool Locked { get; set; }`|`osu.Game/Online/Multiplayer/StandardMatchRoomState.cs:16`|
|2|`public int?[]? Slots { get; set; }`|`osu.Game/Online/Multiplayer/StandardMatchRoomState.cs:31`|

#### TeamVersusUserState

Source: `osu.Game/Online/Multiplayer/MatchTypes/TeamVersus/TeamVersusUserState.cs`. `public class TeamVersusUserState : MatchUserState`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int TeamID { get; set; }`|`osu.Game/Online/Multiplayer/MatchTypes/TeamVersus/TeamVersusUserState.cs:12`|

#### MatchUserRequest

Source: `osu.Game/Online/Multiplayer/MatchUserRequest.cs`. `public abstract class MatchUserRequest`. 

|Union attribute|Source|
|---|---|
|`[Union(0, typeof(ChangeTeamRequest))]`|`osu.Game/Online/Multiplayer/MatchUserRequest.cs:19`|
|`[Union(1, typeof(StartMatchCountdownRequest))]`|`osu.Game/Online/Multiplayer/MatchUserRequest.cs:20`|
|`[Union(2, typeof(StopCountdownRequest))]`|`osu.Game/Online/Multiplayer/MatchUserRequest.cs:21`|
|`[Union(3, typeof(MatchmakingAvatarActionRequest))]`|`osu.Game/Online/Multiplayer/MatchUserRequest.cs:22`|
|`[Union(4, typeof(RankedPlayCardHandReplayRequest))]`|`osu.Game/Online/Multiplayer/MatchUserRequest.cs:23`|
|`[Union(5, typeof(SetLockStateRequest))]`|`osu.Game/Online/Multiplayer/MatchUserRequest.cs:24`|
|`[Union(6, typeof(RollRequest))]`|`osu.Game/Online/Multiplayer/MatchUserRequest.cs:25`|
|`[Union(7, typeof(ChangeSlotRequest))]`|`osu.Game/Online/Multiplayer/MatchUserRequest.cs:26`|

No concrete keys declared (abstract union; use the tagged concrete array).

#### MatchUserState

Source: `osu.Game/Online/Multiplayer/MatchUserState.cs`. `public abstract class MatchUserState`. 

|Union attribute|Source|
|---|---|
|`[Union(0, typeof(TeamVersusUserState))]`|`osu.Game/Online/Multiplayer/MatchUserState.cs:16`|

No concrete keys declared (abstract union; use the tagged concrete array).

#### MultiplayerCountdown

Source: `osu.Game/Online/Multiplayer/MultiplayerCountdown.cs`. `public abstract class MultiplayerCountdown`. 

|Union attribute|Source|
|---|---|
|`[Union(0, typeof(MatchStartCountdown))]`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:16`|
|`[Union(1, typeof(ForceGameplayStartCountdown))]`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:17`|
|`[Union(2, typeof(ServerShuttingDownCountdown))]`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:18`|
|`[Union(3, typeof(MatchmakingStageCountdown))]`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:19`|
|`[Union(4, typeof(RankedPlayStageCountdown))]`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:20`|

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int ID { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:27`|
|1|`public TimeSpan TimeRemaining { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:36`|

Not serialized ([IgnoreMember]):
- `public virtual bool IsExclusive => true;` — `osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:42`.

#### MultiplayerRoom

Source: `osu.Game/Online/Multiplayer/MultiplayerRoom.cs`. `public class MultiplayerRoom`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public readonly long RoomID;`|`osu.Game/Online/Multiplayer/MultiplayerRoom.cs:24`|
|1|`public MultiplayerRoomState State { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerRoom.cs:30`|
|2|`public MultiplayerRoomSettings Settings { get; set; } = new MultiplayerRoomSettings();`|`osu.Game/Online/Multiplayer/MultiplayerRoom.cs:36`|
|3|`public IList<MultiplayerRoomUser> Users { get; set; } = new List<MultiplayerRoomUser>();`|`osu.Game/Online/Multiplayer/MultiplayerRoom.cs:42`|
|4|`public MultiplayerRoomUser? Host { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerRoom.cs:48`|
|5|`public MatchRoomState? MatchState { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerRoom.cs:51`|
|6|`public IList<MultiplayerPlaylistItem> Playlist { get; set; } = new List<MultiplayerPlaylistItem>();`|`osu.Game/Online/Multiplayer/MultiplayerRoom.cs:54`|
|7|`public IList<MultiplayerCountdown> ActiveCountdowns { get; set; } = new List<MultiplayerCountdown>();`|`osu.Game/Online/Multiplayer/MultiplayerRoom.cs:60`|
|8|`public int ChannelID { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerRoom.cs:66`|

Not serialized ([IgnoreMember]):
- `public MultiplayerPlaylistItem CurrentPlaylistItem => Playlist.Single(item => item.ID == Settings.PlaylistItemId);` — `osu.Game/Online/Multiplayer/MultiplayerRoom.cs:89`.

#### MultiplayerRoomSettings

Source: `osu.Game/Online/Multiplayer/MultiplayerRoomSettings.cs`. `public class MultiplayerRoomSettings : IEquatable<MultiplayerRoomSettings>`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public string Name { get; set; } = "Unnamed room";`|`osu.Game/Online/Multiplayer/MultiplayerRoomSettings.cs:15`|
|1|`public long PlaylistItemId { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerRoomSettings.cs:18`|
|2|`public string Password { get; set; } = string.Empty;`|`osu.Game/Online/Multiplayer/MultiplayerRoomSettings.cs:21`|
|3|`public MatchType MatchType { get; set; } = MatchType.HeadToHead;`|`osu.Game/Online/Multiplayer/MultiplayerRoomSettings.cs:24`|
|4|`public QueueMode QueueMode { get; set; } = QueueMode.HostOnly;`|`osu.Game/Online/Multiplayer/MultiplayerRoomSettings.cs:27`|
|5|`public TimeSpan AutoStartDuration { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerRoomSettings.cs:30`|
|6|`public bool AutoSkip { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerRoomSettings.cs:33`|
|7|`public byte? MaxParticipants { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerRoomSettings.cs:36`|

Not serialized ([IgnoreMember]):
- `public bool AutoStartEnabled => AutoStartDuration != TimeSpan.Zero;` — `osu.Game/Online/Multiplayer/MultiplayerRoomSettings.cs:39`.

#### MultiplayerRoomUser

Source: `osu.Game/Online/Multiplayer/MultiplayerRoomUser.cs`. `public class MultiplayerRoomUser : IEquatable<MultiplayerRoomUser>`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public readonly int UserID;`|`osu.Game/Online/Multiplayer/MultiplayerRoomUser.cs:20`|
|1|`public MultiplayerUserState State { get; set; } = MultiplayerUserState.Idle;`|`osu.Game/Online/Multiplayer/MultiplayerRoomUser.cs:23`|
|2|`public BeatmapAvailability BeatmapAvailability { get; set; } = BeatmapAvailability.Unknown();`|`osu.Game/Online/Multiplayer/MultiplayerRoomUser.cs:29`|
|3|`public IEnumerable<APIMod> Mods { get; set; } = Enumerable.Empty<APIMod>();`|`osu.Game/Online/Multiplayer/MultiplayerRoomUser.cs:35`|
|4|`public MatchUserState? MatchState { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerRoomUser.cs:38`|
|5|`public int? RulesetId;`|`osu.Game/Online/Multiplayer/MultiplayerRoomUser.cs:44`|
|6|`public int? BeatmapId;`|`osu.Game/Online/Multiplayer/MultiplayerRoomUser.cs:50`|
|7|`public bool VotedToSkipIntro;`|`osu.Game/Online/Multiplayer/MultiplayerRoomUser.cs:56`|
|8|`public MultiplayerRoomUserRole Role;`|`osu.Game/Online/Multiplayer/MultiplayerRoomUser.cs:62`|

Not serialized ([IgnoreMember]):
- `public APIUser? User { get; set; }` — `osu.Game/Online/Multiplayer/MultiplayerRoomUser.cs:65`.

#### RollEvent

Source: `osu.Game/Online/Multiplayer/RollEvent.cs`. `public class RollEvent : MatchServerEvent`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int UserID { get; set; }`|`osu.Game/Online/Multiplayer/RollEvent.cs:20`|
|1|`public uint Max { get; set; }`|`osu.Game/Online/Multiplayer/RollEvent.cs:27`|
|2|`public uint Result { get; set; }`|`osu.Game/Online/Multiplayer/RollEvent.cs:34`|

#### RollRequest

Source: `osu.Game/Online/Multiplayer/RollRequest.cs`. `public class RollRequest : MatchUserRequest`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public uint? Max { get; set; }`|`osu.Game/Online/Multiplayer/RollRequest.cs:22`|

#### ServerShuttingDownCountdown

Source: `osu.Game/Online/Multiplayer/ServerShuttingDownCountdown.cs`. `public class ServerShuttingDownCountdown : MultiplayerCountdown`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int ID { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:27`|
|1|`public TimeSpan TimeRemaining { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:36`|

#### SetLockStateRequest

Source: `osu.Game/Online/Multiplayer/SetLockStateRequest.cs`. `public class SetLockStateRequest : MatchUserRequest`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public bool Locked { get; set; }`|`osu.Game/Online/Multiplayer/SetLockStateRequest.cs:21`|

#### StandardMatchRoomState

Source: `osu.Game/Online/Multiplayer/StandardMatchRoomState.cs`. `public class StandardMatchRoomState : MatchRoomState`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|1|`public bool Locked { get; set; }`|`osu.Game/Online/Multiplayer/StandardMatchRoomState.cs:16`|
|2|`public int?[]? Slots { get; set; }`|`osu.Game/Online/Multiplayer/StandardMatchRoomState.cs:31`|

#### MatchmakingAvatarActionEvent

Source: `osu.Game/Online/Matchmaking/Events/MatchmakingAvatarActionEvent.cs`. `public class MatchmakingAvatarActionEvent : MatchServerEvent`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int UserId { get; set; }`|`osu.Game/Online/Matchmaking/Events/MatchmakingAvatarActionEvent.cs:21`|
|1|`public MatchmakingAvatarAction Action { get; set; }`|`osu.Game/Online/Matchmaking/Events/MatchmakingAvatarActionEvent.cs:27`|

#### MatchmakingAvatarActionRequest

Source: `osu.Game/Online/Matchmaking/Events/MatchmakingAvatarActionRequest.cs`. `public class MatchmakingAvatarActionRequest : MatchUserRequest`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public MatchmakingAvatarAction Action { get; set; }`|`osu.Game/Online/Matchmaking/Events/MatchmakingAvatarActionRequest.cs:21`|

#### MatchmakingDuelIssuedParams

Source: `osu.Game/Online/Matchmaking/MatchmakingDuelIssuedParams.cs`. `public class MatchmakingDuelIssuedParams`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public Guid Id { get; set; }`|`osu.Game/Online/Matchmaking/MatchmakingDuelIssuedParams.cs:14`|
|1|`public int UserId { get; set; }`|`osu.Game/Online/Matchmaking/MatchmakingDuelIssuedParams.cs:17`|
|2|`public MatchmakingPool Pool { get; set; } = new MatchmakingPool();`|`osu.Game/Online/Matchmaking/MatchmakingDuelIssuedParams.cs:20`|

#### MatchmakingLobbyStatus

Source: `osu.Game/Online/Matchmaking/MatchmakingLobbyStatus.cs`. `public class MatchmakingLobbyStatus`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int[] UsersInQueue { get; set; } = [];`|`osu.Game/Online/Matchmaking/MatchmakingLobbyStatus.cs:18`|
|1|`public (int Rating, int Count)[] RatingDistribution { get; set; } = [];`|`osu.Game/Online/Matchmaking/MatchmakingLobbyStatus.cs:24`|
|2|`public int? UserRating { get; set; }`|`osu.Game/Online/Matchmaking/MatchmakingLobbyStatus.cs:30`|
|3|`public MatchRoomState[] RecentMatches { get; set; } = [];`|`osu.Game/Online/Matchmaking/MatchmakingLobbyStatus.cs:36`|
|4|`public double? UserSigma { get; set; }`|`osu.Game/Online/Matchmaking/MatchmakingLobbyStatus.cs:42`|
|5|`public int? UserRank { get; set; }`|`osu.Game/Online/Matchmaking/MatchmakingLobbyStatus.cs:48`|

#### MatchmakingPool

Source: `osu.Game/Online/Matchmaking/MatchmakingPool.cs`. `public class MatchmakingPool : IEquatable<MatchmakingPool>`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int Id { get; set; }`|`osu.Game/Online/Matchmaking/MatchmakingPool.cs:15`|
|1|`public int RulesetId { get; set; }`|`osu.Game/Online/Matchmaking/MatchmakingPool.cs:18`|
|2|`public int Variant { get; set; }`|`osu.Game/Online/Matchmaking/MatchmakingPool.cs:21`|
|3|`public string Name { get; set; } = string.Empty;`|`osu.Game/Online/Matchmaking/MatchmakingPool.cs:24`|
|4|`public MatchmakingPoolType Type { get; set; } = MatchmakingPoolType.QuickPlay;`|`osu.Game/Online/Matchmaking/MatchmakingPool.cs:27`|

Not serialized ([IgnoreMember]):
- `public string DisplayName` — `osu.Game/Online/Matchmaking/MatchmakingPool.cs:30`.

#### MatchmakingQueueStatus

Source: `osu.Game/Online/Matchmaking/MatchmakingQueueStatus.cs`. `public abstract class MatchmakingQueueStatus`. 

|Union attribute|Source|
|---|---|
|`[Union(0, typeof(Searching))]`|`osu.Game/Online/Matchmaking/MatchmakingQueueStatus.cs:11`|
|`[Union(1, typeof(MatchFound))]`|`osu.Game/Online/Matchmaking/MatchmakingQueueStatus.cs:12`|
|`[Union(2, typeof(JoiningMatch))]`|`osu.Game/Online/Matchmaking/MatchmakingQueueStatus.cs:13`|

No concrete keys declared (abstract union; use the tagged concrete array).

#### MatchmakingRoomInvitationParams

Source: `osu.Game/Online/Matchmaking/MatchmakingRoomInvitationParams.cs`. `public class MatchmakingRoomInvitationParams`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public MatchmakingPoolType Type { get; set; }`|`osu.Game/Online/Matchmaking/MatchmakingRoomInvitationParams.cs:14`|

#### MatchmakingStageCountdown

Source: `osu.Game/Online/Matchmaking/MatchmakingStageCountdown.cs`. `public class MatchmakingStageCountdown : MultiplayerCountdown`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int ID { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:27`|
|1|`public TimeSpan TimeRemaining { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:36`|
|2|`public MatchmakingStage Stage { get; set; }`|`osu.Game/Online/Matchmaking/MatchmakingStageCountdown.cs:14`|

#### MatchmakingAcceptDuelRequest

Source: `osu.Game/Online/Matchmaking/Requests/MatchmakingAcceptDuelRequest.cs`. `public class MatchmakingAcceptDuelRequest`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public Guid Id { get; set; }`|`osu.Game/Online/Matchmaking/Requests/MatchmakingAcceptDuelRequest.cs:14`|

#### MatchmakingIssueDuelRequest

Source: `osu.Game/Online/Matchmaking/Requests/MatchmakingIssueDuelRequest.cs`. `public class MatchmakingIssueDuelRequest`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int UserId { get; set; }`|`osu.Game/Online/Matchmaking/Requests/MatchmakingIssueDuelRequest.cs:14`|
|1|`public int PoolId { get; set; }`|`osu.Game/Online/Matchmaking/Requests/MatchmakingIssueDuelRequest.cs:17`|

#### MatchmakingJoinLobbyRequest

Source: `osu.Game/Online/Matchmaking/Requests/MatchmakingJoinLobbyRequest.cs`. `public class MatchmakingJoinLobbyRequest`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int PoolId { get; set; }`|`osu.Game/Online/Matchmaking/Requests/MatchmakingJoinLobbyRequest.cs:17`|

#### MatchmakingAcceptDuelResponse

Source: `osu.Game/Online/Matchmaking/Responses/MatchmakingAcceptDuelResponse.cs`. `public class MatchmakingAcceptDuelResponse`. 

No concrete keys declared (empty concrete object encodes []).

#### MatchmakingIssueDuelResponse

Source: `osu.Game/Online/Matchmaking/Responses/MatchmakingIssueDuelResponse.cs`. `public class MatchmakingIssueDuelResponse`. 

No concrete keys declared (empty concrete object encodes []).

#### MatchmakingJoinLobbyResponse

Source: `osu.Game/Online/Matchmaking/Responses/MatchmakingJoinLobbyResponse.cs`. `public class MatchmakingJoinLobbyResponse`. 

No concrete keys declared (empty concrete object encodes []).

#### RankedPlayCardHandReplayEvent

Source: `osu.Game/Online/RankedPlay/RankedPlayCardHandReplayEvent.cs`. `public class RankedPlayCardHandReplayEvent : MatchServerEvent`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int UserId { get; set; }`|`osu.Game/Online/RankedPlay/RankedPlayCardHandReplayEvent.cs:18`|
|1|`public required RankedPlayCardHandReplayFrame[] Frames { get; init; }`|`osu.Game/Online/RankedPlay/RankedPlayCardHandReplayEvent.cs:21`|

#### RankedPlayCardHandReplayFrame

Source: `osu.Game/Online/RankedPlay/RankedPlayCardHandReplayFrame.cs`. `public readonly record struct RankedPlayCardHandReplayFrame`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public required double Delay { get; init; }`|`osu.Game/Online/RankedPlay/RankedPlayCardHandReplayFrame.cs:19`|
|1|`public required Dictionary<Guid, RankedPlayCardState> Cards { get; init; }`|`osu.Game/Online/RankedPlay/RankedPlayCardHandReplayFrame.cs:25`|

#### RankedPlayCardHandReplayRequest

Source: `osu.Game/Online/RankedPlay/RankedPlayCardHandReplayRequest.cs`. `public class RankedPlayCardHandReplayRequest : MatchUserRequest`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public required RankedPlayCardHandReplayFrame[] Frames { get; init; }`|`osu.Game/Online/RankedPlay/RankedPlayCardHandReplayRequest.cs:15`|

#### RankedPlayCardState

Source: `osu.Game/Online/RankedPlay/RankedPlayCardState.cs`. `public readonly record struct RankedPlayCardState`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public required bool Hovered { get; init; }`|`osu.Game/Online/RankedPlay/RankedPlayCardState.cs:15`|
|1|`public required bool Pressed { get; init; }`|`osu.Game/Online/RankedPlay/RankedPlayCardState.cs:18`|
|2|`public required bool Selected { get; init; }`|`osu.Game/Online/RankedPlay/RankedPlayCardState.cs:21`|
|3|`public required bool Dragged { get; init; }`|`osu.Game/Online/RankedPlay/RankedPlayCardState.cs:24`|
|4|`public required int Order { get; init; }`|`osu.Game/Online/RankedPlay/RankedPlayCardState.cs:27`|
|5|`public float DragX { get; init; }`|`osu.Game/Online/RankedPlay/RankedPlayCardState.cs:30`|
|6|`public float DragY { get; init; }`|`osu.Game/Online/RankedPlay/RankedPlayCardState.cs:33`|

Not serialized ([IgnoreMember]):
- `public Vector2 DragPosition` — `osu.Game/Online/RankedPlay/RankedPlayCardState.cs:36`.

#### RankedPlayStageCountdown

Source: `osu.Game/Online/RankedPlay/RankedPlayStageCountdown.cs`. `public class RankedPlayStageCountdown : MultiplayerCountdown`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public int ID { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:27`|
|1|`public TimeSpan TimeRemaining { get; set; }`|`osu.Game/Online/Multiplayer/MultiplayerCountdown.cs:36`|
|2|`public RankedPlayStage Stage { get; set; }`|`osu.Game/Online/RankedPlay/RankedPlayStageCountdown.cs:14`|

#### UserPresence

Source: `osu.Game/Users/UserPresence.cs`. `public struct UserPresence`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public UserActivity? Activity { get; set; }`|`osu.Game/Users/UserPresence.cs:20`|
|1|`public UserStatus? Status { get; set; }`|`osu.Game/Users/UserPresence.cs:26`|

#### APIMod

Source: `osu.Game/Online/API/APIMod.cs`. `public class APIMod : IEquatable<APIMod>, IConfiguredMod`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public string Acronym { get; set; } = string.Empty;`|`osu.Game/Online/API/APIMod.cs:22`|
|1|`public Dictionary<string, object> Settings { get; set; } = new Dictionary<string, object>();`|`osu.Game/Online/API/APIMod.cs:27`|

#### MultiplayerPlaylistItem

Source: `osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs`. `public class MultiplayerPlaylistItem : IEquatable<MultiplayerPlaylistItem>`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public long ID { get; set; }`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:20`|
|1|`public int OwnerID { get; set; }`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:23`|
|2|`public int BeatmapID { get; set; }`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:26`|
|3|`public string BeatmapChecksum { get; set; } = string.Empty;`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:29`|
|4|`public int RulesetID { get; set; }`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:32`|
|5|`public IEnumerable<APIMod> RequiredMods { get; set; } = Enumerable.Empty<APIMod>();`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:38`|
|6|`public IEnumerable<APIMod> AllowedMods { get; set; } = Enumerable.Empty<APIMod>();`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:49`|
|7|`public bool Expired { get; set; }`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:52`|
|8|`public ushort PlaylistOrder { get; set; }`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:62`|
|9|`public DateTimeOffset? PlayedAt { get; set; }`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:68`|
|10|`public double StarRating { get; set; }`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:71`|
|11|`public bool Freestyle { get; set; }`|`osu.Game/Online/Rooms/MultiplayerPlaylistItem.cs:77`|

#### BeatmapAvailability

Source: `osu.Game/Online/Rooms/BeatmapAvailability.cs`. `public class BeatmapAvailability : IEquatable<BeatmapAvailability>`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public readonly DownloadState State;`|`osu.Game/Online/Rooms/BeatmapAvailability.cs:22`|
|1|`public readonly float? DownloadProgress;`|`osu.Game/Online/Rooms/BeatmapAvailability.cs:28`|

#### LegacyReplayFrame

Source: `osu.Game/Replays/Legacy/LegacyReplayFrame.cs`. `public class LegacyReplayFrame : ReplayFrame`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public double Time;`|`osu.Game/Rulesets/Replays/ReplayFrame.cs:16`|
|1|`public float? MouseX;`|`osu.Game/Replays/Legacy/LegacyReplayFrame.cs:19`|
|2|`public float? MouseY;`|`osu.Game/Replays/Legacy/LegacyReplayFrame.cs:22`|
|3|`public ReplayButtonState ButtonState;`|`osu.Game/Replays/Legacy/LegacyReplayFrame.cs:53`|

Not serialized ([IgnoreMember]):
- `public Vector2 Position => new Vector2(MouseX ?? 0, MouseY ?? 0);` — `osu.Game/Replays/Legacy/LegacyReplayFrame.cs:16`.
- `public bool MouseLeft => MouseLeft1 || MouseLeft2;` — `osu.Game/Replays/Legacy/LegacyReplayFrame.cs:26`.
- `public bool MouseRight => MouseRight1 || MouseRight2;` — `osu.Game/Replays/Legacy/LegacyReplayFrame.cs:30`.
- `public bool MouseLeft1 => ButtonState.HasFlag(ReplayButtonState.Left1);` — `osu.Game/Replays/Legacy/LegacyReplayFrame.cs:34`.
- `public bool MouseRight1 => ButtonState.HasFlag(ReplayButtonState.Right1);` — `osu.Game/Replays/Legacy/LegacyReplayFrame.cs:38`.
- `public bool MouseLeft2 => ButtonState.HasFlag(ReplayButtonState.Left2);` — `osu.Game/Replays/Legacy/LegacyReplayFrame.cs:42`.
- `public bool MouseRight2 => ButtonState.HasFlag(ReplayButtonState.Right2);` — `osu.Game/Replays/Legacy/LegacyReplayFrame.cs:46`.
- `public bool Smoke => ButtonState.HasFlag(ReplayButtonState.Smoke);` — `osu.Game/Replays/Legacy/LegacyReplayFrame.cs:50`.

#### ReplayFrame

Source: `osu.Game/Rulesets/Replays/ReplayFrame.cs`. `public class ReplayFrame`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public double Time;`|`osu.Game/Rulesets/Replays/ReplayFrame.cs:16`|

Not serialized ([IgnoreMember]):
- `public FrameHeader? Header;` — `osu.Game/Rulesets/Replays/ReplayFrame.cs:23`.

#### ScoreProcessorStatistics

Source: `osu.Game/Rulesets/Scoring/ScoreProcessor.cs`. `public class ScoreProcessorStatistics`. 

|Integer key|Exact C# member/type/default|Source|
|---|---|---|
|0|`public double BaseScore { get; set; }`|`osu.Game/Rulesets/Scoring/ScoreProcessor.cs:638`|
|1|`public double MaximumBaseScore { get; set; }`|`osu.Game/Rulesets/Scoring/ScoreProcessor.cs:647`|
|2|`public int AccuracyJudgementCount { get; set; }`|`osu.Game/Rulesets/Scoring/ScoreProcessor.cs:653`|
|3|`public double ComboPortion { get; set; }`|`osu.Game/Rulesets/Scoring/ScoreProcessor.cs:659`|
|4|`public double BonusPortion { get; set; }`|`osu.Game/Rulesets/Scoring/ScoreProcessor.cs:665`|

### UserActivity union and payload arrays

Source: osu.Game/Users/UserActivity.cs. Each row is an outer **[tag,payload]**, not just payload. Concrete subclasses inherit all the shown keys. No JSON polymorphism converter is involved.

|Tag|Concrete type|Payload integer keys: C# name and type|Source lines|
|---|---|---|---|
|11|ChoosingBeatmap|[]|26,53–57|
|12|InSoloGame|0 BeatmapID:int; 1 BeatmapDisplayTitle:string=""; 2 RulesetID:int; 3 RulesetPlayingVerb:string=""|27,65–105|
|13|WatchingReplay|0 ScoreID:long; 1 PlayerName:string=""; 2 BeatmapID:int; 3 BeatmapDisplayTitle:string?|28,196–224|
|14|SpectatingUser|same keys 0–3 as WatchingReplay|29,230–239|
|21|SearchingForLobby|[]|30,258–262|
|22|InLobby|0 RoomID:long; 1 RoomName:string=""|31,264–301|
|23|InMultiplayerGame|same InGame keys 0–3|32,108–119|
|24|SpectatingMultiplayerGame|same InGame keys 0–3|33,244–253|
|31|InPlaylistGame|same InGame keys 0–3|34,124–133|
|41|EditingBeatmap|0 BeatmapID:int; 1 BeatmapDisplayTitle:string=""|35,150–166|
|42|ModdingBeatmap|same EditingBeatmap keys 0–1|36,181–190|
|43|TestingBeatmap|same EditingBeatmap keys 0–1|37,136–145|
|51|InDailyChallengeLobby|[]|38,310–314|
|52|PlayingDailyChallenge|same InGame keys 0–3|39,319–330|

WatchingReplay.UserID:int is [IgnoreMember] (:211–212), even on SpectatingUser. InGame itself is an abstract union with tags 12/23/24/31/52 (:59–65), but the hub argument is UserActivity and has only one outer UserActivity tag. Empty activity is nil, not [0,[]]. Presence [nil,2] means online with no activity; presence nil means remove/offline. [11,[]] means choosing a beatmap.

### Enum numeric values

These are numeric in MessagePack regardless of Description/EnumMember strings. The following tables transcribe declaration order and explicit assignments; HTTP Room enums instead use the snake_case string converter described below.

#### SpectatedUserState

|Value|Member|Source|
|---|---|---|
|0|Idle|`osu.Game/Online/Spectator/SpectatedUserState.cs:11`|
|1|Playing|`osu.Game/Online/Spectator/SpectatedUserState.cs:16`|
|2|Paused|`osu.Game/Online/Spectator/SpectatedUserState.cs:21`|
|3|Passed|`osu.Game/Online/Spectator/SpectatedUserState.cs:26`|
|4|Failed|`osu.Game/Online/Spectator/SpectatedUserState.cs:31`|
|5|Quit|`osu.Game/Online/Spectator/SpectatedUserState.cs:36`|

#### UserStatus

|Value|Member|Source|
|---|---|---|
|0|Offline|`osu.Game/Users/UserStatus.cs:16`|
|1|DoNotDisturb|`osu.Game/Users/UserStatus.cs:19`|
|2|Online|`osu.Game/Users/UserStatus.cs:22`|

#### HitResult

|Value|Member|Source|
|---|---|---|
|0|None|`osu.Game/Rulesets/Scoring/HitResult.cs:24`|
|1|Miss|`osu.Game/Rulesets/Scoring/HitResult.cs:36`|
|2|Meh|`osu.Game/Rulesets/Scoring/HitResult.cs:41`|
|3|Ok|`osu.Game/Rulesets/Scoring/HitResult.cs:46`|
|4|Good|`osu.Game/Rulesets/Scoring/HitResult.cs:51`|
|5|Great|`osu.Game/Rulesets/Scoring/HitResult.cs:56`|
|6|Perfect|`osu.Game/Rulesets/Scoring/HitResult.cs:68`|
|7|SmallTickMiss|`osu.Game/Rulesets/Scoring/HitResult.cs:75`|
|8|SmallTickHit|`osu.Game/Rulesets/Scoring/HitResult.cs:83`|
|9|LargeTickMiss|`osu.Game/Rulesets/Scoring/HitResult.cs:90`|
|10|LargeTickHit|`osu.Game/Rulesets/Scoring/HitResult.cs:98`|
|11|SmallBonus|`osu.Game/Rulesets/Scoring/HitResult.cs:106`|
|12|LargeBonus|`osu.Game/Rulesets/Scoring/HitResult.cs:114`|
|13|IgnoreMiss|`osu.Game/Rulesets/Scoring/HitResult.cs:121`|
|14|IgnoreHit|`osu.Game/Rulesets/Scoring/HitResult.cs:128`|
|15|ComboBreak|`osu.Game/Rulesets/Scoring/HitResult.cs:138`|
|16|SliderTailHit|`osu.Game/Rulesets/Scoring/HitResult.cs:146`|
|99|LegacyComboIncrease|`osu.Game/Rulesets/Scoring/HitResult.cs:160`|

#### ReplayButtonState

|Value|Member|Source|
|---|---|---|
|0|None|`osu.Game/Replays/Legacy/ReplayButtonState.cs:11`|
|1|Left1|`osu.Game/Replays/Legacy/ReplayButtonState.cs:12`|
|2|Right1|`osu.Game/Replays/Legacy/ReplayButtonState.cs:13`|
|4|Left2|`osu.Game/Replays/Legacy/ReplayButtonState.cs:14`|
|8|Right2|`osu.Game/Replays/Legacy/ReplayButtonState.cs:15`|
|16|Smoke|`osu.Game/Replays/Legacy/ReplayButtonState.cs:16`|

#### DownloadState

|Value|Member|Source|
|---|---|---|
|0|Unknown|`osu.Game/Online/DownloadState.cs:8`|
|1|NotDownloaded|`osu.Game/Online/DownloadState.cs:9`|
|2|Downloading|`osu.Game/Online/DownloadState.cs:10`|
|3|Importing|`osu.Game/Online/DownloadState.cs:11`|
|4|LocallyAvailable|`osu.Game/Online/DownloadState.cs:12`|

#### MatchType

|Value|Member|Source|
|---|---|---|
|0|Playlists|`osu.Game/Online/Rooms/MatchType.cs:13`|
|1|HeadToHead|`osu.Game/Online/Rooms/MatchType.cs:16`|
|2|TeamVersus|`osu.Game/Online/Rooms/MatchType.cs:19`|
|3|Matchmaking|`osu.Game/Online/Rooms/MatchType.cs:24`|
|4|RankedPlay|`osu.Game/Online/Rooms/MatchType.cs:29`|

#### MultiplayerRoomState

|Value|Member|Source|
|---|---|---|
|0|Open|`osu.Game/Online/Multiplayer/MultiplayerRoomState.cs:14`|
|1|WaitingForLoad|`osu.Game/Online/Multiplayer/MultiplayerRoomState.cs:19`|
|2|Playing|`osu.Game/Online/Multiplayer/MultiplayerRoomState.cs:24`|
|3|Closed|`osu.Game/Online/Multiplayer/MultiplayerRoomState.cs:29`|

#### MultiplayerUserState

|Value|Member|Source|
|---|---|---|
|0|Idle|`osu.Game/Online/Multiplayer/MultiplayerUserState.cs:11`|
|1|Ready|`osu.Game/Online/Multiplayer/MultiplayerUserState.cs:20`|
|2|WaitingForLoad|`osu.Game/Online/Multiplayer/MultiplayerUserState.cs:29`|
|3|Loaded|`osu.Game/Online/Multiplayer/MultiplayerUserState.cs:35`|
|4|ReadyForGameplay|`osu.Game/Online/Multiplayer/MultiplayerUserState.cs:40`|
|5|Playing|`osu.Game/Online/Multiplayer/MultiplayerUserState.cs:49`|
|6|FinishedPlay|`osu.Game/Online/Multiplayer/MultiplayerUserState.cs:58`|
|7|Results|`osu.Game/Online/Multiplayer/MultiplayerUserState.cs:63`|
|8|Spectating|`osu.Game/Online/Multiplayer/MultiplayerUserState.cs:68`|

#### MultiplayerRoomUserRole

|Value|Member|Source|
|---|---|---|
|0|Player|`osu.Game/Online/Multiplayer/MultiplayerRoomUserRole.cs:8`|
|1|Referee|`osu.Game/Online/Multiplayer/MultiplayerRoomUserRole.cs:9`|

#### QueueMode

|Value|Member|Source|
|---|---|---|
|0|HostOnly|`osu.Game/Online/Multiplayer/QueueMode.cs:13`|
|1|AllPlayers|`osu.Game/Online/Multiplayer/QueueMode.cs:16`|
|2|AllPlayersRoundRobin|`osu.Game/Online/Multiplayer/QueueMode.cs:19`|

#### GameplayAbortReason

|Value|Member|Source|
|---|---|---|
|0|LoadTookTooLong|`osu.Game/Online/Multiplayer/GameplayAbortReason.cs:8`|
|1|HostAbortedTheMatch|`osu.Game/Online/Multiplayer/GameplayAbortReason.cs:9`|

#### MatchmakingStage

|Value|Member|Source|
|---|---|---|
|0|WaitingForClientsJoin|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingStage.cs:17`|
|1|RoundWarmupTime|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingStage.cs:22`|
|2|UserBeatmapSelect|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingStage.cs:27`|
|3|ServerBeatmapFinalised|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingStage.cs:32`|
|4|WaitingForClientsBeatmapDownload|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingStage.cs:37`|
|5|GameplayWarmupTime|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingStage.cs:42`|
|6|Gameplay|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingStage.cs:47`|
|7|ResultsDisplaying|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingStage.cs:52`|
|8|Ended|`osu.Game/Online/Multiplayer/MatchTypes/Matchmaking/MatchmakingStage.cs:57`|

#### RankedPlayStage

|Value|Member|Source|
|---|---|---|
|0|WaitForJoin|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayStage.cs:11`|
|1|RoundWarmup|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayStage.cs:16`|
|2|CardDiscard|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayStage.cs:21`|
|3|FinishCardDiscard|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayStage.cs:26`|
|4|CardPlay|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayStage.cs:31`|
|5|FinishCardPlay|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayStage.cs:36`|
|6|GameplayWarmup|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayStage.cs:41`|
|7|Gameplay|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayStage.cs:46`|
|8|Results|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayStage.cs:51`|
|9|Ended|`osu.Game/Online/Multiplayer/MatchTypes/RankedPlay/RankedPlayStage.cs:56`|

#### MatchmakingAvatarAction

|Value|Member|Source|
|---|---|---|
|0|Jump|`osu.Game/Online/Matchmaking/Events/MatchmakingAvatarAction.cs:11`|

#### MatchmakingPoolType

|Value|Member|Source|
|---|---|---|
|0|QuickPlay|`osu.Game/Online/Matchmaking/MatchmakingPoolType.cs:8`|
|1|RankedPlay|`osu.Game/Online/Matchmaking/MatchmakingPoolType.cs:9`|

#### RankedPlayDivision

|Value|Member|Source|
|---|---|---|
|1|I|`osu.Game/Online/RankedPlay/RankedPlayDivision.cs:14`|
|2|II|`osu.Game/Online/RankedPlay/RankedPlayDivision.cs:15`|
|3|III|`osu.Game/Online/RankedPlay/RankedPlayDivision.cs:16`|

#### ScoringMode

|Value|Member|Source|
|---|---|---|
|0|Standardised|`osu.Game/Rulesets/Scoring/ScoreProcessor.cs:620`|
|1|Classic|`osu.Game/Rulesets/Scoring/ScoreProcessor.cs:623`|

## 4. Multiplayer HTTP room API

These routes are relative to **APIUrl/api/v2/**, not WebsiteUrl and not the hub URL (osu.Game/Online/API/APIRequest.cs:73–75). Room list polling is independent of multiplayer hub messages (Screens/OnlinePlay/Lounge/LoungeListingPoller.cs:28–58); a hub does not publish the lounge listing. Calls use the usual authenticated API request infrastructure.

|Method|Path|Request parameters/body|Response|Source|
|---|---|---|---|---|
|GET|{api}/api/v2/rooms|query mode omitted for Open; otherwise ended/participated/owned; optional status=idle/playing; nonempty category string|JSON array List<Room>, **not** {rooms:[]}|Online/Rooms/GetRoomsRequest.cs:12,25–41; Lounge/Components/RoomModeFilter.cs:8–15; RoomStatusFilter.cs:6–9|
|POST|{api}/api/v2/rooms|Content-Type application/json; JsonConvert.SerializeObject(Room), see fields below|APICreatedRoom : Room, plus error:string|Online/Rooms/CreateRoomRequest.cs:11,23–34; APICreatedRoom.cs:10–13|
|PUT|{api}/api/v2/rooms/{Room.RoomID}/users/{authenticatedUser.Id}|optional **query** password only when nonempty; no JSON application body configured|Room; copied into original source Room|Online/Rooms/JoinRoomRequest.cs:10–33|
|DELETE|{api}/api/v2/rooms/{room.RoomID}/users/{authenticatedUser.Id}|no application body configured|no typed response|Online/Rooms/PartRoomRequest.cs:10–26|

For this multiplayer lounge, category is **realtime**, status idle unless in-progress enabled, and mode as selected (Screens/OnlinePlay/Multiplayer/MultiplayerLoungeSubScreen.cs:90–94). The poller filters daily_challenge rooms and optionally full rooms (:43–46 in LoungeListingPoller.cs). mode Open is omission, not mode=open. **Realtime multiplayer create/join uses hub CreateRoom/JoinRoomWithPassword**, whereas the HTTP requests above are also used by other room modes: do not implement HTTP PUT alone and assume multiplayer joining works (MultiplayerClient.cs:237–272; OnlineMultiplayerClient.cs:103–149).

### Complete directly-owned HTTP JSON fields

The following tables list every [JsonProperty] in Room (including its two nested summary types), PlaylistItem, APICreatedRoom, PlaylistAggregateScore, ItemAttemptsCount, and APIMod. Exact declarations retain C# types/defaults. No [JsonRequired]/Required.Always on these fields. Missing plain numeric/bool fields default to 0/false; nullable values default null; initialized arrays/strings retain defaults when omitted. Explicit null for initialized collection/string fields can still break consumers; use []/"" instead. Room itself is OptIn, so public UI wrapper properties are not extra JSON fields. Dates are normal JSON ISO-8601 strings or null in HTTP, unlike MessagePack DateTimeOffset.

#### osu.Game/Online/Rooms/Room.cs

|JSON property|Exact C# declaration/type/default|Source|
|---|---|---|
|has_password|`public bool HasPassword`|`osu.Game/Online/Rooms/Room.cs:71`|
|id|`private long? roomId;`|`osu.Game/Online/Rooms/Room.cs:282`|
|name|`private string name = string.Empty;`|`osu.Game/Online/Rooms/Room.cs:285`|
|description|`private string? description;`|`osu.Game/Online/Rooms/Room.cs:288`|
|password|`private string? password;`|`osu.Game/Online/Rooms/Room.cs:291`|
|host|`private APIUser? host;`|`osu.Game/Online/Rooms/Room.cs:297`|
|category|`private RoomCategory category;`|`osu.Game/Online/Rooms/Room.cs:301`|
|duration|`private int? duration;`|`osu.Game/Online/Rooms/Room.cs:304`|
|starts_at|`private DateTimeOffset? startDate;`|`osu.Game/Online/Rooms/Room.cs:307`|
|ends_at|`private DateTimeOffset? endDate;`|`osu.Game/Online/Rooms/Room.cs:310`|
|max_participants|`private byte? maxParticipants;`|`osu.Game/Online/Rooms/Room.cs:313`|
|participant_count|`private int participantCount;`|`osu.Game/Online/Rooms/Room.cs:316`|
|recent_participants|`private IReadOnlyList<APIUser> recentParticipants = [];`|`osu.Game/Online/Rooms/Room.cs:319`|
|max_attempts|`private int? maxAttempts;`|`osu.Game/Online/Rooms/Room.cs:322`|
|playlist|`private IReadOnlyList<PlaylistItem> playlist = [];`|`osu.Game/Online/Rooms/Room.cs:325`|
|playlist_item_stats|`private RoomPlaylistItemStats? playlistItemStats;`|`osu.Game/Online/Rooms/Room.cs:328`|
|difficulty_range|`private RoomDifficultyRange? difficultyRange;`|`osu.Game/Online/Rooms/Room.cs:331`|
|type|`private MatchType type;`|`osu.Game/Online/Rooms/Room.cs:335`|
|queue_mode|`private QueueMode queueMode;`|`osu.Game/Online/Rooms/Room.cs:339`|
|auto_skip|`private bool autoSkip;`|`osu.Game/Online/Rooms/Room.cs:342`|
|auto_start_duration|`private ushort autoStartDuration;`|`osu.Game/Online/Rooms/Room.cs:345`|
|current_user_score|`private PlaylistAggregateScore? userScore;`|`osu.Game/Online/Rooms/Room.cs:348`|
|current_playlist_item|`private PlaylistItem? currentPlaylistItem;`|`osu.Game/Online/Rooms/Room.cs:351`|
|channel_id|`private int channelId;`|`osu.Game/Online/Rooms/Room.cs:354`|
|status|`private RoomStatus status;`|`osu.Game/Online/Rooms/Room.cs:358`|
|pinned|`private bool pinned;`|`osu.Game/Online/Rooms/Room.cs:361`|
|count_active|`public int CountActive;`|`osu.Game/Online/Rooms/Room.cs:432`|
|count_total|`public int CountTotal;`|`osu.Game/Online/Rooms/Room.cs:435`|
|ruleset_ids|`public int[] RulesetIDs = [];`|`osu.Game/Online/Rooms/Room.cs:438`|
|min|`public double Min;`|`osu.Game/Online/Rooms/Room.cs:445`|
|max|`public double Max;`|`osu.Game/Online/Rooms/Room.cs:448`|

#### osu.Game/Online/Rooms/PlaylistItem.cs

|JSON property|Exact C# declaration/type/default|Source|
|---|---|---|
|id|`public long ID { get; set; }`|`osu.Game/Online/Rooms/PlaylistItem.cs:22`|
|owner_id|`public int OwnerID { get; set; }`|`osu.Game/Online/Rooms/PlaylistItem.cs:25`|
|ruleset_id|`public int RulesetID { get; set; }`|`osu.Game/Online/Rooms/PlaylistItem.cs:28`|
|expired|`public bool Expired { get; set; }`|`osu.Game/Online/Rooms/PlaylistItem.cs:34`|
|playlist_order|`public ushort? PlaylistOrder { get; set; }`|`osu.Game/Online/Rooms/PlaylistItem.cs:37`|
|played_at|`public DateTimeOffset? PlayedAt { get; set; }`|`osu.Game/Online/Rooms/PlaylistItem.cs:40`|
|allowed_mods|`public APIMod[] AllowedMods { get; set; } = Array.Empty<APIMod>();`|`osu.Game/Online/Rooms/PlaylistItem.cs:50`|
|required_mods|`public APIMod[] RequiredMods { get; set; } = Array.Empty<APIMod>();`|`osu.Game/Online/Rooms/PlaylistItem.cs:56`|
|beatmap|`private APIBeatmap apiBeatmap`|`osu.Game/Online/Rooms/PlaylistItem.cs:62`|
|beatmap_id|`private int onlineBeatmapId`|`osu.Game/Online/Rooms/PlaylistItem.cs:74`|
|freestyle|`public bool Freestyle { get; set; }`|`osu.Game/Online/Rooms/PlaylistItem.cs:86`|

#### osu.Game/Online/Rooms/APICreatedRoom.cs

|JSON property|Exact C# declaration/type/default|Source|
|---|---|---|
|error|`public string Error { get; set; }`|`osu.Game/Online/Rooms/APICreatedRoom.cs:13`|

#### osu.Game/Online/Rooms/PlaylistAggregateScore.cs

|JSON property|Exact C# declaration/type/default|Source|
|---|---|---|
|playlist_item_attempts|`public ItemAttemptsCount[] PlaylistItemAttempts { get; set; }`|`osu.Game/Online/Rooms/PlaylistAggregateScore.cs:16`|

#### osu.Game/Online/Rooms/ItemAttemptsCount.cs

|JSON property|Exact C# declaration/type/default|Source|
|---|---|---|
|id|`public int PlaylistItemID { get; set; }`|`osu.Game/Online/Rooms/ItemAttemptsCount.cs:17`|
|attempts|`public int Attempts { get; set; }`|`osu.Game/Online/Rooms/ItemAttemptsCount.cs:23`|
|passed|`public bool Passed { get; set; }`|`osu.Game/Online/Rooms/ItemAttemptsCount.cs:29`|

#### osu.Game/Online/API/APIMod.cs

|JSON property|Exact C# declaration/type/default|Source|
|---|---|---|
|acronym|`public string Acronym { get; set; } = string.Empty;`|`osu.Game/Online/API/APIMod.cs:22`|
|settings|`public Dictionary<string, object> Settings { get; set; } = new Dictionary<string, object>();`|`osu.Game/Online/API/APIMod.cs:27`|

RoomPlaylistItemStats has count_active:int, count_total:int, ruleset_ids:int[]=[]; RoomDifficultyRange min/max:double (Room.cs:428–448); these are the nested types represented at the end of Room's field table. Room.duration:int? is **minutes**, auto_start_duration:ushort is **seconds** (Room.cs:101–105,221–225), in contrast to hub Settings.AutoStartDuration ticks. Room.type, category, queue_mode, status use SnakeCaseStringEnumConverter (299–358), e.g. head_to_head, normal, host_only, idle. MatchType integer order is Playlists=0, HeadToHead=1, TeamVersus=2, Matchmaking=3, RankedPlay=4. Category normal/spotlight/featured_artist/daily_challenge (RoomCategory.cs:8–18); status idle/playing (RoomStatus.cs:6–9). Availability exists only in memory, explicitly **not serialized** (Room.cs:363–364).

PlaylistItem JSON has a private beatmap:APIBeatmap field for responses and beatmap_id:int for requests. ShouldSerializeID() and ShouldSerializeapiBeatmap() return false, so request JSON omits id and beatmap and sends beatmap_id (PlaylistItem.cs:61–79,140–151). The JSON constructor creates an APIBeatmap even if beatmap is omitted (:105–113), but a real response should include beatmap metadata for display. Explicit null beatmap makes Beatmap null and breaks later conversion/OnlineID access. Room.Host is APIUser? and recent_participants contains APIUser; no APIUser is serialized inside MultiplayerRoomUser because its User property is [IgnoreMember]. APIBeatmap/APIUser are HTTP API models, **not MessagePack models**; searching Online/API/Requests/Responses for [MessagePackObject], [Key], [Union] found none. Their full HTTP API contracts are separate from the hub wire types. UNVERIFIED in this report: every optional nested APIUser/APIBeatmap HTTP field's UI requirements beyond room ownership/id/beatmap display.

Room collections default empty but should not be explicitly null: Room.SetList uses list.SequenceEqual(value) (Room.cs:454–460); CopyFrom invokes it for Playlist and RecentParticipants (:415–416). Room name defaults empty; an id is nullable on deserialization but **required to join** (MultiplayerClient.cs:263–264). Host may be null; successful in-room state still needs the correct local user membership. APICreatedRoom.Error is not JsonRequired and defaults null despite nullable annotations being disabled. PlaylistAggregateScore.PlaylistItemAttempts has no initializer; emit [] when sending current_user_score, or omit/null the entire optional current_user_score. Deep UI handling for every optional room summary is UNVERIFIED; the minimal empty listing below avoids those optional paths.

## 5. Minimum server behavior and full implementation outline

### Solo replay ingestion

1. Authenticate negotiation and transport with bearer, accept the two identity/version headers; negotiate Binary WebSockets, perform JSON handshake, periodically ping.
2. Handle **BeginPlaySessionV2(long? scoreToken,SpectatorState)**; store session under authenticated user/connection plus nullable scoreToken, retain beatmap/ruleset/mods/MaximumStatistics. Return immediate void Completion with the request invocation id. Slow/no Completion is not acceptable: a failed begin clears spectator state and drops streaming (SpectatorClient.cs:222–241,379–384). Frames may arrive while begin is still completing; preserve transport ordering and do not require a new application handshake before decoding them.
3. Receive **SendFrameDataV2(long? scoreToken,FrameDataBundle)** as fire-and-forget Invocation with nil id, no Completion. Store cumulative headers and append Frames in arrival order. Frame.Time is a double absolute gameplay instant, not delta; LegacyReplayFrame indices are [Time,MouseX,MouseY,ButtonState]. Flushes happen after >30 pending frames or >200 ms (SpectatorClient.cs:34,102,270–271,370–400); this is not one message per frame. Only legacy rulesets and convertible replay frames are streamed (:210–211,255–267).
4. Handle **EndPlaySessionV2(long? scoreToken,SpectatedUserState)** and return void Completion. Final enum is Passed=3, Failed=4, Quit=5 (SpectatorClient.cs:288–297). Unlike V1, V2 end does **not** contain full SpectatorState; preserve begin state and last header yourself. Pending bundles are flushed before End is scheduled, but asynchronous sending/reconnect ordering has caveats in the client; don't discard late token-matching bundles blindly. Reconnection can repeat Begin with the same current token (:122–125). Null tokens are legal; do not key solely on token globally.
5. To support watchers, implement StartWatchingUser/EndWatchingUser subscriptions even for offline users; relay UserBeganPlaying, UserSentFrames, UserFinishedPlaying with authenticated originating user id. Update stored SpectatorState.State for V2 finish because the callback still sends SpectatorState. UserScoreProcessed is a later server score-processing notification, not required merely to ingest solo frames. Watcher join/leave notifications use SpectatorUser arrays/int id.

A replay byte stream plus header metadata is enough to reconstruct gameplay input, but producing a valid downloadable osu! replay/container also requires the separate score/replay HTTP pipeline; that container format is outside this hub contract, not implied by a successful End Completion.

### Presence without errors

Complete UpdateActivity, UpdateStatus, Begin/EndWatchingUserPresence, RefreshFriends, EndWatchingMultiplayerRoom with void Completion; return non-null [[],queueId] for GetChangesSince and [] for BeginWatchingMultiplayerRoom if there is no data. Maintain authenticated user activity/status and broadcast UserPresenceUpdated(userId,[activity,status]) only to subscribed connections; FriendPresenceUpdated separately reflects friend subscriptions. On subscription send an initial snapshot as individual callbacks; BeginWatchingUserPresence itself has no snapshot return. Send UserPresenceUpdated(userId,nil) on disconnect/removal. DailyChallengeUpdated(nil) means none active; no fabricated RoomID=0 challenge. Do not emit BeatmapSetsUpdated with nil ids. The client's state null checks mean [nil,2] is a sufficient online presence. Server-side friend filtering, uniqueness/presence visibility policies are UNVERIFIED in this client source; choose explicit Shrine policies rather than infer production behavior.

### Lounge with graceful rejection

GET rooms -> HTTP 200 [] is the minimum valid empty lounge response; do not use 404 or {rooms:[]}. Keep the multiplayer hub connected and return **error Completion** for CreateRoom/JoinRoomWithPassword when unsupported/unavailable; this produces the lounge's onFailure path with a HubException string rather than a nil/partial room crash (MultiplayerLoungeSubScreen.cs:107–121). For example error "Multiplayer rooms are unavailable."; wrong-password error in this checkout is exactly "Invalid password" (InvalidPasswordException.cs:12–13). Do not close the whole hub, hang InvokeAsync, send DisconnectRequested, or use the reserved shutdown-retry string to reject joins. A refused/404 hub is independently retried forever with backoff; it is not the graceful operation-failure route.

For real rooms, implement: HTTP list persistence/summary (plus nested beatmap/user API data), atomic create/join/leave and password checks, authoritative room membership and host transfer/kick, user/API population and chat channel, settings/playlist queue management, mods/style/beatmap availability, match-specific union state/events, countdowns, ready/load/gameplay/results transitions, invitation/block policies, intro voting, spectator stream routing and score aggregation. Users Ready -> WaitingForLoad -> Loaded/ReadyForGameplay -> Playing -> FinishedPlay -> Results follow the documented enum comments (MultiplayerUserState.cs:13–63). Emit LoadRequested only to participants to load, GameplayStarted when ready, GameplayAborted on abort, ResultsReady after the server's finish processing (IMultiplayerClient.cs:113–133). A successful JoinRoom result is not sufficient without these ongoing events. Matchmaking and ranked-play methods are separate feature families carried by the same connection; don't advertise their pools/matches unless their state machines are implemented.

## 6. Worked bytes and copy-pasteable examples

### BeginPlaySession Invocation and void Completion

This example deliberately uses requested **V1 BeginPlaySession** target, scoreToken=nil, state=[beatmapId=1,rulesetId=0,mods=[],state=Playing,maximumStatistics={}], invocation id "1", headers={}, streamIds=[]. It is schema/framing-derived, not a captured network packet; no C# serialization runtime was executed. Exact target/signature: ISpectatorServer.cs:22; V2 equivalent is used by this checkout (:47).

Logical MessagePack value (valid JSON notation):

```json
[1, {}, "1", "BeginPlaySession", [null, [1, 0, [], 1, {}]], []]
```

Complete transport payload, **32 bytes total**, first byte length=31:

```text
1f
96 01 80 a1 31 b0
42 65 67 69 6e 50 6c 61 79 53 65 73 73 69 6f 6e
92 c0 95 01 00 90 01 80 90
```

Breakdown: 96=array(6); 01=Invocation; 80=empty headers map; a1 31=id "1"; b0=16-byte target string; 92=two arguments; c0=nil token; 95=five state slots; 01=beatmap 1; 00=ruleset 0; 90=empty mods; 01=Playing; 80=empty maximum-statistics map; final 90=empty streamIds.

For the actual current **BeginPlaySessionV2**, use 18-byte target with b2, append **56 32** to the target ASCII bytes, and change length prefix from **1f to 21** (33-byte payload, 34 with prefix); arguments are unchanged. For **EndPlaySessionV2**, arguments are [token,finalEnum], not [token,SpectatorState].

Void success Completion [3,{},"1",2], **7 total bytes**, payload length=6:

```text
06 94 03 80 a1 31 02
```

94=array(4); 03=Completion; 80=headers; a1 31=same id; 02=void result kind. It is incorrect to send [3,{},"1",3,null] as the normal void result; use kind 2. Ping is **02 91 06**, including length prefix. Do not include JSON record separator 1e after binary frames.

### Actual transport JSON

Negotiation success (the two opaque connection strings may differ; correlate id query with connectionToken):

```json
{"negotiateVersion":1,"connectionId":"shrine-connection-1","connectionToken":"shrine-token-1","availableTransports":[{"transport":"WebSockets","transferFormats":["Binary"]}]}
```

Handshake request / response (append literal byte **0x1e**, not backslash-u text on the network):

```json
{"protocol":"messagepack","version":1}
```

```json
{}
```

HTTP GET {APIUrl}/api/v2/rooms minimal response:

```json
[]
```

An HTTP Room listing example, not a hub MultiplayerRoom (beatmap_id here provides a usable id-only APIBeatmap via PlaylistItem's setter, not full UI metadata):

```json
[{"id":7,"name":"Shrine room","has_password":false,"host":null,"category":"normal","type":"head_to_head","queue_mode":"host_only","status":"idle","participant_count":1,"max_participants":null,"recent_participants":[],"playlist":[],"playlist_item_stats":{"count_active":1,"count_total":1,"ruleset_ids":[0]},"difficulty_range":{"min":0.0,"max":0.0},"current_playlist_item":{"id":8,"owner_id":42,"ruleset_id":0,"beatmap_id":1,"allowed_mods":[],"required_mods":[],"expired":false,"freestyle":false},"auto_skip":false,"auto_start_duration":0,"channel_id":9}]
```

### JSON notation for values that must be MessagePack-encoded

These are copy-pasteable **diagnostic JSON representations of MessagePack arrays**; do not send them as UTF-8 JSON after selecting the messagepack hub protocol. Use the custom APIMod settings encoding above instead of a generic tree encoder for nonempty settings. Dates/extensions cannot be represented losslessly in plain JSON.

Metadata GetChangesSince Completion (request id "2", no changes, queue 0):

```json
[3, {}, "2", 3, [[], 0]]
```

Metadata BeginWatchingMultiplayerRoom Completion (request id "3", no stats):

```json
[3, {}, "3", 3, []]
```

Metadata online presence notification for user 42:

```json
[1, {}, null, "UserPresenceUpdated", [42, [null, 2]], []]
```

Metadata presence with ChoosingBeatmap activity:

```json
[1, {}, null, "UserPresenceUpdated", [42, [[11, []], 2]], []]
```

Graceful JoinRoomWithPassword failure (request id "4"):

```json
[3, {}, "4", 1, "Multiplayer rooms are unavailable."]
```

Minimal structurally consistent head-to-head MultiplayerRoom result (user 42, room 7, active item 8, beatmap 1, channel 9). This illustrates all slots and the StandardMatchRoomState union/hole; actually displaying/playing it additionally depends on resolving real beatmap/user/chat HTTP data:

```json
[3, {}, "4", 3, [7, 0, ["Shrine room", 8, "", 1, 0, 0, false, null], [[42, 0, [0, null], [], null, null, null, false, 0]], [42, 0, [0, null], [], null, null, null, false, 0], [3, [null, false, null]], [[8, 42, 1, "", 0, [], [], false, 0, null, 0.0, false]], [], 9]]
```

APIMod JSON (HTTP only) / MessagePack diagnostic values with empty settings:

```json
{"acronym":"HD"}
```

```json
["HD", []]
```

One replay frame as MessagePack diagnostic array, Time=1000 ms, x=256, y=192, Left1 pressed:

```json
[1000.0, 256.0, 192.0, 1]
```

FrameHeader slot 6 ReceivedTime=Unix epoch with zero offset is **92 d6 ff 00 00 00 00 00** (array 2, timestamp32 extension type -1, seconds 0, offset minutes 0); use that extension, not an ISO JSON string. Complete FrameHeader zero example in hex (10 slots; zero score, accuracy, combo/maxcombo, empty stats, zero ScoreProcessorStatistics, epoch receipt, empty mods, no unmodded-score compatibility value, empty pauses):

```text
9a
00 cb 00 00 00 00 00 00 00 00 00 00 80
95 cb 00 00 00 00 00 00 00 00 cb 00 00 00 00 00 00 00 00 00 cb 00 00 00 00 00 00 00 00 cb 00 00 00 00 00 00 00 00
92 d6 ff 00 00 00 00 00
90 c0 90
```

The header is a nested value, so **no SignalR varint prefix** is included in that last snippet. An actual FrameDataBundle is array(2) containing that Header followed by an array of four-slot LegacyReplayFrames. Consumer/gameplay correctness of the artificial zero-statistics sample is UNVERIFIED; it demonstrates serialization only, not a fake production score.
