# lazer non-room endpoint inventory

Source: `/home/user/gh/osu/osu.Game`, commit `8b7b8da`; inspected API request subclasses and network constructors under Online/API/Requests, Beatmaps, Overlays, Screens. Rooms, playlists, multiplayer and matchmaking are owned separately. Targets below are relative to `/api/v2` unless absolute.

| Request class | Target expression | Shrine behaviour |
|---|---|---|
| `APIUploadRequest<T>`, `APIUploadRequest`, `PaginatedAPIRequest<T>`, `GetRankingsRequest<T>` | Abstract base classes | Derived request targets below |
| `AddBeatmapTagRequest` | `$@"beatmaps/{BeatmapID}/tags/{TagID}"` | Local (existing) |
| `AddFriendRequest` | `@"friends"` | Local (existing) |
| `BlockUserRequest` | `@"blocks"` | Local (existing) |
| `ChatAckRequest` | `"chat/ack"` | Local (existing) |
| `ChatReportRequest` | `@"reports"` | Local (existing) |
| `CommentDeleteRequest` | `$@"comments/{CommentId}"` | Local |
| `CommentPostRequest` | `"comments"` | Local |
| `CommentReportRequest` | `@"reports"` | Local (existing) |
| `CommentVoteRequest` | `$@"comments/{id}/vote"` | Local |
| `CreateChannelRequest` | `@"chat/channels"` | Local (existing) |
| `CreateNewPrivateMessageRequest` | `@"chat/new"` | Local (existing) |
| `DeleteFriendRequest` | `$@"friends/{TargetId}"` | Local (existing) |
| `DownloadBeatmapSetRequest`, `BundledBeatmapDownloadRequest` | `beatmapsets/{id}/download?noVideo=1` | Streamed archive, ordered fallback mirrors |
| `DownloadReplayRequest` | `scores/{id}/download` | Stored local replay |
| `GetMenuContentRequest` | `https://assets.ppy.sh/menu-content.json` | Anonymous public asset (absolute URL) |
| `GetBeatmapRequest` | `@"beatmaps/lookup"` | Local (existing) |
| `GetBeatmapSetRequest` | `Type == BeatmapSetLookupType.SetId ? $@"beatmapsets/{ID}" : $@"beatmapsets/lookup?beatmap_id={ID}"` | Local (existing) |
| `GetBeatmapsRequest` | `"beatmaps/?ids[]=" + string.Join("&ids[]=", BeatmapIds)` | Local (existing) |
| `GetBlocksRequest` | `@"blocks"` | Local (existing) |
| `GetChangelogBuildRequest` | `$@"changelog/{name}/{version}"` | Cached anonymous public-page JSON (API v2 rejects anonymous access) |
| `GetChangelogRequest` | `@"changelog"` | Cached anonymous public-page JSON (API v2 rejects anonymous access) |
| `GetChannelRequest` | `$"chat/channels/{channelId}"` | Local (existing) |
| `GetCommentsRequest` | `"comments"` | Local collection; no upstream OAuth or imported official account data |
| `GetFriendsRequest` | `@"friends"` | Local (existing) |
| `GetKudosuRankingsRequest` | `@"rankings/kudosu"` | Local collection; no upstream OAuth or imported official account data |
| `GetMeRequest` | `$@"me/{Ruleset?.ShortName}"` | Local (existing) |
| `GetMessagesRequest` | `$@"chat/channels/{Channel.Id}/messages"` | Local (existing) |
| `GetMyFavouriteBeatmapSetsRequest` | `@"me/beatmapset-favourites"` | Local (existing) |
| `GetNewsRequest` | `"news"` | Cached anonymous public-page JSON (API v2 rejects anonymous access) |
| `GetNotificationsRequest` | `@"notifications"` | Local (existing) |
| `GetScoresRequest` | `$@"beatmaps/{beatmapInfo.OnlineID}/scores"` | Local (existing) |
| `GetSeasonalBackgroundsRequest` | `@"seasonal-backgrounds"` | Local collection; no upstream OAuth or imported official account data |
| `GetSpotlightsRequest` | `"spotlights"` | Local collection; no upstream OAuth or imported official account data |
| `GetTopUsersRequest` | `@"rankings/osu/performance"` | Local (existing) |
| `GetUpdatesRequest` | `@"chat/updates"` | Local (existing) |
| `GetUserBeatmapsRequest` | `$@"users/{userId}/beatmapsets/{type.ToString().ToSnakeCase()}"` | Local (existing) |
| `GetUserKudosuHistoryRequest` | `$"users/{userId}/kudosu"` | Local collection; no upstream OAuth or imported official account data |
| `GetUserMostPlayedBeatmapsRequest` | `$@"users/{userId}/beatmapsets/most_played"` | Local (existing) |
| `GetUserRecentActivitiesRequest` | `$"users/{userId}/recent_activity"` | Local collection; no upstream OAuth or imported official account data |
| `GetUserRequest` | `$@"users/{Lookup}/{Ruleset?.ShortName}?key={lookupType.ToString().ToLowerInvariant()}"` | Local (existing) |
| `GetUserScoresRequest` | `$@"users/{userId}/scores/{type.ToString().ToLowerInvariant()}"` | Local (existing) |
| `GetUsersRequest` | `"users/?ids[]=" + string.Join("&ids[]=", UserIds)` | Local (existing) |
| `GetWikiRequest` | `$"wiki/{language.ToCultureCode()}/{Path}"` | Cached official wiki GitHub markdown, English fallback |
| `JoinChannelRequest` | `$@"chat/channels/{channel.Id}/users/{User!.Id}"` | Local (existing) |
| `LeaveChannelRequest` | `$@"chat/channels/{channel.Id}/users/{User!.Id}"` | Local (existing) |
| `ListChannelsRequest` | `@"chat/channels"` | Local (existing) |
| `ListTagsRequest` | `"tags"` | Local collection; no upstream OAuth or imported official account data |
| `LookupUsersRequest` | `@"users/lookup/?ids[]=" + string.Join(@"&ids[]=", UserIds) + (RulesetId != null ? "&ruleset_id=" + RulesetId : "")` | Local (existing) |
| `MarkChannelAsReadRequest` | `$"chat/channels/{Channel.Id}/mark-as-read/{Message.Id}"` | Local (existing) |
| `PatchBeatmapPackageRequest` | `{BeatmapSubmissionServiceUrl}/beatmapsets/{id}` | Not provided by Shrine; launcher `beatmap_submission = false` hides editor submit entry |
| `PostBeatmapFavouriteRequest` | `$@"beatmapsets/{id}/favourites"` | Local (existing) |
| `PostMessageRequest` | `$@"chat/channels/{Message.ChannelId}/messages"` | Local (existing) |
| `PutBeatmapSetRequest` | `{BeatmapSubmissionServiceUrl}/beatmapsets` | Not provided by Shrine; launcher disables editor submit entry |
| `ReissueVerificationCodeRequest` | `session/verify/reissue` | Not issued: Shrine sessions never require second-factor verification |
| `RemoveBeatmapTagRequest` | `$@"beatmaps/{BeatmapID}/tags/{TagID}"` | Local (existing) |
| `ReplaceBeatmapPackageRequest` | `{BeatmapSubmissionServiceUrl}/beatmapsets/{id}` | Not provided by Shrine; launcher disables editor submit entry |
| `SearchBeatmapSetsRequest` | `@"beatmapsets/search"` | Local (existing) |
| `SearchUsersRequest` | `"search"` | Local (existing) |
| `UnblockUserRequest` | `@$"blocks/{TargetId}"` | Local (existing) |
| `UpdateUserOptionsRequest` | `@"me/options"` | Local (existing) |
| `UploadScreenshot` | `@"screenshots"` | Local |
| `UserReportRequest` | `@"reports"` | Local (existing) |
| `VerificationMailFallbackRequest` | `session/verify/mail-fallback` | Not issued: Shrine sessions never require second-factor verification |
| `VerifySessionRequest` | `session/verify` | Not issued: `session_verification_method` is null |

