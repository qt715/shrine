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
| `DownloadBeatmapSetRequest` | `beatmapsets/{id}/download?noVideo=1` | Streamed archive, ordered fallback mirrors |
| `BundledBeatmapDownloadRequest` | `https://assets.ppy.sh/client-resources/bundled/{id}.osz` | Public bundled archive (absolute URL, no account data) |
| `DownloadReplayRequest` | `scores/{id}/download` | Stored local replay |
| `GetMenuContentRequest` | `https://assets.ppy.sh/menu-content.json` | Anonymous public asset (absolute URL) |
| `GetBeatmapRequest` | `@"beatmaps/lookup"` | Local (existing) |
| `GetBeatmapSetRequest` | `Type == BeatmapSetLookupType.SetId ? $@"beatmapsets/{ID}" : $@"beatmapsets/lookup?beatmap_id={ID}"` | Local (existing) |
| `GetBeatmapsRequest` | `"beatmaps/?ids[]=" + string.Join("&ids[]=", BeatmapIds)` | Local (existing) |
| `GetBlocksRequest` | `@"blocks"` | Local (existing) |
| `GetChangelogBuildRequest` | `$@"changelog/{name}/{version}"` | Empty placeholder: the changelog exists only on osu.ppy.sh, which Shrine doesn't contact |
| `GetChangelogRequest` | `@"changelog"` | Empty placeholder: the changelog exists only on osu.ppy.sh, which Shrine doesn't contact |
| `GetChannelRequest` | `$"chat/channels/{channelId}"` | Local (existing) |
| `GetCommentsRequest` | `"comments"` | Local collection; no upstream OAuth or imported official account data |
| `GetFriendsRequest` | `@"friends"` | Local (existing) |
| `GetKudosuRankingsRequest` | `@"rankings/kudosu"` | Local collection; no upstream OAuth or imported official account data |
| `GetMeRequest` | `$@"me/{Ruleset?.ShortName}"` | Local (existing) |
| `GetMessagesRequest` | `$@"chat/channels/{Channel.Id}/messages"` | Local (existing) |
| `GetMyFavouriteBeatmapSetsRequest` | `@"me/beatmapset-favourites"` | Local (existing) |
| `GetNewsRequest` | `"news"` | Empty placeholder: news exists only on osu.ppy.sh, which Shrine doesn't contact |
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
| LocalCachedBeatmapMetadataSource | `https://assets.ppy.sh/client-resources/online.db.bz2?yyyyMMdd` | Public metadata cache; client-owned, not Shrine account data |
| OsuMarkdownImage (outside enumerated folders) | `/media-url?url=...` | Bounded raster-image proxy; pinned public DNS, every redirect validated, 10 MiB cap, 15 s overall, five-minute cache |
| Solo/CreateSoloScoreRequest, SubmitSoloScoreRequest | `beatmaps/{id}/solo/scores[/{token}]` | Existing local token/submission API |
| Profile score lists | `users/{id}/scores/{best,firsts,recent,pinned}` | Local scores, best-per-map, actual first places, persisted pins |
| User map scores | `beatmaps/{id}/scores/users/{user}[/all]` | Local lazer leaderboard score(s) |
| Score pins | `scores/{id}/pin` PUT/DELETE | Owner-only persisted pin set |

## Anonymous upstream checks

On 2026-11-13, curl to official API v2 `news`, `news/{slug}`, `wiki/en/Main_page`, `changelog`, `changelog/lazer/2026.1005.0`, `seasonal-backgrounds`, `spotlights`, `tags`, and `comments?commentable_type=beatmapset&commentable_id=1` all returned HTTP 403 without credentials. Shrine therefore never relies on anonymous API access. Since 2026-12-01 Shrine sends no requests to osu.ppy.sh (or osu.direct) at all, so news and changelog are empty. Its shared HTTP client refuses redirects to those hosts, and so does the lazer image proxy. Wiki markdown and its images come from the official osu-wiki GitHub repository. Responses are cached for five minutes (bounded at 256 entries). Official comments, spotlight competitions, and taxonomy votes are not conflated with Shrine users.

## Downloads and search

Both stable `/d/{id}[n]` and lazer `beatmapsets/{id}/download?noVideo=1` stream through Shrine. `[beatmaps].mirror` is tried first, followed by `fallback_mirrors`: URL templates with `{id}` and optional `{no_video}`, by default nerinyan, beatconnect.io and sayobot. Each archive request has a five-minute timeout; JSON/HTML mirror errors are not forwarded as archives. A stream already started cannot transparently retry a truncated response. mirror.hinamizawa.ai is a metadata fallback only: its `/d/{id}` answers with JSON pointing at osu.direct.

Search maps category to Mino status (`leaderboard`: `1,2,3,4`; `pending`: `-1,0`), mode to `mode`, genre/language to their mirror names. Mino requires literal commas in status lists, not `%2C`; spaces are encoded as `%20`. Shrine applies local played/rank/favourite filtering, NSFW, genre/language, video/storyboard and leaderboard membership after mirror retrieval. Favourites search uses the local favourite set. Cursor offset is non-negative and advances by 50 upstream rows. Mino currently ignores `sort` and `c=featured_artists` (verified identical result IDs), so global sort parity and FA-only filtering are not claimed; the client's default FA toggle does not break first search. There are no Shrine-owned map submissions, kudosu events, spotlight competitions or tag taxonomy.

## Verification (2026-11-13)

- `cargo test`: 29 passed; `cargo clippy --all-targets -- -D warnings`: clean.
- Isolated stock lazer 2026.1005.0 on private labwc/bwrap, private HOME/XDG/TMP and software GL, against ports 29100/29143. No access to the desktop client or its data.
- Real profile, news, wiki and changelog rendered; default listing with Featured Artists left enabled and empty search rendered results; `harumachi` search rendered results with that toggle still enabled.
- Clicking Download in the real listing streamed `beatmapsets/1905863/download`, then runtime logged `Imported ... Harumachi Clover (VINXIS Dopamine Hit) (Natsuko)!`; details showed the green installed check.
- Default listing HTTP pagination: 47 visible sets in upstream page 1, 48 in page 2, zero overlapping IDs, all leaderboard statuses and non-NSFW. Cursors advance by upstream rows, including filtered rows.
- Network log `/tmp/shrine-content-lazer/home/.local/share/osu/logs/1794560301.network.log`: no failed Shrine HTTP request after the final server start at 09:05:08 UTC. Earlier intentional server restarts generated connection-refused/reconnect messages; rapid search edits also log expected request cancellation.
- Both lazer no-video and stable `/d/557118n` archives: HTTP 200, 1,543,573 bytes, eight ZIP entries, `testzip()` clean. Image proxy: public PNG 200; loopback and link-local metadata targets rejected.
- Screenshots in `/tmp/shrine-content-lazer/`: `profile-scancode.png`, `news-final.png`, `wiki-final.png`, `changelog-relative.png`, `default-listing-verified.png`, `search-verified.png`, `download-import-final.png`.