## Other network surfaces

| Source / request | Destination | Behaviour |
|---|---|---|
| LocalCachedBeatmapMetadataSource | `https://assets.ppy.sh/client-resources/beatmaps.db.bz2` | Public metadata cache; client-owned, not Shrine account data |
| OsuMarkdownImage (outside enumerated folders) | `/media-url?url=...` | Bounded raster-image proxy; pinned public DNS, every redirect validated, 10 MiB cap, 15 s overall, five-minute cache |
| Solo/CreateSoloScoreRequest, SubmitSoloScoreRequest | `beatmaps/{id}/solo/scores[/{token}]` | Existing local token/submission API |
| Profile score lists | `users/{id}/scores/{best,firsts,recent,pinned}` | Local scores, best-per-map, actual first places, persisted pins |
| User map scores | `beatmaps/{id}/scores/users/{user}[/all]` | Local lazer leaderboard score(s) |
| Score pins | `scores/{id}/pin` PUT/DELETE | Owner-only persisted pin set |

## Anonymous upstream checks

On 2026-11-13, curl to official API v2 `news`, `news/{slug}`, `wiki/en/Main_page`, `changelog`, `changelog/lazer/2026.1005.0`, `seasonal-backgrounds`, `spotlights`, `tags`, and `comments?commentable_type=beatmapset&commentable_id=1` all returned HTTP 403 without credentials. Shrine therefore never relies on anonymous API access. Public news/changelog pages expose their real JSON payloads, and the official osu-wiki GitHub repository serves wiki markdown anonymously. Those responses are cached for five minutes (bounded at 256 entries). Official comments, spotlight competitions, and taxonomy votes are not conflated with Shrine users.

## Downloads and search

Both stable `/d/{id}[n]` and lazer `beatmapsets/{id}/download?noVideo=1` stream through Shrine. `[beatmaps].mirror` is tried first, followed by `fallback_mirrors` (default nerinyan then osu.direct). Each archive request has a five-minute timeout; JSON/HTML mirror errors are not forwarded as archives. A stream already started cannot transparently retry a truncated response.

Search maps category to Mino status, mode to `mode`, genre/language to their mirror names; q/sort/nsfw/played/r/c/e are forwarded when present. Shrine applies local played/rank/favourite filtering, NSFW, genre/language, video/storyboard and leaderboard membership after mirror retrieval. Favourites search uses the local favourite set, rather than only intersecting the first public mirror page. Cursor offset is non-negative and advances by 50 upstream rows. Mino currently ignores `sort` (verified title ascending/descending return identical results); global sort parity is therefore limited by the mirror, not claimed. There are no Shrine-owned map submissions, kudosu events, spotlight competitions or tag taxonomy yet.
