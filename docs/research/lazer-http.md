# osu!lazer HTTP and notifications contract for Shrine

Source: [ppy/osu](https://github.com/ppy/osu) as of commit `8b7b8da` (November 2026); paths below are relative to `osu.Game/`. This is a client-side contract transcribed from the checked-out C# source, not a claim about every field osu-web may return. `{api}` means `EndpointConfiguration.APIUrl`; **all API targets below expand to `{api}/api/v2/<target>`**, unless explicitly labelled absolute/root. `{website}` is `WebsiteUrl` and is used for browser links, not implicitly for HTTP API calls. SignalR is a separate protocol.

## Reading the models: missing versus null

The inspected response models have **no `[JsonRequired]` or `Required.Always`**. A missing member is not itself a Newtonsoft error: value types retain their default (0/false/default date/default struct), nullable types retain null, reference types retain their initializer or null. C# nullable annotations and `null!` are not JSON validation. **Explicit JSON null is not equivalent to omission**: null into a non-nullable value type can fail; null into an initialized collection replaces a useful empty collection and can crash consumers. Return arrays/objects, not null, where noted. Unknown JSON members are not represented by these models; do not implement guessed requirements from the public API documentation.

The property tables list every `[JsonProperty]` in the named files, with exact C# types and source lines. Default public members without annotations are mentioned separately where part of the contract. For optional rich profile collections, omission is deserialization-safe, but this is not a guarantee that every possible profile widget tolerates null; send empty collections for a complete server. Consumer-required exceptions are documented below.

## 1. HTTP transport, headers and errors

`Online/API/APIRequest.cs:75` builds `{api}/api/v2/{Target}`. `APIRequest<T>` uses `OsuJsonWebRequest<T>` (`:23`); null decoded top-level responses fail with `ArgumentNullException` (`:41-52`). Untyped `APIRequest` uses `OsuWebRequest` (`:73`) and does not require a JSON response body. Requests without a method override are GET (framework default; the default implementation itself is outside the inspected game files).

`APIRequest.cs:133-141`: `AllowRetryOnTimeout=false`; `Accept-Language=<current language culture code>`; `x-api-version=<APIVersion>`; `Authorization: Bearer <AccessToken>` only when token is nonempty. `APIAccess.cs:87-93`: deployed build version is `AssemblyVersion.Major * 10000 + AssemblyVersion.Minor`; development build version is local date `year*10000+month*100+day` (for a development launch on 2026-11-13: `20261113`, **not a constant**). `OsuWebRequest.cs:19` and `OsuJsonWebRequest.cs:19` set User-Agent `osu!`.

Errors: `APIRequest.cs:214-230,251-254` only attempts displayable decoding if response text contains literal `"error"`; JSON `{ "error": "human-readable message" }` becomes `APIException` with HTTP status and original exception. Bad error JSON is ignored. OAuth errors instead use `hint` if nonempty, otherwise `error`; `message` is parsed but not chosen (`OAuth.cs:217-228`).

401 is **not an automatic replay-after-refresh mechanism**. Token refresh happens proactively when `OAuthToken.IsValid` becomes false (`OAuth.cs:127-150`). `APIAccess.handleWebException` logs out for Unauthorized (and maps exception messages `Unauthorized` and `Forbidden` to that status; `APIAccess.cs:617-635`). This is the exception path of `handleRequest` (`:562-592`), not a promise that every wrapped `APIException` passes through that catch. `/me` failure additionally logs out for APIException statuses below 500 or WebException message Unauthorized (`:415-431`). Logout clears credentials/user/queue (`:689-698`). Three network failures lead to Failing and flush (`:643-651`).

## 2. OAuth

**POST `{api}/oauth/token`**, root URL, not `/api/v2` (`OAuth.cs:46-51,88-93`). `AddParameter` fields (form parameters; precise framework multipart/url-encoding selection UNVERIFIED here):

* password login: `grant_type=password`, `username`, `password`, `client_id`, `client_secret`, `scope=*` (`:178-213`).
* refresh: `grant_type=refresh_token`, `refresh_token`, same `client_id`, `client_secret`, `scope=*` (`:160-175,206-213`).

These are plain `OsuJsonWebRequest<OAuthToken>`, not `APIRequest`, so the shared API headers are not added by this code. Response: `access_token:string`, `expires_in:long`, `refresh_token:string` (`OAuthToken.cs:18-36`). No `token_type` member is consumed. None is JSON-required; operationally **nonempty access_token and expires_in > 30 seconds are required** (`:28`). `expires_in` setter stores now+seconds (`:24-25`); omitted expiry leaves token invalid. Refresh token is optional for the current connection but required for later automatic refresh. A token is saved locally as `access|absoluteExpiry|refresh` (`:38-50`). Refresh Socket/HTTP failures keep the token; other failures clear it (`OAuth.cs:104-118`).

## 3. `/me`, user and statistics

**GET `me/`** without a ruleset or **GET `me/{osu|taiko|fruits|mania}`** (`Requests/GetMeRequest.cs:9-22`), returns `APIMe : APIUser`. `session_verification_method` is nullable enum (`totp` / `mail` enum members; `Responses/APIMe.cs:12-30`); omit or return null to go straight Online. A non-null value enters second-factor state (`APIAccess.cs:434-443`). `score_processing_notice_url:string` defaults empty.

Login reads the whole user, `is_supporter`, `last_visit`, `pm_friends_only`, score-processing URL and verification method (`LocalUserState.cs:75-82,105-119`; `APIAccess.cs:434-441`). Missing `last_visit` means *hide online presence* and sets Offline user presence, not login failure. Use actual `id > 1` and a useful username. On user change, `Online/LocalUserStatisticsProvider.cs:64-82` requests `users/{id}/{ruleset}?key=id` for every installed legacy ruleset. It consumes `u.Statistics`, whose getter creates an empty `UserStatistics` if missing (`APIUser.cs:239-250`), rather than requiring `statistics_rulesets` on `/me`.

`statistics_rulesets` is a dictionary keyed by short names `osu`, `taiko`, `fruits`, `mania`. `statistics` is one `UserStatistics`. Statistics `hit_accuracy` is percentage (0..100), whereas score `accuracy` is fraction (0..1) (`Users/UserStatistics.cs:58-62`). Statistics `level` and `grade_counts` are structs and safely default; `variants` is an optional list. This checkout has `country_rank`, **not `rank:{country:...}`** in UserStatistics. APIUser has `country_code`, **no annotated `country` property**: the unused private `Country` nested class at `APIUser.cs:329-333` has `code` but is not connected to a user member. `country` from a server would not fill `country_code`.

For rich profiles send empty `groups`, `previous_usernames`, achievements/history/banner arrays and `profile_order`; no startup dereference requiring them was found. Group badges and previous-usernames widgets null-check (`Overlays/Profile/Header/Components/GroupBadgeFlow.cs:27`; `PreviousUsernamesDisplay.cs:118`). `daily_challenge_user_stats` has an initialized object; do not explicitly null it: the profile display dereferences it (`DailyChallengeStatsDisplay.cs:164`). `cover` is optional and `cover_url` writes a new cover (`APIUser.cs:70-92`). APIUser `statistics` setter dereferences a supplied null if statistics already exists (`:245-247`); omit it or send an object.

Nested layout: `rank_highest={rank,updated_at}`; `cover={custom_url,url,id}`; `kudosu={total,available}`; APIUser batch `global_rank={rank,ruleset_id}`; UserStatistics `level={current,progress}`, `grade_counts={ssh,ss,sh,s,a}`, `variants=[{country_rank,global_rank,mode,pp,variant}]` where variant strings are `4k`/`7k`. The tables below include these nested members; `Country.code` is listed only as unused source, not an APIUser wire field.

### APIUser

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `int` | `Id` | `Online/API/Requests/Responses/APIUser.cs:26` |
| `join_date` | `DateTimeOffset` | `JoinDate` | `Online/API/Requests/Responses/APIUser.cs:29` |
| `username` | `string` | `Username` | `Online/API/Requests/Responses/APIUser.cs:32` |
| `previous_usernames` | `string[]` | `PreviousUsernames` | `Online/API/Requests/Responses/APIUser.cs:35` |
| `rank_highest` | `UserRankHighest` | `RankHighest` | `Online/API/Requests/Responses/APIUser.cs:38` |
| `rank` | `int` | `Rank` | `Online/API/Requests/Responses/APIUser.cs:44` |
| `updated_at` | `DateTimeOffset` | `UpdatedAt` | `Online/API/Requests/Responses/APIUser.cs:47` |
| `country_code` | `string` | `countryCodeString` | `Online/API/Requests/Responses/APIUser.cs:51` |
| `team` | `APITeam` | `Team` | `Online/API/Requests/Responses/APIUser.cs:60` |
| `profile_colour` | `string` | `Colour` | `Online/API/Requests/Responses/APIUser.cs:64` |
| `avatar_url` | `string` | `AvatarUrl` | `Online/API/Requests/Responses/APIUser.cs:67` |
| `cover_url` | `string` | `CoverUrl` | `Online/API/Requests/Responses/APIUser.cs:70` |
| `cover` | `UserCover` | `Cover` | `Online/API/Requests/Responses/APIUser.cs:77` |
| `custom_url` | `string` | `CustomUrl` | `Online/API/Requests/Responses/APIUser.cs:83` |
| `url` | `string` | `Url` | `Online/API/Requests/Responses/APIUser.cs:87` |
| `id` | `int?` | `Id` | `Online/API/Requests/Responses/APIUser.cs:91` |
| `is_admin` | `bool` | `IsAdmin` | `Online/API/Requests/Responses/APIUser.cs:95` |
| `is_supporter` | `bool` | `IsSupporter` | `Online/API/Requests/Responses/APIUser.cs:98` |
| `support_level` | `int` | `SupportLevel` | `Online/API/Requests/Responses/APIUser.cs:101` |
| `is_gmt` | `bool` | `IsGMT` | `Online/API/Requests/Responses/APIUser.cs:104` |
| `is_qat` | `bool` | `IsQAT` | `Online/API/Requests/Responses/APIUser.cs:107` |
| `is_bng` | `bool` | `IsBNG` | `Online/API/Requests/Responses/APIUser.cs:110` |
| `is_bot` | `bool` | `IsBot` | `Online/API/Requests/Responses/APIUser.cs:113` |
| `is_active` | `bool` | `Active` | `Online/API/Requests/Responses/APIUser.cs:116` |
| `is_online` | `bool` | `WasRecentlyOnline` | `Online/API/Requests/Responses/APIUser.cs:124` |
| `pm_friends_only` | `bool` | `PMFriendsOnly` | `Online/API/Requests/Responses/APIUser.cs:127` |
| `interests` | `string` | `Interests` | `Online/API/Requests/Responses/APIUser.cs:130` |
| `occupation` | `string` | `Occupation` | `Online/API/Requests/Responses/APIUser.cs:133` |
| `title` | `string` | `Title` | `Online/API/Requests/Responses/APIUser.cs:136` |
| `location` | `string` | `Location` | `Online/API/Requests/Responses/APIUser.cs:139` |
| `last_visit` | `DateTimeOffset?` | `LastVisit` | `Online/API/Requests/Responses/APIUser.cs:142` |
| `twitter` | `string` | `Twitter` | `Online/API/Requests/Responses/APIUser.cs:145` |
| `discord` | `string` | `Discord` | `Online/API/Requests/Responses/APIUser.cs:148` |
| `website` | `string` | `Website` | `Online/API/Requests/Responses/APIUser.cs:151` |
| `post_count` | `int` | `PostCount` | `Online/API/Requests/Responses/APIUser.cs:154` |
| `comments_count` | `int` | `CommentsCount` | `Online/API/Requests/Responses/APIUser.cs:157` |
| `follower_count` | `int` | `FollowerCount` | `Online/API/Requests/Responses/APIUser.cs:160` |
| `mapping_follower_count` | `int` | `MappingFollowerCount` | `Online/API/Requests/Responses/APIUser.cs:163` |
| `favourite_beatmapset_count` | `int` | `FavouriteBeatmapsetCount` | `Online/API/Requests/Responses/APIUser.cs:166` |
| `graveyard_beatmapset_count` | `int` | `GraveyardBeatmapsetCount` | `Online/API/Requests/Responses/APIUser.cs:169` |
| `loved_beatmapset_count` | `int` | `LovedBeatmapsetCount` | `Online/API/Requests/Responses/APIUser.cs:172` |
| `ranked_beatmapset_count` | `int` | `RankedBeatmapsetCount` | `Online/API/Requests/Responses/APIUser.cs:175` |
| `pending_beatmapset_count` | `int` | `PendingBeatmapsetCount` | `Online/API/Requests/Responses/APIUser.cs:178` |
| `guest_beatmapset_count` | `int` | `GuestBeatmapsetCount` | `Online/API/Requests/Responses/APIUser.cs:181` |
| `nominated_beatmapset_count` | `int` | `NominatedBeatmapsetCount` | `Online/API/Requests/Responses/APIUser.cs:184` |
| `scores_best_count` | `int` | `ScoresBestCount` | `Online/API/Requests/Responses/APIUser.cs:187` |
| `scores_first_count` | `int` | `ScoresFirstCount` | `Online/API/Requests/Responses/APIUser.cs:190` |
| `scores_recent_count` | `int` | `ScoresRecentCount` | `Online/API/Requests/Responses/APIUser.cs:193` |
| `scores_pinned_count` | `int` | `ScoresPinnedCount` | `Online/API/Requests/Responses/APIUser.cs:196` |
| `beatmap_playcounts_count` | `int` | `BeatmapPlayCountsCount` | `Online/API/Requests/Responses/APIUser.cs:199` |
| `playstyle` | `string[]` | `playStyle` | `Online/API/Requests/Responses/APIUser.cs:202` |
| `playmode` | `string` | `PlayMode` | `Online/API/Requests/Responses/APIUser.cs:210` |
| `profile_hue` | `int?` | `ProfileHue` | `Online/API/Requests/Responses/APIUser.cs:213` |
| `profile_order` | `string[]` | `ProfileOrder` | `Online/API/Requests/Responses/APIUser.cs:216` |
| `kudosu` | `KudosuCount` | `Kudosu` | `Online/API/Requests/Responses/APIUser.cs:219` |
| `total` | `int` | `Total` | `Online/API/Requests/Responses/APIUser.cs:224` |
| `available` | `int` | `Available` | `Online/API/Requests/Responses/APIUser.cs:227` |
| `statistics` | `UserStatistics` | `Statistics` | `Online/API/Requests/Responses/APIUser.cs:239` |
| `global_rank` | `GlobalRank` | `Rank` | `Online/API/Requests/Responses/APIUser.cs:254` |
| `rank` | `int?` | `Rank` | `Online/API/Requests/Responses/APIUser.cs:260` |
| `ruleset_id` | `int` | `RulesetId` | `Online/API/Requests/Responses/APIUser.cs:263` |
| `rank_history` | `APIRankHistory` | `rankHistory` | `Online/API/Requests/Responses/APIUser.cs:267` |
| `active_tournament_banners` | `TournamentBanner[]` | `TournamentBanners` | `Online/API/Requests/Responses/APIUser.cs:273` |
| `badges` | `Badge[]` | `Badges` | `Online/API/Requests/Responses/APIUser.cs:276` |
| `user_achievements` | `APIUserAchievement[]` | `Achievements` | `Online/API/Requests/Responses/APIUser.cs:279` |
| `monthly_playcounts` | `APIUserHistoryCount[]` | `MonthlyPlayCounts` | `Online/API/Requests/Responses/APIUser.cs:282` |
| `replays_watched_counts` | `APIUserHistoryCount[]` | `ReplaysWatchedCounts` | `Online/API/Requests/Responses/APIUser.cs:285` |
| `statistics_rulesets` | `Dictionary<string, UserStatistics>` | `RulesetsStatistics` | `Online/API/Requests/Responses/APIUser.cs:293` |
| `groups` | `APIUserGroup[]` | `Groups` | `Online/API/Requests/Responses/APIUser.cs:297` |
| `daily_challenge_user_stats` | `APIUserDailyChallengeStatistics` | `DailyChallengeStatistics` | `Online/API/Requests/Responses/APIUser.cs:300` |
| `matchmaking_stats` | `APIUserMatchmakingStatistics[]` | `MatchmakingStatistics` | `Online/API/Requests/Responses/APIUser.cs:303` |
| `code` | `string` | `Code` | `Online/API/Requests/Responses/APIUser.cs:331` |

### APIMe

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `session_verification_method` | `SessionVerificationMethod?` | `SessionVerificationMethod` | `Online/API/Requests/Responses/APIMe.cs:12` |
| `score_processing_notice_url` | `string` | `ScoreProcessingNoticeUrl` | `Online/API/Requests/Responses/APIMe.cs:18` |

### UserStatistics

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `User` | `APIUser` | `User` | `Users/UserStatistics.cs:22` |
| `level` | `LevelInfo` | `Level` | `Users/UserStatistics.cs:25` |
| `current` | `int` | `Current` | `Users/UserStatistics.cs:30` |
| `progress` | `int` | `Progress` | `Users/UserStatistics.cs:33` |
| `is_ranked` | `bool` | `IsRanked` | `Users/UserStatistics.cs:37` |
| `global_rank` | `int?` | `GlobalRank` | `Users/UserStatistics.cs:40` |
| `global_rank_percent` | `float?` | `GlobalRankPercent` | `Users/UserStatistics.cs:43` |
| `country_rank` | `int?` | `CountryRank` | `Users/UserStatistics.cs:46` |
| `pp` | `decimal?` | `PP` | `Users/UserStatistics.cs:52` |
| `ranked_score` | `long` | `RankedScore` | `Users/UserStatistics.cs:55` |
| `hit_accuracy` | `double` | `Accuracy` | `Users/UserStatistics.cs:58` |
| `play_count` | `int` | `PlayCount` | `Users/UserStatistics.cs:64` |
| `play_time` | `int?` | `PlayTime` | `Users/UserStatistics.cs:67` |
| `total_score` | `long` | `TotalScore` | `Users/UserStatistics.cs:70` |
| `total_hits` | `int` | `TotalHits` | `Users/UserStatistics.cs:73` |
| `maximum_combo` | `int` | `MaxCombo` | `Users/UserStatistics.cs:76` |
| `replays_watched_by_others` | `int` | `ReplaysWatched` | `Users/UserStatistics.cs:79` |
| `grade_counts` | `Grades` | `GradesCount` | `Users/UserStatistics.cs:82` |
| `variants` | `List<Variant>` | `Variants` | `Users/UserStatistics.cs:85` |
| `ssh` | `int?` | `SSPlus` | `Users/UserStatistics.cs:91` |
| `ss` | `int` | `SS` | `Users/UserStatistics.cs:94` |
| `sh` | `int?` | `SPlus` | `Users/UserStatistics.cs:97` |
| `s` | `int` | `S` | `Users/UserStatistics.cs:100` |
| `a` | `int` | `A` | `Users/UserStatistics.cs:103` |
| `country_rank` | `int?` | `CountryRank` | `Users/UserStatistics.cs:147` |
| `global_rank` | `int?` | `GlobalRank` | `Users/UserStatistics.cs:150` |
| `mode` | `string` | `Mode` | `Users/UserStatistics.cs:153` |
| `pp` | `decimal` | `PP` | `Users/UserStatistics.cs:156` |
| `variant` | `RulesetVariant` | `VariantType` | `Users/UserStatistics.cs:159` |

### APIUserGroup

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `colour` | `string?` | `Colour` | `Online/API/Requests/Responses/APIUserGroup.cs:10` |
| `has_listing` | `bool` | `HasListings` | `Online/API/Requests/Responses/APIUserGroup.cs:13` |
| `has_playmodes` | `bool` | `HasPlaymodes` | `Online/API/Requests/Responses/APIUserGroup.cs:16` |
| `id` | `int` | `Id` | `Online/API/Requests/Responses/APIUserGroup.cs:19` |
| `identifier` | `string` | `Identifier` | `Online/API/Requests/Responses/APIUserGroup.cs:22` |
| `is_probationary` | `bool` | `IsProbationary` | `Online/API/Requests/Responses/APIUserGroup.cs:25` |
| `name` | `string` | `Name` | `Online/API/Requests/Responses/APIUserGroup.cs:28` |
| `short_name` | `string` | `ShortName` | `Online/API/Requests/Responses/APIUserGroup.cs:31` |
| `playmodes` | `string[]?` | `Playmodes` | `Online/API/Requests/Responses/APIUserGroup.cs:34` |

### APIUserDailyChallengeStatistics

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `user_id` | `int` | `UserID` | `Online/API/Requests/Responses/APIUserDailyChallengeStatistics.cs:11` |
| `daily_streak_best` | `int` | `DailyStreakBest` | `Online/API/Requests/Responses/APIUserDailyChallengeStatistics.cs:14` |
| `daily_streak_current` | `int` | `DailyStreakCurrent` | `Online/API/Requests/Responses/APIUserDailyChallengeStatistics.cs:17` |
| `weekly_streak_best` | `int` | `WeeklyStreakBest` | `Online/API/Requests/Responses/APIUserDailyChallengeStatistics.cs:20` |
| `weekly_streak_current` | `int` | `WeeklyStreakCurrent` | `Online/API/Requests/Responses/APIUserDailyChallengeStatistics.cs:23` |
| `top_10p_placements` | `int` | `Top10PercentPlacements` | `Online/API/Requests/Responses/APIUserDailyChallengeStatistics.cs:26` |
| `top_50p_placements` | `int` | `Top50PercentPlacements` | `Online/API/Requests/Responses/APIUserDailyChallengeStatistics.cs:29` |
| `playcount` | `int` | `PlayCount` | `Online/API/Requests/Responses/APIUserDailyChallengeStatistics.cs:32` |
| `last_update` | `DateTimeOffset?` | `LastUpdate` | `Online/API/Requests/Responses/APIUserDailyChallengeStatistics.cs:35` |
| `last_weekly_streak` | `DateTimeOffset?` | `LastWeeklyStreak` | `Online/API/Requests/Responses/APIUserDailyChallengeStatistics.cs:38` |

### APIUserMatchmakingStatistics

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `user_id` | `int` | `UserId` | `Online/API/Requests/Responses/APIUserMatchmakingStatistics.cs:10` |
| `pool_id` | `int` | `PoolId` | `Online/API/Requests/Responses/APIUserMatchmakingStatistics.cs:13` |
| `rating` | `int` | `Rating` | `Online/API/Requests/Responses/APIUserMatchmakingStatistics.cs:16` |
| `rank` | `int?` | `Rank` | `Online/API/Requests/Responses/APIUserMatchmakingStatistics.cs:19` |
| `plays` | `int` | `Plays` | `Online/API/Requests/Responses/APIUserMatchmakingStatistics.cs:22` |
| `total_points` | `int` | `TotalPoints` | `Online/API/Requests/Responses/APIUserMatchmakingStatistics.cs:25` |
| `first_placements` | `int` | `FirstPlacements` | `Online/API/Requests/Responses/APIUserMatchmakingStatistics.cs:28` |
| `is_rating_provisional` | `bool` | `IsRatingProvisional` | `Online/API/Requests/Responses/APIUserMatchmakingStatistics.cs:31` |
| `pool` | `APIMatchmakingPool` | `Pool` | `Online/API/Requests/Responses/APIUserMatchmakingStatistics.cs:34` |

### APIMatchmakingPool

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `int` | `Id` | `Online/API/Requests/Responses/APIMatchmakingPool.cs:10` |
| `name` | `string` | `Name` | `Online/API/Requests/Responses/APIMatchmakingPool.cs:13` |
| `active` | `bool` | `Active` | `Online/API/Requests/Responses/APIMatchmakingPool.cs:16` |
| `ruleset_id` | `int` | `RulesetId` | `Online/API/Requests/Responses/APIMatchmakingPool.cs:19` |
| `variant_id` | `int` | `VariantId` | `Online/API/Requests/Responses/APIMatchmakingPool.cs:22` |

### APITeam

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `int` | `Id` | `Online/API/Requests/Responses/APITeam.cs:11` |
| `name` | `string` | `Name` | `Online/API/Requests/Responses/APITeam.cs:14` |
| `short_name` | `string` | `ShortName` | `Online/API/Requests/Responses/APITeam.cs:17` |
| `flag_url` | `string?` | `FlagUrl` | `Online/API/Requests/Responses/APITeam.cs:20` |

### TournamentBanner

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `int` | `Id` | `Users/TournamentBanner.cs:10` |
| `tournament_id` | `int` | `TournamentId` | `Users/TournamentBanner.cs:13` |
| `image` | `string` | `ImageLowRes` | `Users/TournamentBanner.cs:16` |
| `image@2x` | `string` | `Image` | `Users/TournamentBanner.cs:19` |

### Badge

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `awarded_at` | `DateTimeOffset` | `AwardedAt` | `Users/Badge.cs:13` |
| `description` | `string` | `Description` | `Users/Badge.cs:16` |
| `image@2x_url` | `string` | `ImageUrl` | `Users/Badge.cs:19` |
| `image_url` | `string` | `ImageUrlLowRes` | `Users/Badge.cs:22` |
| `url` | `string` | `Url` | `Users/Badge.cs:25` |

### APIUserAchievement

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `achievement_id` | `int` | `ID` | `Online/API/Requests/Responses/APIUserAchievement.cs:11` |
| `achieved_at` | `DateTimeOffset` | `AchievedAt` | `Online/API/Requests/Responses/APIUserAchievement.cs:14` |

### APIUserHistoryCount

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `start_date` | `DateTime` | `Date` | `Online/API/Requests/Responses/APIUserHistoryCount.cs:11` |
| `count` | `long` | `Count` | `Online/API/Requests/Responses/APIUserHistoryCount.cs:14` |

### APIRankHistory

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `mode` | `string` | `Mode` | `Online/API/Requests/Responses/APIRankHistory.cs:12` |
| `data` | `int[]` | `Data` | `Online/API/Requests/Responses/APIRankHistory.cs:15` |

## 4. Automatic startup / login traffic

This is **conditional**, not a fixed serial list. `APIAccess` obtains credentials then fetches `/me`; user-change listeners and persistent socket connectors trigger follow-ups. Public content can be fetched without logging in via `PerformAsync`, while `Queue` fails immediately in Offline (`APIAccess.cs:657-669`).

| Trigger | Method and target | Parameters | Response / safe empty content | Source |
|---|---|---|---|---|
| login/reconnect | POST root `{api}/oauth/token`, GET `me/` | see above | OAuthToken; APIMe | `Online/API/APIAccess.cs:318-460` |
| `SetLocalUser` | GET `friends` | none | `List<APIRelation>`, `[]` | `Online/API/LocalUserState.cs:75-82,165-183`; `Requests/GetFriendsRequest.cs:9-11` |
| same | GET `blocks` | none | `List<APIRelation>`, `[]` | `LocalUserState.cs:186-207`; `Requests/GetBlocksRequest.cs:9-11` |
| same | GET `me/beatmapset-favourites` | none | `GetMyFavouriteBeatmapSetsResponse`, `{"beatmapset_ids":[]}` | `LocalUserState.cs:210-225`; `Requests/GetMyFavouriteBeatmapSetsRequest.cs:8-10` |
| real local user id > 1 | GET `users/{id}/{ruleset}?key=id` for each installed legacy ruleset | ruleset short name | APIUser (statistics getter defaults object) | `Online/LocalUserStatisticsProvider.cs:64-82` |
| notifications connector starts/reconnects | GET `notifications`, then WebSocket at returned URL | no query; Bearer | APINotificationsBundle, requires valid `notification_endpoint` | `Online/Notifications/WebSocket/WebSocketNotificationsClientConnector.cs:30-45` |
| Chat manager load and notification socket connected | GET `chat/updates` | `since=0`, `includes[]=presence` | `{"presence":[],"messages":[]}` | `Online/Chat/ChannelManager.cs:112-126`; `WebSocketChatClient.cs:41-47,77-94` |
| presence received | GET `chat/channels` | none | `List<Channel>`, `[]` | `ChannelManager.cs:119,456-485` |
| initial/default public channels | PUT `chat/channels/{channel_id}/users/{local_user_id}` | none | untyped success, no JSON model | `ChannelManager.cs:44-49,469-475,651`; `Requests/JoinChannelRequest.cs:19-26` |
| joined channel initial history | GET `chat/channels/{id}/messages` | none | `List<Message>`, `[]` | `ChannelManager.cs:495-506` |
| transition Online and every 60 seconds thereafter | POST `chat/ack` | optional `since=<last message id>`, `history_since=<silence id>` | `{"silences":[]}` | `ChannelManager.cs:125-126,514-543`; `Requests/ChatAckRequest.cs:26-37` |
| seasonal loader load, once per session if not already cached | GET `seasonal-backgrounds` | none | `{"ends_at":"2026-01-01T00:00:00Z","backgrounds":[]}` | `Graphics/Backgrounds/SeasonalBackgroundLoader.cs:36-64`; `Requests/GetSeasonalBackgroundsRequest.cs:8-10` |
| menu banner enabled, then every 5 minutes | GET **absolute** `https://assets.ppy.sh/menu-content.json` | none | `{"images":[]}` | `Screens/Menu/OnlineMenuBanner.cs:59-96`; `Requests/GetMenuContentRequest.cs:8-11` |
| local metadata cache missing/older than month | GET **absolute** `https://assets.ppy.sh/client-resources/online.db.bz2?yyyyMMdd` | bare current UTC date query | bzip2-compressed SQLite, not JSON | `Beatmaps/LocalCachedBeatmapMetadataSource.cs:33-70,183` |
| only if metadata hub publishes a daily challenge | GET `rooms/{room_id}` | none | Room; useful minimum `{"id":1,"playlist":[]}` (actual challenge needs playlist beatmap + set) | `Screens/Menu/DailyChallengeButton.cs:100-110,138-174`; `Online/Rooms/GetRoomRequest.cs:8-17` |
| optional configured liveness probe on reconnection/each minute | GET absolute `Endpoints.LivenessProbeUrl` | none | LivenessProbeResponse; non-down permits connection | `APIAccess.cs:224-235,250-278` |

`GetSystemTitleRequest` does **not exist in this checkout** (whole game C# search); no endpoint can responsibly be inferred from that name. `MenuTipDisplay` gets a random one of 30 localised tips; no HTTP (`Screens/Menu/MenuTipDisplay.cs:74-79,121-150`). Daily challenge metadata is obtained from the metadata SignalR client, not a dedicated startup REST request. `GetNewsRequest` is **not automatically issued at app startup**: `NewsOverlay.cs:74-97` explicitly defers it until first pop-in. When viewed: **GET `news`**, optional `year`, cursor parameters; response `news_posts:IEnumerable<APINewsPost>`, `news_sidebar:APINewsSidebar`, inherited `cursor:Cursor` (`GetNewsRequest.cs:20-33`; `GetNewsResponse.cs:12-18`). Safe response is `{"news_posts":[],"news_sidebar":{"current_year":2026,"news_posts":[],"years":[]},"cursor":null}`.

Friends/blocks arrays are consumed via LINQ without null checks. Favourites `beatmapset_ids` is `.ToHashSet()` without a null check (`LocalUserState.cs:173-174,194-195,218-219`). Channel list is foreach'ed (`ChannelManager.cs:469`); ack silences are foreach'ed (`:528`); return arrays not null. Seasonal empty list is safe: `.Any()==true` guards actual selection (`SeasonalBackgroundLoader.cs:80-90`). Menu images are iterated, so use `[]` not null (`APIMenuContent.cs:22,31`).

Second factor, only if deliberately enabled: POST `session/verify` form `verification_key`, untyped success; failure may provide `method:SessionVerificationMethod?` (`Requests/VerifySessionRequest.cs:30-47`). User actions can POST `session/verify/reissue` (no body; `ReissueVerificationCodeRequest.cs:11-20`) or POST `session/verify/mail-fallback` (no body; `VerificationMailFallbackRequest.cs:11-17`). Ordinary Shrine login should omit `/me.session_verification_method` if no 2FA implementation is provided.

Local settings changes, not an unconditional startup request: PUT `me/options`, JSON `{"user":{"pm_friends_only":true}}`, returns APIMe (`Requests/UpdateUserOptionsRequest.cs:14-35`; `LocalUserState.cs:122-160`).

### APIRelation

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `target_id` | `int` | `TargetID` | `Online/API/Requests/Responses/APIRelation.cs:11` |
| `relation_type` | `RelationType` | `RelationType` | `Online/API/Requests/Responses/APIRelation.cs:14` |
| `mutual` | `bool` | `Mutual` | `Online/API/Requests/Responses/APIRelation.cs:17` |
| `target` | `APIUser?` | `TargetUser` | `Online/API/Requests/Responses/APIRelation.cs:20` |

### GetMyFavouriteBeatmapSetsResponse

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `beatmapset_ids` | `int[]` | `BeatmapSetIds` | `Online/API/Requests/Responses/GetMyFavouriteBeatmapSetsResponse.cs:10` |

### APISeasonalBackgrounds

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `ends_at` | `DateTimeOffset` | `EndDate` | `Online/API/Requests/Responses/APISeasonalBackgrounds.cs:14` |
| `backgrounds` | `List<APISeasonalBackground>` | `Backgrounds` | `Online/API/Requests/Responses/APISeasonalBackgrounds.cs:17` |
| `url` | `string` | `Url` | `Online/API/Requests/Responses/APISeasonalBackgrounds.cs:23` |

### APIMenuContent

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `images` | `APIMenuImage[]` | `Images` | `Online/API/Requests/Responses/APIMenuContent.cs:14` |

### APIMenuImage

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `image` | `string` | `Image` | `Online/API/Requests/Responses/APIMenuImage.cs:14` |
| `url` | `string` | `Url` | `Online/API/Requests/Responses/APIMenuImage.cs:20` |
| `begins` | `DateTimeOffset?` | `Begins` | `Online/API/Requests/Responses/APIMenuImage.cs:30` |
| `expires` | `DateTimeOffset?` | `Expires` | `Online/API/Requests/Responses/APIMenuImage.cs:36` |

### GetNewsResponse

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `news_posts` | `IEnumerable<APINewsPost>` | `NewsPosts` | `Online/API/Requests/GetNewsResponse.cs:14` |
| `news_sidebar` | `APINewsSidebar` | `SidebarMetadata` | `Online/API/Requests/GetNewsResponse.cs:17` |

### APINewsPost

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `long` | `Id` | `Online/API/Requests/Responses/APINewsPost.cs:14` |
| `author` | `string` | `Author` | `Online/API/Requests/Responses/APINewsPost.cs:19` |
| `edit_url` | `string` | `EditUrl` | `Online/API/Requests/Responses/APINewsPost.cs:26` |
| `first_image` | `string` | `FirstImage` | `Online/API/Requests/Responses/APINewsPost.cs:29` |
| `published_at` | `DateTimeOffset` | `PublishedAt` | `Online/API/Requests/Responses/APINewsPost.cs:32` |
| `updated_at` | `DateTimeOffset` | `UpdatedAt` | `Online/API/Requests/Responses/APINewsPost.cs:35` |
| `slug` | `string` | `Slug` | `Online/API/Requests/Responses/APINewsPost.cs:38` |
| `title` | `string` | `Title` | `Online/API/Requests/Responses/APINewsPost.cs:43` |
| `preview` | `string` | `Preview` | `Online/API/Requests/Responses/APINewsPost.cs:52` |

### APINewsSidebar

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `current_year` | `int` | `CurrentYear` | `Online/API/Requests/Responses/APINewsSidebar.cs:13` |
| `news_posts` | `IEnumerable<APINewsPost>` | `NewsPosts` | `Online/API/Requests/Responses/APINewsSidebar.cs:16` |
| `years` | `int[]` | `Years` | `Online/API/Requests/Responses/APINewsSidebar.cs:19` |

## 5. Beatmap metadata and lookup

* **GET `beatmaps/lookup`**: optional `id` if >0, `checksum` if nonempty, `filename` if nonempty; response APIBeatmap (`Requests/GetBeatmapRequest.cs:22-43`). The metadata updater deliberately calls it with **checksum and filename, not the claimed online ID**, because imported files may contain bogus IDs (`Beatmaps/APIBeatmapMetadataSource.cs:36`; `BeatmapUpdaterMetadataLookup.cs:47-55`). Its consumer reads `id`, `beatmapset_id`, `user_id`, `status`, `checksum`, `last_updated`, and optional nested `beatmapset.status/ranked_date/submitted_date` (`APIBeatmapMetadataSource.cs:56-68`). Failed API lookup resets online info in the updater (`BeatmapUpdaterMetadataLookup.cs:59-63`); do not return `{}` to mean “not found”.
* **GET `beatmapsets/{id}`** (set ID), or **GET `beatmapsets/lookup?beatmap_id={id}`** (difficulty ID); response APIBeatmapSet (`Requests/GetBeatmapSetRequest.cs:8-29`). PostProcess foreach'es `Response.Beatmaps` and assigns each `.BeatmapSet=Response`: omission defaults `[]`, explicit null breaks. Song select persists a set lookup (`Screens/Select/RealmPopulatingOnlineLookupSource.cs:41-73`) and updates per-map online hash/status/tags (`:89-105`). No `BeatmapOnlineLookupQueue` class exists in the searched checkout; the concrete implementation here is `BeatmapUpdaterMetadataLookup` + metadata sources.
* Default updater scope is local-cache-first (`Beatmaps/BeatmapUpdater.cs:44-52`); local source downloaded database can satisfy the lookup without any call to Shrine (`BeatmapUpdaterMetadataLookup.cs:116-123`). `OnlineFirst` bypasses the cache when API is available. **Endpoint replacement does not redirect the hard-coded assets.ppy.sh cache**. A private server with private map identities must account for that client behavior.
* `checksum` is the online MD5, compared with local MD5 before applying status (`BeatmapUpdaterMetadataLookup.cs:68-80`). Lookup permits filename fallback; score token verification is expected to verify exact beatmap hash again (`:47-55`).

`BeatmapOnlineStatus` (`Beatmaps/BeatmapOnlineStatus.cs:17-41`): LocallyModified=-4, None=-3, Graveyard=-2, WIP=-1, Pending=0, Ranked=1, Approved=2, Qualified=3, Loved=4. JSON model property is **`status`**, not a consumed `ranked` integer field. Newtonsoft can also accept enum names, but integer values above are unambiguous. Only Ranked/Approved grant PP (`:46-47`).

APIBeatmap extra public unannotated `BPM:double` (`APIBeatmap.cs:115`) can be populated by case-insensitive `bpm`. APIBeatmapSet unannotated `Title:string`, `Artist:string`, `Source:string` accept `title`, `artist`, `source` (`APIBeatmapSet.cs:73,78,149`); these default empty. `user` setter dereferences `.Id`, so **do not return `user:null`** (`:102-105`); omit it and use `user_id` + `creator` if detailed author is unavailable. `Author` itself is initialized. Genre/language structs have unannotated `Id:int`, `Name:string` (`BeatmapSetOnlineGenre.cs:8-9`, `BeatmapSetOnlineLanguage.cs:8-9`).

`covers` is a value struct, not required to deserialize. Explicit annotated high-resolution names are **`cover@2x`, `card@2x`, `list@2x`**, all `string` (`BeatmapSetOnlineCovers.cs:12-23`). Unannotated low-resolution members are **`CoverLowRes`, `CardLowRes`, `ListLowRes`**, each `string` (`:10,15,20`); bare `cover`, `card`, `list` do not map to these low-res members (and case-insensitive `cover` would instead match C# `Cover` if Newtonsoft fallback matches underlying name; use the explicit @2x keys). API models can deserialize with absent covers, but visual cover fetching needs useful image URLs. Do not send null for value-type covers/availability/genre/language.

Nested objects: `failtimes={fail:int[]?,exit:int[]?}`; `top_tag_ids=[{tag_id:long,count:int}]`; `owners=[{id:int,username:string}]`; `availability={download_disabled:bool,more_information:string}`; `hype={current:int,required:int}`; `nominations_summary={current:int,required_meta:{main_ruleset:int,non_main_ruleset:int}}`; `current_nominations=[{beatmapset_id:int,reset:bool,rulesets:string[]?,user_id:int}]`.

### APIBeatmap

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `int` | `OnlineID` | `Online/API/Requests/Responses/APIBeatmap.cs:16` |
| `beatmapset_id` | `int` | `OnlineBeatmapSetID` | `Online/API/Requests/Responses/APIBeatmap.cs:19` |
| `status` | `BeatmapOnlineStatus` | `Status` | `Online/API/Requests/Responses/APIBeatmap.cs:22` |
| `checksum` | `string` | `Checksum` | `Online/API/Requests/Responses/APIBeatmap.cs:25` |
| `user_id` | `int` | `AuthorID` | `Online/API/Requests/Responses/APIBeatmap.cs:28` |
| `beatmapset` | `APIBeatmapSet?` | `BeatmapSet` | `Online/API/Requests/Responses/APIBeatmap.cs:31` |
| `playcount` | `int` | `PlayCount` | `Online/API/Requests/Responses/APIBeatmap.cs:34` |
| `current_user_playcount` | `int` | `UserPlayCount` | `Online/API/Requests/Responses/APIBeatmap.cs:37` |
| `passcount` | `int` | `PassCount` | `Online/API/Requests/Responses/APIBeatmap.cs:40` |
| `mode_int` | `int` | `RulesetID` | `Online/API/Requests/Responses/APIBeatmap.cs:43` |
| `difficulty_rating` | `double` | `StarRating` | `Online/API/Requests/Responses/APIBeatmap.cs:46` |
| `drain` | `float` | `DrainRate` | `Online/API/Requests/Responses/APIBeatmap.cs:53` |
| `cs` | `float` | `CircleSize` | `Online/API/Requests/Responses/APIBeatmap.cs:56` |
| `ar` | `float` | `ApproachRate` | `Online/API/Requests/Responses/APIBeatmap.cs:59` |
| `accuracy` | `float` | `OverallDifficulty` | `Online/API/Requests/Responses/APIBeatmap.cs:62` |
| `total_length` | `double` | `lengthInSeconds` | `Online/API/Requests/Responses/APIBeatmap.cs:68` |
| `hit_length` | `double` | `hitLengthInSeconds` | `Online/API/Requests/Responses/APIBeatmap.cs:78` |
| `convert` | `bool` | `Convert` | `Online/API/Requests/Responses/APIBeatmap.cs:85` |
| `count_circles` | `int` | `CircleCount` | `Online/API/Requests/Responses/APIBeatmap.cs:88` |
| `count_sliders` | `int` | `SliderCount` | `Online/API/Requests/Responses/APIBeatmap.cs:91` |
| `count_spinners` | `int` | `SpinnerCount` | `Online/API/Requests/Responses/APIBeatmap.cs:94` |
| `version` | `string` | `DifficultyName` | `Online/API/Requests/Responses/APIBeatmap.cs:97` |
| `failtimes` | `APIFailTimes?` | `FailTimes` | `Online/API/Requests/Responses/APIBeatmap.cs:100` |
| `top_tag_ids` | `APIBeatmapTag[]?` | `TopTags` | `Online/API/Requests/Responses/APIBeatmap.cs:103` |
| `current_user_tag_ids` | `long[]?` | `OwnTagIds` | `Online/API/Requests/Responses/APIBeatmap.cs:106` |
| `max_combo` | `int?` | `MaxCombo` | `Online/API/Requests/Responses/APIBeatmap.cs:109` |
| `last_updated` | `DateTimeOffset` | `LastUpdated` | `Online/API/Requests/Responses/APIBeatmap.cs:112` |
| `owners` | `BeatmapOwner[]` | `BeatmapOwners` | `Online/API/Requests/Responses/APIBeatmap.cs:117` |
| `id` | `int` | `Id` | `Online/API/Requests/Responses/APIBeatmap.cs:223` |
| `username` | `string` | `Username` | `Online/API/Requests/Responses/APIBeatmap.cs:226` |

### APIBeatmapSet

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `covers` | `BeatmapSetOnlineCovers` | `Covers` | `Online/API/Requests/Responses/APIBeatmapSet.cs:16` |
| `id` | `int` | `OnlineID` | `Online/API/Requests/Responses/APIBeatmapSet.cs:19` |
| `status` | `BeatmapOnlineStatus` | `Status` | `Online/API/Requests/Responses/APIBeatmapSet.cs:22` |
| `preview_url` | `string` | `Preview` | `Online/API/Requests/Responses/APIBeatmapSet.cs:25` |
| `has_favourited` | `bool` | `HasFavourited` | `Online/API/Requests/Responses/APIBeatmapSet.cs:28` |
| `play_count` | `int` | `PlayCount` | `Online/API/Requests/Responses/APIBeatmapSet.cs:31` |
| `favourite_count` | `int` | `FavouriteCount` | `Online/API/Requests/Responses/APIBeatmapSet.cs:34` |
| `bpm` | `double` | `BPM` | `Online/API/Requests/Responses/APIBeatmapSet.cs:37` |
| `nsfw` | `bool` | `HasExplicitContent` | `Online/API/Requests/Responses/APIBeatmapSet.cs:40` |
| `spotlight` | `bool` | `FeaturedInSpotlight` | `Online/API/Requests/Responses/APIBeatmapSet.cs:43` |
| `video` | `bool` | `HasVideo` | `Online/API/Requests/Responses/APIBeatmapSet.cs:46` |
| `storyboard` | `bool` | `HasStoryboard` | `Online/API/Requests/Responses/APIBeatmapSet.cs:49` |
| `submitted_date` | `DateTimeOffset` | `Submitted` | `Online/API/Requests/Responses/APIBeatmapSet.cs:52` |
| `ranked_date` | `DateTimeOffset?` | `Ranked` | `Online/API/Requests/Responses/APIBeatmapSet.cs:55` |
| `last_updated` | `DateTimeOffset?` | `LastUpdated` | `Online/API/Requests/Responses/APIBeatmapSet.cs:58` |
| `ratings` | `int[]` | `Ratings` | `Online/API/Requests/Responses/APIBeatmapSet.cs:61` |
| `track_id` | `int?` | `TrackId` | `Online/API/Requests/Responses/APIBeatmapSet.cs:64` |
| `hype` | `BeatmapSetHypeStatus?` | `HypeStatus` | `Online/API/Requests/Responses/APIBeatmapSet.cs:67` |
| `nominations_summary` | `BeatmapSetNominationStatus?` | `NominationStatus` | `Online/API/Requests/Responses/APIBeatmapSet.cs:70` |
| `title_unicode` | `string` | `TitleUnicode` | `Online/API/Requests/Responses/APIBeatmapSet.cs:75` |
| `artist_unicode` | `string` | `ArtistUnicode` | `Online/API/Requests/Responses/APIBeatmapSet.cs:80` |
| `user` | `APIUser` | `author` | `Online/API/Requests/Responses/APIBeatmapSet.cs:102` |
| `user_id` | `int` | `AuthorID` | `Online/API/Requests/Responses/APIBeatmapSet.cs:114` |
| `creator` | `string` | `AuthorString` | `Online/API/Requests/Responses/APIBeatmapSet.cs:127` |
| `availability` | `BeatmapSetOnlineAvailability` | `Availability` | `Online/API/Requests/Responses/APIBeatmapSet.cs:134` |
| `genre` | `BeatmapSetOnlineGenre` | `Genre` | `Online/API/Requests/Responses/APIBeatmapSet.cs:137` |
| `language` | `BeatmapSetOnlineLanguage` | `Language` | `Online/API/Requests/Responses/APIBeatmapSet.cs:140` |
| `current_nominations` | `BeatmapSetOnlineNomination[]?` | `CurrentNominations` | `Online/API/Requests/Responses/APIBeatmapSet.cs:143` |
| `related_users` | `APIUser[]?` | `RelatedUsers` | `Online/API/Requests/Responses/APIBeatmapSet.cs:146` |
| `tags` | `string` | `Tags` | `Online/API/Requests/Responses/APIBeatmapSet.cs:151` |
| `beatmaps` | `APIBeatmap[]` | `Beatmaps` | `Online/API/Requests/Responses/APIBeatmapSet.cs:154` |
| `converts` | `APIBeatmap[]?` | `Converts` | `Online/API/Requests/Responses/APIBeatmapSet.cs:157` |
| `related_tags` | `APITag[]?` | `RelatedTags` | `Online/API/Requests/Responses/APIBeatmapSet.cs:160` |

### BeatmapSetOnlineCovers

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `cover@2x` | `string` | `Cover` | `Beatmaps/BeatmapSetOnlineCovers.cs:12` |
| `card@2x` | `string` | `Card` | `Beatmaps/BeatmapSetOnlineCovers.cs:17` |
| `list@2x` | `string` | `List` | `Beatmaps/BeatmapSetOnlineCovers.cs:22` |

### BeatmapSetOnlineAvailability

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `download_disabled` | `bool` | `DownloadDisabled` | `Beatmaps/BeatmapSetOnlineAvailability.cs:10` |
| `more_information` | `string` | `ExternalLink` | `Beatmaps/BeatmapSetOnlineAvailability.cs:13` |

### APIFailTimes

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `fail` | `int[]?` | `Fails` | `Beatmaps/APIFailTimes.cs:17` |
| `exit` | `int[]?` | `Retries` | `Beatmaps/APIFailTimes.cs:23` |

### APIBeatmapTag

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `tag_id` | `long` | `TagId` | `Beatmaps/APIBeatmapTag.cs:10` |
| `count` | `int` | `VoteCount` | `Beatmaps/APIBeatmapTag.cs:13` |

### BeatmapSetHypeStatus

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `current` | `int` | `Current` | `Beatmaps/BeatmapSetHypeStatus.cs:16` |
| `required` | `int` | `Required` | `Beatmaps/BeatmapSetHypeStatus.cs:22` |

### BeatmapSetNominationStatus

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `current` | `int` | `Current` | `Beatmaps/BeatmapSetNominationStatus.cs:16` |
| `required_meta` | `BeatmapSetNominationStatusRequiredMeta` | `RequiredMeta` | `Beatmaps/BeatmapSetNominationStatus.cs:22` |

### BeatmapSetNominationStatusRequiredMeta

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `main_ruleset` | `int` | `MainRuleset` | `Beatmaps/BeatmapSetNominationStatusRequiredMeta.cs:16` |
| `non_main_ruleset` | `int` | `NonMainRuleset` | `Beatmaps/BeatmapSetNominationStatusRequiredMeta.cs:22` |

### BeatmapSetOnlineNomination

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `beatmapset_id` | `int` | `BeatmapsetId` | `Beatmaps/BeatmapSetOnlineNomination.cs:10` |
| `reset` | `bool` | `Reset` | `Beatmaps/BeatmapSetOnlineNomination.cs:13` |
| `rulesets` | `string[]?` | `Rulesets` | `Beatmaps/BeatmapSetOnlineNomination.cs:16` |
| `user_id` | `int` | `UserId` | `Beatmaps/BeatmapSetOnlineNomination.cs:19` |

### APITag

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `long` | `Id` | `Online/API/Requests/Responses/APITag.cs:10` |
| `name` | `string` | `Name` | `Online/API/Requests/Responses/APITag.cs:13` |
| `description` | `string` | `Description` | `Online/API/Requests/Responses/APITag.cs:16` |
| `ruleset_id` | `int?` | `RulesetId` | `Online/API/Requests/Responses/APITag.cs:19` |

## 6. Leaderboards and score models

**GET `beatmaps/{beatmap_id}/scores`**, requires local OnlineID>0. Query `type=<scope.ToString().ToLowerInvariant()>` (global/country/friend scopes), `mode=<ruleset.ShortName>`, one `mods[]=<acronym>` per filter mod, `limit=50` normally or `100` for supporter scopes/mod filters (`Requests/GetScoresRequest.cs:18-59`). Local scope is rejected client-side (`:35-36`). Response **APIScoresCollection**: `score_count:int`, `scores:List<SoloScoreInfo>`, `user_score:APIScoreWithPosition`; user-score nested `position:int?`, `score:SoloScoreInfo` (`Responses/APIScoresCollection.cs:13-20`; `APIScoreWithPosition.cs:15-24`).

`Online/Leaderboards/LeaderboardManager.cs:137-149` **dereferences `scores`** with `.Select`, calls `SoloScoreInfo.ToScoreInfo`, sorts scores and assigns list positions 1..N. `user_score` itself can be null/absent; if non-null its `score` must be a non-null SoloScoreInfo (`APIScoreWithPosition.cs:23`). Score `rank` is **letter grade**, NOT leaderboard position: JSON strings `F,D,C,B,A,S,SH,X,XH` via StringEnumConverter (`SoloScoreInfo.cs:49-52`; `Scoring/ScoreRank.cs:12-38`).

`SoloScoreInfo.ToScoreInfo` needs a locally installed `ruleset_id`, non-null `mods`, non-null statistics dictionaries (`SoloScoreInfo.cs:194-245`). Omitted mods/dictionaries default empty; explicit null is unsafe. Unknown ruleset throws. `user` falls back to `{Id:user_id}` (`:228`), so a user object is not technically required to convert, **but useful leaderboard rendering needs `user.id`, `user.username`, `user.country_code`, `user.avatar_url`**: avatar, username and flag are built from the user (`Online/Leaderboards/LeaderboardScore.cs:148,173,198`). Song-select wedge consumes the same `LeaderboardManager` (`Screens/Select/BeatmapLeaderboardWedge.cs:275,299`). Include total score, accuracy, max combo, rank, date and meaningful statistics for proper display; score_count missing defaults 0 (not a deserialization error, but wrong UI count).

**Property ordering trap:** if returning top-level score `beatmapset`, return `beatmap` **before** it. The beatmapset setter throws if Beatmap is not already APIBeatmap (`SoloScoreInfo.cs:104-115`). Omitting both works for leaderboard requests because the client injects its selected local beatmap. User score history should include `beatmap` then `beatmapset` for metadata. `created_at`, `updated_at`, `deleted_at` are annotated but **JsonIgnore** (`:63-73`) and not part of the effective score wire contract. This checkout has **no consumed `type`, `is_perfect_combo`, `legacy_perfect` properties** on SoloScoreInfo. `processed` exists and is consumed as bool in this model; PP is nullable double. Extra fields from osu-web are ignored.

`statistics` and `maximum_statistics` are JSON objects mapping HitResult names to `int`. EnumMember values in `Rulesets/Scoring/HitResult.cs:22-160`: `none`, `miss`, `meh`, `ok`, `good`, `great`, `perfect`, `small_tick_miss`, `small_tick_hit`, `large_tick_miss`, `large_tick_hit`, `small_bonus`, `large_bonus`, `ignore_miss`, `ignore_hit`, `combo_break`, `slider_tail_hit`, `legacy_combo_increase`. These are **not** legacy `count_300` etc. Populate maximum_statistics with the maximum available judgements for that map/play. `APIMod` (`Online/API/APIMod.cs:20-27`) is `{acronym:string,settings:Dictionary<string,object>}`; settings default empty, are omitted on serialization when empty (`:48`); setting names are snake_case derived from configured properties (`:39-44`).

### APIScoresCollection

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `score_count` | `int` | `ScoresCount` | `Online/API/Requests/Responses/APIScoresCollection.cs:13` |
| `scores` | `List<SoloScoreInfo>` | `Scores` | `Online/API/Requests/Responses/APIScoresCollection.cs:16` |
| `user_score` | `APIScoreWithPosition` | `UserScore` | `Online/API/Requests/Responses/APIScoresCollection.cs:19` |

### APIScoreWithPosition

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `position` | `int?` | `Position` | `Online/API/Requests/Responses/APIScoreWithPosition.cs:15` |
| `score` | `SoloScoreInfo` | `Score` | `Online/API/Requests/Responses/APIScoreWithPosition.cs:18` |

### SoloScoreInfo

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `beatmap_id` | `int` | `BeatmapID` | `Online/API/Requests/Responses/SoloScoreInfo.cs:21` |
| `ruleset_id` | `int` | `RulesetID` | `Online/API/Requests/Responses/SoloScoreInfo.cs:24` |
| `build_id` | `int?` | `BuildID` | `Online/API/Requests/Responses/SoloScoreInfo.cs:27` |
| `passed` | `bool` | `Passed` | `Online/API/Requests/Responses/SoloScoreInfo.cs:30` |
| `total_score` | `long` | `TotalScore` | `Online/API/Requests/Responses/SoloScoreInfo.cs:33` |
| `total_score_without_mods` | `long` | `TotalScoreWithoutMods` | `Online/API/Requests/Responses/SoloScoreInfo.cs:36` |
| `accuracy` | `double` | `Accuracy` | `Online/API/Requests/Responses/SoloScoreInfo.cs:39` |
| `user_id` | `int` | `UserID` | `Online/API/Requests/Responses/SoloScoreInfo.cs:42` |
| `max_combo` | `int` | `MaxCombo` | `Online/API/Requests/Responses/SoloScoreInfo.cs:46` |
| `rank` | `ScoreRank` | `Rank` | `Online/API/Requests/Responses/SoloScoreInfo.cs:51` |
| `started_at` | `DateTimeOffset?` | `StartedAt` | `Online/API/Requests/Responses/SoloScoreInfo.cs:54` |
| `ended_at` | `DateTimeOffset` | `EndedAt` | `Online/API/Requests/Responses/SoloScoreInfo.cs:57` |
| `mods` | `APIMod[]` | `Mods` | `Online/API/Requests/Responses/SoloScoreInfo.cs:60` |
| `created_at` | `DateTimeOffset` | `CreatedAt` (JsonIgnore: not on wire) | `Online/API/Requests/Responses/SoloScoreInfo.cs:64` |
| `updated_at` | `DateTimeOffset` | `UpdatedAt` (JsonIgnore: not on wire) | `Online/API/Requests/Responses/SoloScoreInfo.cs:68` |
| `deleted_at` | `DateTimeOffset?` | `DeletedAt` (JsonIgnore: not on wire) | `Online/API/Requests/Responses/SoloScoreInfo.cs:72` |
| `statistics` | `Dictionary<HitResult, int>` | `Statistics` | `Online/API/Requests/Responses/SoloScoreInfo.cs:75` |
| `maximum_statistics` | `Dictionary<HitResult, int>` | `MaximumStatistics` | `Online/API/Requests/Responses/SoloScoreInfo.cs:78` |
| `legacy_total_score` | `int?` | `LegacyTotalScore` | `Online/API/Requests/Responses/SoloScoreInfo.cs:84` |
| `legacy_score_id` | `ulong?` | `LegacyScoreId` | `Online/API/Requests/Responses/SoloScoreInfo.cs:87` |
| `pauses` | `int[]` | `Pauses` | `Online/API/Requests/Responses/SoloScoreInfo.cs:90` |
| `id` | `ulong?` | `ID` | `Online/API/Requests/Responses/SoloScoreInfo.cs:95` |
| `user` | `APIUser?` | `User` | `Online/API/Requests/Responses/SoloScoreInfo.cs:98` |
| `beatmap` | `APIBeatmap?` | `Beatmap` | `Online/API/Requests/Responses/SoloScoreInfo.cs:101` |
| `beatmapset` | `APIBeatmapSet?` | `BeatmapSet` | `Online/API/Requests/Responses/SoloScoreInfo.cs:104` |
| `pp` | `double?` | `PP` | `Online/API/Requests/Responses/SoloScoreInfo.cs:118` |
| `has_replay` | `bool` | `HasReplay` | `Online/API/Requests/Responses/SoloScoreInfo.cs:121` |
| `ranked` | `bool` | `Ranked` | `Online/API/Requests/Responses/SoloScoreInfo.cs:124` |
| `preserve` | `bool` | `Preserve` | `Online/API/Requests/Responses/SoloScoreInfo.cs:127` |
| `processed` | `bool` | `Processed` | `Online/API/Requests/Responses/SoloScoreInfo.cs:130` |

### APIMod

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `acronym` | `string` | `Acronym` | `Online/API/APIMod.cs:20` |
| `settings` | `Dictionary<string, object>` | `Settings` | `Online/API/APIMod.cs:24` |

## 7. Solo score submission end-to-end

1. **POST `beatmaps/{beatmap_id}/solo/scores`**, form parameters `version_hash=<Game.VersionHash>`, `beatmap_hash=<local .osu MD5Hash>`, `ruleset_id=<int>` (`Online/Solo/CreateSoloScoreRequest.cs:19-36`). Response **APIScoreToken** has only `id:long` (`Online/Rooms/APIScoreToken.cs:10-11`). This is the submission token / provisional score ID, not an OAuth token. Missing id becomes 0, not a decoding failure, but must be a valid usable token ID for a working server.
2. After play **PUT `beatmaps/{beatmap_id}/solo/scores/{token_id}`**, `Content-Type: application/json`, timeout 30 seconds (`Online/Solo/SubmitSoloScoreRequest.cs:13-19`; `Online/Rooms/SubmitScoreRequest.cs:25-36`). Body is `SoloScoreInfo.ForSubmission(scoreInfo)` serialized by `JsonConvert.SerializeObject` with reference loops ignored. It is **not** the local Realm ScoreInfo object and contains **no replay upload** in this request.
3. Response is **`MultiplayerScore`**, not SoloScoreInfo (`Online/Rooms/SubmitScoreRequest.cs:13`). For solo success the callback reads **only `id` and `position`**, copies them to local ScoreInfo and completes results preparation (`Screens/Play/SubmittingPlayer.cs:193-201,323-329`). Minimal useful success `{"id":123,"position":1}`. Rank is a letter grade if supplied; position is nullable leaderboard position. There is no separate results `/scores/{id}` fetch found here. Full MultiplayerScore fields are in the table below; `scores_around` is optional room-specific data, not necessary for solo.

Exact submission construction (`SoloScoreInfo.cs:263-276`): rank, total_score, total_score_without_mods, accuracy, max_combo, ruleset_id, passed, mods, statistics (zero counts filtered out), maximum_statistics (zero counts filtered out), pauses (int[] milliseconds). `PP` is assigned in ForSubmission but **ShouldSerializePP() is false**, so **pp is not sent**. `ranked` remains default false and is serialized (there is no ShouldSerializeRanked); `legacy_total_score` and `legacy_score_id` are omitted because null; `user_id`, `beatmap_id`, `build_id` are omitted because unset; `started_at`, `ended_at` are omitted because unset; no user/beatmap/beatmapset/id/has_replay/preserve/processed are sent (`:133-154`). Empty mods are omitted, empty dictionaries and pauses are still serialized. `rank` is included even if D (`:51`). The request does **not** send version_hash or beatmap_hash again in PUT.

Token retrieval occurs post-load and waits up to 30 sec (`SubmittingPlayer.cs:92-135`). Solo refuses to construct a token request for online ID<=0, locally modified map, or nonlegacy ruleset; otherwise it does **not** check that map status is ranked (`Screens/Play/SoloPlayer.cs:37-51`). Token failure behavior for solo overrides the base exit policy to **continue playing** (`SoloPlayer.cs:54`); therefore HTTP 404/422 from token creation yields a “Score will not be submitted” notification and no subsequent PUT, not a retry or forced gameplay exit (`SubmittingPlayer.cs:139-164,288-292`). There is no special 404/422 code branch. Server can issue tokens for unranked maps if it wants to accept their plays; do not reject merely because a map does not grant PP unless that is the intended policy.

No submission retry queue: first submission creates a TaskCompletionSource under a lock; later invocations reuse its task, success/failure complete it once (`SubmittingPlayer.cs:309-339`). Failed PUT logs an error and lets results preparation finish. Also skipped: invalid audio playback rate, no token, no hit result >0, or total score 0 (`:278-306`). Failed/quit plays may submit once from a deep copy (`:234-259`), so `passed:false` is real traffic, not necessarily invalid input. APIRequest disables timeout retries globally (`APIRequest.cs:135`). Spectator EndPlaying receives the token separately (`SubmittingPlayer.cs:199-201,258`); replay handling may depend on the separate spectator protocol, not this JSON body.

Error strings have user-facing translations: `missing token header`, `invalid client hash`, `invalid verification hash`, `invalid token`, `outdated client` advise official latest client; `invalid or missing beatmap_hash` advises redownload; `expired token` advises clock correction (`SubmittingPlayer.cs:342-360`). Do not invent client-side verification requirements beyond version_hash and beatmap_hash sent by CreateSoloScoreRequest.

### APIScoreToken

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `long` | `ID` | `Online/Rooms/APIScoreToken.cs:10` |

### MultiplayerScore

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `long` | `ID` | `Online/Rooms/MultiplayerScore.cs:24` |
| `user` | `APIUser` | `User` | `Online/Rooms/MultiplayerScore.cs:27` |
| `rank` | `ScoreRank` | `Rank` | `Online/Rooms/MultiplayerScore.cs:30` |
| `total_score` | `long` | `TotalScore` | `Online/Rooms/MultiplayerScore.cs:34` |
| `accuracy` | `double` | `Accuracy` | `Online/Rooms/MultiplayerScore.cs:37` |
| `max_combo` | `int` | `MaxCombo` | `Online/Rooms/MultiplayerScore.cs:40` |
| `mods` | `APIMod[]` | `Mods` | `Online/Rooms/MultiplayerScore.cs:43` |
| `statistics` | `Dictionary<HitResult, int>` | `Statistics` | `Online/Rooms/MultiplayerScore.cs:46` |
| `maximum_statistics` | `Dictionary<HitResult, int>` | `MaximumStatistics` | `Online/Rooms/MultiplayerScore.cs:49` |
| `passed` | `bool` | `Passed` | `Online/Rooms/MultiplayerScore.cs:52` |
| `ended_at` | `DateTimeOffset` | `EndedAt` | `Online/Rooms/MultiplayerScore.cs:55` |
| `position` | `int?` | `Position` | `Online/Rooms/MultiplayerScore.cs:61` |
| `pp` | `double?` | `PP` | `Online/Rooms/MultiplayerScore.cs:64` |
| `has_replay` | `bool` | `HasReplay` | `Online/Rooms/MultiplayerScore.cs:67` |
| `ranked` | `bool` | `Ranked` | `Online/Rooms/MultiplayerScore.cs:70` |
| `scores_around` | `MultiplayerScoresAround` | `ScoresAround` | `Online/Rooms/MultiplayerScore.cs:76` |
| `ruleset_id` | `int` | `RulesetId` | `Online/Rooms/MultiplayerScore.cs:80` |
| `beatmap_id` | `int` | `BeatmapId` | `Online/Rooms/MultiplayerScore.cs:83` |

### MultiplayerScoresAround

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `higher` | `MultiplayerScores` | `Higher` | `Online/Rooms/MultiplayerScoresAround.cs:19` |
| `lower` | `MultiplayerScores` | `Lower` | `Online/Rooms/MultiplayerScoresAround.cs:26` |

### MultiplayerScores

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `scores` | `List<MultiplayerScore>` | `Scores` | `Online/Rooms/MultiplayerScores.cs:18` |
| `params` | `IndexScoresParams` | `Params` | `Online/Rooms/MultiplayerScores.cs:24` |

## 8. Replays, profile requests and rankings

* **GET `scores/{online_score_id}/download`** (`Requests/DownloadReplayRequest.cs:8-17`), API-prefixed, authenticated by shared APIRequest, returns **binary `.osr`**, not JSON. `APIDownloadRequest.cs:27-35` writes a temporary file and reports its filename. .osr contents themselves are outside this HTTP JSON contract. It uses score OnlineID, not LegacyOnlineID.
* There is **no `GetScoreRequest` or general `/scores/{id}` JSON request class in this checkout** (searched game C# requests). Solo results keep local score and apply submit `id/position`. Room score lookup, separate feature: **GET `rooms/{room_id}/playlist/{playlist_item_id}/scores/{score_id}`** returns MultiplayerScore (`Online/Rooms/ShowPlaylistScoreRequest.cs:8-21`).
* **GET `users/{lookup}/{optionalRuleset}?key=id|username`**, returns APIUser. Without ruleset the slash before query remains (`Requests/GetUserRequest.cs:20-39`). The request code does not add a separate JSON request body.
* **GET `users/{id}/scores/{best|firsts|recent|pinned}`**, `offset`, `limit`, optional `mode=<ruleset.ShortName>`; response raw `List<SoloScoreInfo>` (`GetUserScoresRequest.cs:13-45`; `PaginatedAPIRequest.cs:18-23`). No `include_fails` parameter is added by this class.
* **GET `users/{id}/beatmapsets/{favourite|ranked|loved|pending|guest|graveyard|nominated}`**, query `offset`, `limit`, response raw `List<APIBeatmapSet>` (`GetUserBeatmapsRequest.cs:10-34`; pagination base above).
* **GET `rankings/{osu|taiko|fruits|mania}/{performance|score}`**, `page=<int>` (default 1), optional `country=<country code>` (`GetRankingsRequest.cs:14-29`; `GetUserRankingsRequest.cs:16-39`). Response **GetTopUsersResponse : ResponseWithCursor**: `ranking:List<UserStatistics>` (`GetTopUsersResponse.cs:12-15`) with nested UserStatistics `User:APIUser` (case-insensitive `user` accepted), inherited `cursor:Cursor`. **No consumed `total` member exists** here; adding total is harmless but not a requirement. Every displayed ranking entry needs a populated user for identity rendering. Empty ranking `[]` is safe; do not null the collection.
* Demand-driven chat/presence user resolution: **GET `users/lookup/?ids[]=1&ids[]=2...`**, optional `ruleset_id`; max 50 IDs, returns GetUsersResponse `{users:List<APIUser>,cursor:Cursor}` (`Requests/LookupUsersRequest.cs:16-33`; `GetUsersResponse.cs:12-15`). UserLookupCache uses it (`Database/UserLookupCache.cs:13,31`). Multiplayer can **GET `users/?ids[]=...`** (max 50) for richer user statistics (`Requests/GetUsersRequest.cs:14-28`; `Online/Multiplayer/MultiplayerClient.cs:976`). These are data-dependent, not unconditional login traffic.

Cursor is **an object**, not an opaque string in this checkout: `ResponseWithCursor.cs:12-13` maps `cursor`; `Cursor.cs:17-18` stores all properties as `IDictionary<string,JToken>` extension data. On following requests `WebRequestExtensions.cs:17-21` sends each as `cursor[key]=value`. Null/missing cursor means no next page. No `cursor_string` is consumed by these classes.

### GetTopUsersResponse

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `ranking` | `List<UserStatistics>` | `Users` | `Online/API/Requests/GetTopUsersResponse.cs:14` |

### GetUsersResponse

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `users` | `List<APIUser>` | `Users` | `Online/API/Requests/GetUsersResponse.cs:14` |

### ResponseWithCursor

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `cursor` | `Cursor` | `Cursor` | `Online/API/Requests/ResponseWithCursor.cs:12` |

## 9. osu!direct-equivalent search and download

**GET `beatmapsets/search`** (`Requests/SearchBeatmapSetsRequest.cs:80-120`). Query fields:

| Parameter | Exact generation |
|---|---|
| `q` | search text if non-null |
| `c` | general filters, snake_case enum names joined by `.` if nonempty |
| `m` | integer ruleset OnlineID if >=0 |
| `s` | lowercase SearchCategory enum (default `any`) |
| `g` | integer genre enum if not Any |
| `l` | integer language enum if not Any |
| `sort` | `<lowercase SortCriteria>_<asc|desc>` (default `ranked_desc`) |
| `e` | extra filter lowercase names joined by `.` |
| `r` | score grades (`XH`, `X`, etc.) joined by `.` |
| `played` | lowercase enum if not Any |
| `nsfw` | always literal `true` for Show else `false` |
| `cursor[key]` | each supplied Cursor property |

Response **SearchBeatmapSetsResponse** (`:14-18`): `beatmapsets:IEnumerable<APIBeatmapSet>`, `total:int`, inherited `cursor:Cursor`. **Not cursor_string**. Send `beatmapsets:[]` rather than null. Set `beatmaps` arrays and `creator/user_id` for useful result cards (APIBeatmapSet documents search author fallback at `APIBeatmapSet.cs:83-105`).

**GET `beatmapsets/{set_id}/download`**, optionally **`?noVideo=1`** if caller requests no video (`Requests/DownloadBeatmapSetRequest.cs:19-28`). This is APIUrl `/api/v2`, **not WebsiteUrl**: it does not override URI construction. Timeout 60 seconds, binary `.osz`, saved to temp file (`APIDownloadRequest.cs:27-35`). A server may return/redirect to the archive; redirect behavior is framework-level, UNVERIFIED in these game files. No JSON response or special osu!direct legacy protocol is used.

## 10. Registration

**POST `{api}/users`**, root, **not `{website}/users` in this checkout**, and no `/api/v2` (`Online/API/APIAccess.cs:500-511`). Parameters `user[username]`, `user[user_email]`, `user[password]`; header `Accept: application/json` (`RegistrationRequest.cs:15-23`). This is `OsuWebRequest`, so the shared APIRequest authentication/version headers are not added here.

Success: any successful non-throwing request returns null error object; **no response JSON is decoded** (`APIAccess.cs:513-515,553`). On request exception first attempts `{form_error:<RegistrationRequestErrors>}`; that class has public unannotated `Message:string?`, `Redirect:string?`, `User:UserErrors?` (case-insensitive `message/redirect/user`), where user errors are `username:string[]`, `user_email:string[]`, `password:string[]`, each initialized empty (`RegistrationRequest.cs:26-49`; `APIAccess.cs:519-521`). Fallback error shape is root `{"error":"message","url":"optional redirect"}` (`APIAccess.cs:527-539`). If neither decodes, original exception is rethrown (`:542-548`). Useful validation example: `{"form_error":{"user":{"username":["Already taken"],"user_email":[],"password":[]}}}`. No OAuth token or APIUser in a registration success response is required by this method.

### SearchBeatmapSetsResponse

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `beatmapsets` | `IEnumerable<APIBeatmapSet>` | `BeatmapSets` | `Online/API/Requests/SearchBeatmapSetsResponse.cs:14` |
| `total` | `int` | `Total` | `Online/API/Requests/SearchBeatmapSetsResponse.cs:17` |

## 11. Chat REST and notification WebSocket

All REST rows below use `{api}/api/v2/` and the common APIRequest headers.

| Method | Target | Query/form body | Decoded success type | Source |
|---|---|---|---|---|
| GET | `chat/channels` | none | `List<Channel>` | `Requests/ListChannelsRequest.cs:9-11` |
| POST | `chat/channels` | form `type=PM`, `target_id=<Channel.Users.First().Id>` | APIChatChannel `{channel_id:int?,recent_messages:List<Message>}` | `Requests/CreateChannelRequest.cs:21-32`; `Responses/APIChatChannel.cs:14-18` |
| GET | `chat/channels/{channel_id}` | none | GetChannelResponse `{channel:Channel,users:List<APIUser>}` | `Requests/GetChannelRequest.cs:8-17`; `Responses/GetChannelResponse.cs:13-17` |
| PUT | `chat/channels/{id}/users/{local_user_id}` | none | untyped APIRequest, no JSON model | `Requests/JoinChannelRequest.cs:19-26` |
| DELETE | `chat/channels/{id}/users/{local_user_id}` | none | untyped APIRequest, no JSON model | `Requests/LeaveChannelRequest.cs:19-26` |
| GET | `chat/channels/{id}/messages` | **no history/limit/since params added** | `List<Message>` | `Requests/GetMessagesRequest.cs:9-18` |
| POST | `chat/channels/{id}/messages` | form `is_action=true|false`, `message=<content>`, `uuid=<client UUID>` | single Message | `Requests/PostMessageRequest.cs:19-31` |
| POST | `chat/new` | form `target_id`, `message`, `is_action=true|false`, `uuid` | CreateNewPrivateMessageResponse: `new_channel_id:int`, unannotated `Message:Message` accepts `message` | `Requests/CreateNewPrivateMessageRequest.cs:22-33`; `CreateNewPrivateMessageResponse.cs:13-16` |
| POST | `chat/ack` | optional form `since=<message ID>`, `history_since=<silence ID>` | ChatAckResponse `silences:ChatSilence[]`, defaults [] | `Requests/ChatAckRequest.cs:26-37`; `Responses/ChatAckResponse.cs:12-13` |
| GET | `chat/updates` | `since=<long>`; optional `channel=<id>`; always `includes[]=presence` | GetUpdatesResponse: `Presence:List<Channel>`, `Messages:List<Message>` (unrenamed `[JsonProperty]`; lower-case wire names work case-insensitively) | `Requests/GetUpdatesRequest.cs:23-33`; `GetUpdatesResponse.cs:14-18` |
| PUT | `chat/channels/{channel_id}/mark-as-read/{message_id}` | none | untyped APIRequest, no JSON model | `Requests/MarkChannelAsReadRequest.cs:21-27` |

The exact mark-read path **includes the message ID in the URL**, not a JSON `last_read_id` payload. Silences are `{id:uint,user_id:int}` (`ChatSilence.cs:11-15`); ack prioritizes history_since after first silence according to its contract (`ChatAckRequest.cs:11-19`). Returned POST message should preserve the request `uuid`: the client replaces pending local echoes by UUID (`Chat/Channel.cs:153-160`). Give final messages unique monotonic IDs, channel ID, sender ID or sender object, content and timestamp. Channel `users` is **integer ID array**, not APIUser array: its setter iterates it without a null check (`Channel.cs:28-35`). Omission yields empty Users, explicit null throws. For PM channel users do not include current user (`Channel.cs:23-26`). `ChannelType` names: Public, Private, Multiplayer, Spectator, Temporary, PM, Group, System, Announce, Team (`ChannelType.cs:6-17`); strings are accepted as enum names. Name/topic and message content should be non-null usable text for UI. `message_length_limit:int?` intentionally nullable (`Channel.cs:96-100`).

**Notifications WebSocket is not SignalR.** Connector makes GET `notifications` -> APINotificationsBundle with `has_more:bool`, `notifications:APINotification[]`, `notification_endpoint:string` (`Requests/GetNotificationsRequest.cs:8-10`; `Responses/APINotificationsBundle.cs:11-18`). It reads `.Endpoint`, creates a `ClientWebSocket`, and sets **HTTP handshake `Authorization: Bearer <api.AccessToken>`** (`WebSocketNotificationsClientConnector.cs:30-43`). URL is **exactly the returned absolute endpoint**, e.g. `ws://osu.example/notifications`; it is not composed from WebsiteUrl or a fixed `/signalr` path. Empty/missing endpoint prevents connection. Notification arrays are not used by this connector except the endpoint; return [] for interoperability. Shared API headers are on bootstrap GET, but WebSocket code only explicitly sets Authorization, not x-api-version.

Wire messages are UTF-8 JSON text frames, reassembled until EndOfMessage (`WebSocketNotificationsClient.cs:39-68`). Envelope `SocketMessage`: `event:string`, `data:JObject?`, `error:string?` (`SocketMessage.cs:15-22`). If error non-null, it is logged and not delivered. Binary frames throw; Close invokes reconnection infrastructure (`WebSocketNotificationsClient.cs:73-83`). Event should be non-null; data is an object, not a JSON-encoded string or array.

Client sends `{"event":"chat.start","data":null,"error":null}` when connected (`WebSocketChatClient.cs:41-74`; `Requests/StartChatRequest.cs:14-16`); send failure retries every 5 seconds. `chat.end` is defined (`Requests/EndChatRequest.cs:14-16`); no active sender of EndChatRequest was found in the inspected chat client (its Dispose only unhooks events at `WebSocketChatClient.cs:179-182`). No application-level acknowledgement is awaited for chat.start; SendAsync finishing is treated as success.

Server event contracts:

* **`chat.message.new`**: `data={messages:List<Message>,users:List<APIUser>}` (`Events/NewChatMessageData.cs:19-29`). Both collections must be non-null; after deserialization **for every message**, `users.Single(u => u.OnlineID == m.SenderId)` runs and replaces Sender. Exactly one matching APIUser per sender ID is required, not zero and not duplicates. An inline message sender alone does **not** remove the need for the users side table. The chat client checks joined state and may GET `chat/channels/{id}` for an unknown channel (`WebSocketChatClient.cs:119-151`).
* **`chat.channel.join`**: `data` is the **Channel object directly**, not `{channel:...}`; marks joined and notifies manager (`WebSocketChatClient.cs:101-108,159-162`).
* **`chat.channel.part`**: `data` directly Channel; marks parted (`:110-117,165-168`).
* **`new`**: data is NewPrivateNotificationEvent, fields below. `MedalOverlay` only handles `name="user_achievement_unlock"`, whose `details` is UserAchievementUnlock (`Overlays/MedalOverlay.cs:64-82`). Details null is ignored. Other new notifications are not handled by the inspected consumer. Bootstrap APINotification `object_id` is **string**, while websocket NewPrivateNotificationEvent `object_id` is **ulong**; do not conflate the two C# types.
* **`read`**: **UNVERIFIED payload shape**. No read-event handler or typed payload exists in the inspected game C# source (whole-game search). The generic SocketMessage can receive it and chat/medal/API handlers ignore it. Do not infer a server-side read-ack requirement from this checkout; REST mark-as-read is concrete above. An object data payload `{}` is accepted by envelope and ignored, but this is not a claim about osu-web's own read event schema.
* **`verified`**: APIAccess changes RequiresSecondFactorAuth to Online; **`logout`** logs out if currently Online (`APIAccess.cs:140-153`). Neither branch consumes data.

### Chat consumer null requirements

`GetUpdatesResponse.Presence` null is explicitly tolerated; if non-null, it iterates channels, then handles Messages (null tolerated by helper) (`WebSocketChatClient.cs:81-91,171-176`). For predictable startup return both arrays. `GetChannelResponse.Channel` is dereferenced when unknown-channel messages arrive (`WebSocketChatClient.cs:144-147`), so must be a real Channel then. REST `List<Message>` responses and `silences` arrays are iterated by ChannelManager without null checks (`ChannelManager.cs:445-451,500-503,528-532`). `Message.sender_id` setter overwrites Sender with an ID-only APIUser (`Message.cs:34-38`); if sending both sender_id and rich sender, place rich sender **after** sender_id to preserve its data. Socket side hydration replaces this with the users-table object regardless.

### Channel

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `users` | `int[]` | `userIds` | `Online/Chat/Channel.cs:28` |
| `name` | `string` | `Name` | `Online/Chat/Channel.cs:72` |
| `description` | `string` | `Topic` | `Online/Chat/Channel.cs:75` |
| `type` | `ChannelType` | `Type` | `Online/Chat/Channel.cs:78` |
| `channel_id` | `long` | `Id` | `Online/Chat/Channel.cs:81` |
| `last_message_id` | `long?` | `LastMessageId` | `Online/Chat/Channel.cs:84` |
| `last_read_id` | `long?` | `LastReadId` | `Online/Chat/Channel.cs:87` |
| `active_user_count` | `long?` | `ActiveUserCount` | `Online/Chat/Channel.cs:93` |
| `message_length_limit` | `int?` | `MessageLengthLimit` | `Online/Chat/Channel.cs:99` |

### Message

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `message_id` | `long?` | `Id` | `Online/Chat/Message.cs:16` |
| `channel_id` | `long` | `ChannelId` | `Online/Chat/Message.cs:19` |
| `is_action` | `bool` | `IsAction` | `Online/Chat/Message.cs:22` |
| `timestamp` | `DateTimeOffset` | `Timestamp` | `Online/Chat/Message.cs:25` |
| `content` | `string` | `Content` | `Online/Chat/Message.cs:28` |
| `sender` | `APIUser` | `Sender` | `Online/Chat/Message.cs:31` |
| `sender_id` | `int` | `SenderId` | `Online/Chat/Message.cs:34` |
| `uuid` | `string` | `Uuid` | `Online/Chat/Message.cs:44` |

### APIChatChannel

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `channel_id` | `int?` | `ChannelID` | `Online/API/Requests/Responses/APIChatChannel.cs:14` |
| `recent_messages` | `List<Message>` | `RecentMessages` | `Online/API/Requests/Responses/APIChatChannel.cs:17` |

### GetChannelResponse

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `channel` | `Channel` | `Channel` | `Online/API/Requests/Responses/GetChannelResponse.cs:13` |
| `users` | `List<APIUser>` | `Users` | `Online/API/Requests/Responses/GetChannelResponse.cs:16` |

### CreateNewPrivateMessageResponse

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `new_channel_id` | `int` | `ChannelID` | `Online/API/Requests/CreateNewPrivateMessageResponse.cs:13` |

### GetUpdatesResponse

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `Presence` | `List<Channel>` | `Presence` | `Online/API/Requests/GetUpdatesResponse.cs:14` |
| `Messages` | `List<Message>` | `Messages` | `Online/API/Requests/GetUpdatesResponse.cs:17` |

### ChatAckResponse

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `silences` | `ChatSilence[]` | `Silences` | `Online/API/Requests/Responses/ChatAckResponse.cs:12` |

### ChatSilence

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `uint` | `Id` | `Online/API/Requests/Responses/ChatSilence.cs:11` |
| `user_id` | `int` | `UserId` | `Online/API/Requests/Responses/ChatSilence.cs:14` |

### APINotificationsBundle

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `has_more` | `bool` | `HasMore` | `Online/API/Requests/Responses/APINotificationsBundle.cs:11` |
| `notifications` | `APINotification[]` | `Notifications` | `Online/API/Requests/Responses/APINotificationsBundle.cs:14` |
| `notification_endpoint` | `string` | `Endpoint` | `Online/API/Requests/Responses/APINotificationsBundle.cs:17` |

### APINotification

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `long` | `Id` | `Online/API/Requests/Responses/APINotification.cs:13` |
| `name` | `string` | `Name` | `Online/API/Requests/Responses/APINotification.cs:16` |
| `created_at` | `DateTimeOffset?` | `CreatedAt` | `Online/API/Requests/Responses/APINotification.cs:19` |
| `object_type` | `string` | `ObjectType` | `Online/API/Requests/Responses/APINotification.cs:22` |
| `object_id` | `string` | `ObjectId` | `Online/API/Requests/Responses/APINotification.cs:25` |
| `source_user_id` | `long?` | `SourceUserId` | `Online/API/Requests/Responses/APINotification.cs:28` |
| `is_read` | `bool` | `IsRead` | `Online/API/Requests/Responses/APINotification.cs:31` |
| `details` | `JObject?` | `Details` | `Online/API/Requests/Responses/APINotification.cs:34` |

### SocketMessage

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `event` | `string` | `Event` | `Online/Notifications/WebSocket/SocketMessage.cs:15` |
| `data` | `JObject?` | `Data` | `Online/Notifications/WebSocket/SocketMessage.cs:18` |
| `error` | `string?` | `Error` | `Online/Notifications/WebSocket/SocketMessage.cs:21` |

### NewChatMessageData

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `messages` | `List<Message>` | `Messages` | `Online/Notifications/WebSocket/Events/NewChatMessageData.cs:19` |
| `users` | `List<APIUser>` | `users` | `Online/Notifications/WebSocket/Events/NewChatMessageData.cs:22` |

### NewPrivateNotificationEvent

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `ulong` | `ID` | `Online/Notifications/WebSocket/Events/NewPrivateNotificationEvent.cs:15` |
| `name` | `string` | `Name` | `Online/Notifications/WebSocket/Events/NewPrivateNotificationEvent.cs:18` |
| `created_at` | `DateTimeOffset` | `CreatedAt` | `Online/Notifications/WebSocket/Events/NewPrivateNotificationEvent.cs:21` |
| `object_type` | `string` | `ObjectType` | `Online/Notifications/WebSocket/Events/NewPrivateNotificationEvent.cs:24` |
| `object_id` | `ulong` | `ObjectId` | `Online/Notifications/WebSocket/Events/NewPrivateNotificationEvent.cs:27` |
| `source_user_id` | `uint` | `SourceUserID` | `Online/Notifications/WebSocket/Events/NewPrivateNotificationEvent.cs:30` |
| `is_read` | `bool` | `IsRead` | `Online/Notifications/WebSocket/Events/NewPrivateNotificationEvent.cs:33` |
| `details` | `JObject?` | `Details` | `Online/Notifications/WebSocket/Events/NewPrivateNotificationEvent.cs:36` |

### UserAchievementUnlock

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `achievement_id` | `uint` | `AchievementId` | `Online/Notifications/WebSocket/Events/UserAchievementUnlock.cs:13` |
| `achievement_mode` | `string?` | `AchievementMode` | `Online/Notifications/WebSocket/Events/UserAchievementUnlock.cs:16` |
| `cover_url` | `string` | `CoverUrl` | `Online/Notifications/WebSocket/Events/UserAchievementUnlock.cs:19` |
| `slug` | `string` | `Slug` | `Online/Notifications/WebSocket/Events/UserAchievementUnlock.cs:22` |
| `title` | `string` | `Title` | `Online/Notifications/WebSocket/Events/UserAchievementUnlock.cs:25` |
| `description` | `string` | `Description` | `Online/Notifications/WebSocket/Events/UserAchievementUnlock.cs:28` |
| `user_id` | `uint` | `UserId` | `Online/Notifications/WebSocket/Events/UserAchievementUnlock.cs:31` |

## Supplemental startup model: conditional daily-challenge Room

The only unconditional metadata for a disabled daily challenge can be **null SignalR DailyChallengeInfo**; then no Room GET occurs (`Screens/Menu/DailyChallengeButton.cs:145-152`). If advertising a challenge, provide a real Room with non-null playlist; each used playlist item needs a beatmap whose BeatmapSet is populated for the cover (`:157`). Room/playlist fields below are additional to the core solo API; omitted collections retain initialized empties. `has_password` is a bool property; password is optional. Nested `playlist_item_stats={count_active:int,count_total:int,ruleset_ids:int[]}` and `difficulty_range={min:double,max:double}` are defined inside Room (`Room.cs:428-448`). `current_user_score` is PlaylistAggregateScore `{playlist_item_attempts:ItemAttemptsCount[]}` with each `{id:int,attempts:int,passed:bool}`. These summaries are optional for the daily button. `MultiplayerScores.params` is IndexScoresParams, an arbitrary `IDictionary<string,JToken>` extension-data object (`IndexScoresParams.cs:17-18`), distinct from inherited Cursor.

### Room

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `has_password` | `bool` | `HasPassword` | `Online/Rooms/Room.cs:70` |
| `id` | `long?` | `roomId` | `Online/Rooms/Room.cs:281` |
| `name` | `string` | `name` | `Online/Rooms/Room.cs:284` |
| `description` | `string?` | `description` | `Online/Rooms/Room.cs:287` |
| `password` | `string?` | `password` | `Online/Rooms/Room.cs:290` |
| `host` | `APIUser?` | `host` | `Online/Rooms/Room.cs:296` |
| `category` | `RoomCategory` | `category` | `Online/Rooms/Room.cs:299` |
| `duration` | `int?` | `duration` | `Online/Rooms/Room.cs:303` |
| `starts_at` | `DateTimeOffset?` | `startDate` | `Online/Rooms/Room.cs:306` |
| `ends_at` | `DateTimeOffset?` | `endDate` | `Online/Rooms/Room.cs:309` |
| `max_participants` | `byte?` | `maxParticipants` | `Online/Rooms/Room.cs:312` |
| `participant_count` | `int` | `participantCount` | `Online/Rooms/Room.cs:315` |
| `recent_participants` | `IReadOnlyList<APIUser>` | `recentParticipants` | `Online/Rooms/Room.cs:318` |
| `max_attempts` | `int?` | `maxAttempts` | `Online/Rooms/Room.cs:321` |
| `playlist` | `IReadOnlyList<PlaylistItem>` | `playlist` | `Online/Rooms/Room.cs:324` |
| `playlist_item_stats` | `RoomPlaylistItemStats?` | `playlistItemStats` | `Online/Rooms/Room.cs:327` |
| `difficulty_range` | `RoomDifficultyRange?` | `difficultyRange` | `Online/Rooms/Room.cs:330` |
| `type` | `MatchType` | `type` | `Online/Rooms/Room.cs:334` |
| `queue_mode` | `QueueMode` | `queueMode` | `Online/Rooms/Room.cs:338` |
| `auto_skip` | `bool` | `autoSkip` | `Online/Rooms/Room.cs:341` |
| `auto_start_duration` | `ushort` | `autoStartDuration` | `Online/Rooms/Room.cs:344` |
| `current_user_score` | `PlaylistAggregateScore?` | `userScore` | `Online/Rooms/Room.cs:347` |
| `current_playlist_item` | `PlaylistItem?` | `currentPlaylistItem` | `Online/Rooms/Room.cs:350` |
| `channel_id` | `int` | `channelId` | `Online/Rooms/Room.cs:353` |
| `status` | `RoomStatus` | `status` | `Online/Rooms/Room.cs:356` |
| `pinned` | `bool` | `pinned` | `Online/Rooms/Room.cs:360` |
| `count_active` | `int` | `CountActive` | `Online/Rooms/Room.cs:431` |
| `count_total` | `int` | `CountTotal` | `Online/Rooms/Room.cs:434` |
| `ruleset_ids` | `int[]` | `RulesetIDs` | `Online/Rooms/Room.cs:437` |
| `min` | `double` | `Min` | `Online/Rooms/Room.cs:444` |
| `max` | `double` | `Max` | `Online/Rooms/Room.cs:447` |

### PlaylistItem

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `long` | `ID` | `Online/Rooms/PlaylistItem.cs:21` |
| `owner_id` | `int` | `OwnerID` | `Online/Rooms/PlaylistItem.cs:24` |
| `ruleset_id` | `int` | `RulesetID` | `Online/Rooms/PlaylistItem.cs:27` |
| `expired` | `bool` | `Expired` | `Online/Rooms/PlaylistItem.cs:33` |
| `playlist_order` | `ushort?` | `PlaylistOrder` | `Online/Rooms/PlaylistItem.cs:36` |
| `played_at` | `DateTimeOffset?` | `PlayedAt` | `Online/Rooms/PlaylistItem.cs:39` |
| `allowed_mods` | `APIMod[]` | `AllowedMods` | `Online/Rooms/PlaylistItem.cs:49` |
| `required_mods` | `APIMod[]` | `RequiredMods` | `Online/Rooms/PlaylistItem.cs:55` |
| `beatmap` | `APIBeatmap` | `apiBeatmap` | `Online/Rooms/PlaylistItem.cs:61` |
| `beatmap_id` | `int` | `onlineBeatmapId` | `Online/Rooms/PlaylistItem.cs:73` |
| `freestyle` | `bool` | `Freestyle` | `Online/Rooms/PlaylistItem.cs:85` |

### LivenessProbeResponse

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `status` | `LivenessStatus` | `Status` | `Online/API/Requests/Responses/LivenessProbeResponse.cs:11` |
| `reason` | `string?` | `Reason` | `Online/API/Requests/Responses/LivenessProbeResponse.cs:14` |

### PlaylistAggregateScore

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `playlist_item_attempts` | `ItemAttemptsCount[]` | `PlaylistItemAttempts` | `Online/Rooms/PlaylistAggregateScore.cs:15` |

### ItemAttemptsCount

All annotated members, including nested types (nested object membership is described in the text). Omission follows the common rules above unless called out separately.

| JSON name | C# type | C# member / caveat | Source |
|---|---|---|---|
| `id` | `int` | `PlaylistItemID` | `Online/Rooms/ItemAttemptsCount.cs:16` |
| `attempts` | `int` | `Attempts` | `Online/Rooms/ItemAttemptsCount.cs:22` |
| `passed` | `bool` | `Passed` | `Online/Rooms/ItemAttemptsCount.cs:28` |

## Minimal JSON examples

These are independent copy-pasteable **response bodies** unless labelled request or WebSocket. URLs and identities are illustrative; serve actual reachable image/replay/archive URLs and real map checksums. Small examples exercise decoding and the stated consumers; they are not claims that missing numeric values convey correct game statistics. They intentionally omit unused rich profile fields. Sources and omission caveats are in the matching sections/tables above.

### OAuth token

`token_type` is not consumed by OAuthToken; it may be included as `"Bearer"` by a conventional OAuth server.

```json
{
  "access_token": "access-token",
  "refresh_token": "refresh-token",
  "expires_in": 86400
}
```

### /me

The same compact user plus `statistics` can answer the four startup GetUserRequest calls. `/me` does not need all four dictionaries to log in.

```json
{
  "id": 2,
  "username": "Shrine",
  "country_code": "US",
  "avatar_url": "http://osu.example/avatar/2.png",
  "is_supporter": false,
  "last_visit": "2026-11-13T00:00:00Z",
  "pm_friends_only": false,
  "statistics": {
    "level": {
      "current": 1,
      "progress": 0
    },
    "is_ranked": false,
    "global_rank": null,
    "country_rank": null,
    "pp": 0,
    "ranked_score": 0,
    "hit_accuracy": 0,
    "play_count": 0,
    "play_time": 0,
    "total_score": 0,
    "total_hits": 0,
    "maximum_combo": 0,
    "grade_counts": {
      "ssh": 0,
      "ss": 0,
      "sh": 0,
      "s": 0,
      "a": 0
    }
  },
  "statistics_rulesets": {
    "osu": {
      "level": {
        "current": 1,
        "progress": 0
      },
      "is_ranked": false,
      "global_rank": null,
      "country_rank": null,
      "pp": 0,
      "ranked_score": 0,
      "hit_accuracy": 0,
      "play_count": 0,
      "play_time": 0,
      "total_score": 0,
      "total_hits": 0,
      "maximum_combo": 0,
      "grade_counts": {
        "ssh": 0,
        "ss": 0,
        "sh": 0,
        "s": 0,
        "a": 0
      }
    },
    "taiko": {
      "level": {
        "current": 1,
        "progress": 0
      },
      "is_ranked": false,
      "global_rank": null,
      "country_rank": null,
      "pp": 0,
      "ranked_score": 0,
      "hit_accuracy": 0,
      "play_count": 0,
      "play_time": 0,
      "total_score": 0,
      "total_hits": 0,
      "maximum_combo": 0,
      "grade_counts": {
        "ssh": 0,
        "ss": 0,
        "sh": 0,
        "s": 0,
        "a": 0
      }
    },
    "fruits": {
      "level": {
        "current": 1,
        "progress": 0
      },
      "is_ranked": false,
      "global_rank": null,
      "country_rank": null,
      "pp": 0,
      "ranked_score": 0,
      "hit_accuracy": 0,
      "play_count": 0,
      "play_time": 0,
      "total_score": 0,
      "total_hits": 0,
      "maximum_combo": 0,
      "grade_counts": {
        "ssh": 0,
        "ss": 0,
        "sh": 0,
        "s": 0,
        "a": 0
      }
    },
    "mania": {
      "level": {
        "current": 1,
        "progress": 0
      },
      "is_ranked": false,
      "global_rank": null,
      "country_rank": null,
      "pp": 0,
      "ranked_score": 0,
      "hit_accuracy": 0,
      "play_count": 0,
      "play_time": 0,
      "total_score": 0,
      "total_hits": 0,
      "maximum_combo": 0,
      "grade_counts": {
        "ssh": 0,
        "ss": 0,
        "sh": 0,
        "s": 0,
        "a": 0
      }
    }
  },
  "groups": [],
  "cover": {
    "url": "http://osu.example/cover.png"
  },
  "daily_challenge_user_stats": {},
  "session_verification_method": null
}
```

### APIBeatmap with beatmapset

Lookup response. The checksum must equal the actual map file MD5 for MatchesOnlineVersion/token verification.

```json
{
  "id": 100,
  "beatmapset_id": 10,
  "status": 1,
  "checksum": "0123456789abcdef0123456789abcdef",
  "user_id": 3,
  "mode_int": 0,
  "version": "Normal",
  "difficulty_rating": 2.5,
  "total_length": 120,
  "hit_length": 110,
  "count_circles": 100,
  "count_sliders": 0,
  "count_spinners": 0,
  "max_combo": 100,
  "last_updated": "2026-11-13T00:00:00Z",
  "beatmapset": {
    "id": 10,
    "status": 1,
    "title": "Song",
    "artist": "Artist",
    "creator": "Mapper",
    "user_id": 3,
    "covers": {
      "cover@2x": "http://osu.example/covers/10.jpg",
      "card@2x": "http://osu.example/covers/10.jpg",
      "list@2x": "http://osu.example/covers/10.jpg"
    },
    "preview_url": "http://osu.example/preview/10.mp3",
    "beatmaps": []
  }
}
```

### APIBeatmapSet

GetBeatmapSetRequest fills each child BeatmapSet backlink; no recursive beatmapset JSON is necessary in children.

```json
{
  "id": 10,
  "status": 1,
  "title": "Song",
  "artist": "Artist",
  "creator": "Mapper",
  "user_id": 3,
  "covers": {
    "cover@2x": "http://osu.example/covers/10.jpg",
    "card@2x": "http://osu.example/covers/10.jpg",
    "list@2x": "http://osu.example/covers/10.jpg"
  },
  "preview_url": "http://osu.example/preview/10.mp3",
  "beatmaps": [
    {
      "id": 100,
      "beatmapset_id": 10,
      "status": 1,
      "checksum": "0123456789abcdef0123456789abcdef",
      "user_id": 3,
      "mode_int": 0,
      "version": "Normal",
      "difficulty_rating": 2.5,
      "total_length": 120,
      "hit_length": 110,
      "count_circles": 100,
      "count_sliders": 0,
      "count_spinners": 0,
      "max_combo": 100,
      "last_updated": "2026-11-13T00:00:00Z"
    }
  ]
}
```

### Leaderboard response

For an empty leaderboard use `{"score_count":0,"scores":[],"user_score":null}`. Do not send an empty non-null user_score object.

```json
{
  "score_count": 1,
  "scores": [
    {
      "id": 123,
      "user_id": 2,
      "user": {
        "id": 2,
        "username": "Shrine",
        "country_code": "US",
        "avatar_url": "http://osu.example/avatar/2.png"
      },
      "beatmap_id": 100,
      "ruleset_id": 0,
      "total_score": 1000000,
      "total_score_without_mods": 1000000,
      "accuracy": 1.0,
      "max_combo": 100,
      "rank": "X",
      "passed": true,
      "mods": [],
      "statistics": {
        "great": 100
      },
      "maximum_statistics": {
        "great": 100
      },
      "ended_at": "2026-11-13T00:02:00Z",
      "pp": 42.0,
      "has_replay": false,
      "ranked": true,
      "preserve": true,
      "processed": true
    }
  ],
  "user_score": {
    "position": 1,
    "score": {
      "id": 123,
      "user_id": 2,
      "user": {
        "id": 2,
        "username": "Shrine",
        "country_code": "US",
        "avatar_url": "http://osu.example/avatar/2.png"
      },
      "beatmap_id": 100,
      "ruleset_id": 0,
      "total_score": 1000000,
      "total_score_without_mods": 1000000,
      "accuracy": 1.0,
      "max_combo": 100,
      "rank": "X",
      "passed": true,
      "mods": [],
      "statistics": {
        "great": 100
      },
      "maximum_statistics": {
        "great": 100
      },
      "ended_at": "2026-11-13T00:02:00Z",
      "pp": 42.0,
      "has_replay": false,
      "ranked": true,
      "preserve": true,
      "processed": true
    }
  }
}
```

### SoloScoreInfo

Standalone score. For a profile history entry add `beatmap` first, then optional `beatmapset`, in that order. A legacy score can additionally carry `legacy_score_id` and `legacy_total_score`; neither is needed for a lazer score.

```json
{
  "id": 123,
  "user_id": 2,
  "user": {
    "id": 2,
    "username": "Shrine",
    "country_code": "US",
    "avatar_url": "http://osu.example/avatar/2.png"
  },
  "beatmap_id": 100,
  "ruleset_id": 0,
  "total_score": 1000000,
  "total_score_without_mods": 1000000,
  "accuracy": 1.0,
  "max_combo": 100,
  "rank": "X",
  "passed": true,
  "mods": [],
  "statistics": {
    "great": 100
  },
  "maximum_statistics": {
    "great": 100
  },
  "ended_at": "2026-11-13T00:02:00Z",
  "pp": 42.0,
  "has_replay": false,
  "ranked": true,
  "preserve": true,
  "processed": true
}
```

### Score token

```json
{
  "id": 123
}
```

### Solo submission request body

Example exact no-mods `ForSubmission` body for PUT, not a response. mods is omitted because empty; pp is suppressed. Property order is not relevant for this request.

```json
{
  "ruleset_id": 0,
  "passed": true,
  "total_score": 1000000,
  "total_score_without_mods": 1000000,
  "accuracy": 1.0,
  "max_combo": 100,
  "rank": "X",
  "statistics": {
    "great": 100
  },
  "maximum_statistics": {
    "great": 100
  },
  "pauses": [],
  "ranked": false
}
```

### Submit response

MultiplayerScore response; this is sufficient for the solo callback, which only copies id and position. For no leaderboard placement use position:null. Other MultiplayerScore fields default and are not read by that callback.

```json
{
  "id": 123,
  "position": 1
}
```

### Rankings

`total` is not consumed by GetTopUsersResponse. Use ranking:[] for an empty server.

```json
{
  "ranking": [
    {
      "level": {
        "current": 1,
        "progress": 0
      },
      "is_ranked": false,
      "global_rank": null,
      "country_rank": null,
      "pp": 0,
      "ranked_score": 0,
      "hit_accuracy": 0,
      "play_count": 0,
      "play_time": 0,
      "total_score": 0,
      "total_hits": 0,
      "maximum_combo": 0,
      "grade_counts": {
        "ssh": 0,
        "ss": 0,
        "sh": 0,
        "s": 0,
        "a": 0
      },
      "user": {
        "id": 2,
        "username": "Shrine",
        "country_code": "US",
        "avatar_url": "http://osu.example/avatar/2.png"
      }
    }
  ],
  "cursor": null
}
```

### Search response

This checkout expects cursor (object/null), not cursor_string.

```json
{
  "beatmapsets": [
    {
      "id": 10,
      "status": 1,
      "title": "Song",
      "artist": "Artist",
      "creator": "Mapper",
      "user_id": 3,
      "covers": {
        "cover@2x": "http://osu.example/covers/10.jpg",
        "card@2x": "http://osu.example/covers/10.jpg",
        "list@2x": "http://osu.example/covers/10.jpg"
      },
      "preview_url": "http://osu.example/preview/10.mp3",
      "beatmaps": [
        {
          "id": 100,
          "beatmapset_id": 10,
          "status": 1,
          "checksum": "0123456789abcdef0123456789abcdef",
          "user_id": 3,
          "mode_int": 0,
          "version": "Normal",
          "difficulty_rating": 2.5,
          "total_length": 120,
          "hit_length": 110,
          "count_circles": 100,
          "count_sliders": 0,
          "count_spinners": 0,
          "max_combo": 100,
          "last_updated": "2026-11-13T00:00:00Z"
        }
      ]
    }
  ],
  "total": 1,
  "cursor": null
}
```

### Channel

`PUBLIC` matches enum Public case-insensitively. For PM use type:PM and users:[other_user_id].

```json
{
  "channel_id": 1,
  "name": "#osu",
  "description": "General",
  "type": "PUBLIC",
  "users": [],
  "last_message_id": 1,
  "last_read_id": 0,
  "active_user_count": 1,
  "message_length_limit": 500
}
```

### Message

Place rich sender after sender_id when supplying both; sender_id setter otherwise replaces it with an ID-only user. Echo the client-supplied UUID in a posted message response.

```json
{
  "message_id": 1,
  "channel_id": 1,
  "is_action": false,
  "timestamp": "2026-11-13T00:00:00Z",
  "content": "Hello",
  "sender_id": 2,
  "uuid": "123e4567-e89b-12d3-a456-426614174000",
  "sender": {
    "id": 2,
    "username": "Shrine",
    "country_code": "US",
    "avatar_url": "http://osu.example/avatar/2.png"
  }
}
```

### chat/updates

Empty valid bootstrap is {"presence":[],"messages":[]}.

```json
{
  "presence": [
    {
      "channel_id": 1,
      "name": "#osu",
      "description": "General",
      "type": "PUBLIC",
      "users": [],
      "last_message_id": 1,
      "last_read_id": 0,
      "active_user_count": 1,
      "message_length_limit": 500
    }
  ],
  "messages": [
    {
      "message_id": 1,
      "channel_id": 1,
      "is_action": false,
      "timestamp": "2026-11-13T00:00:00Z",
      "content": "Hello",
      "sender_id": 2,
      "uuid": "123e4567-e89b-12d3-a456-426614174000",
      "sender": {
        "id": 2,
        "username": "Shrine",
        "country_code": "US",
        "avatar_url": "http://osu.example/avatar/2.png"
      }
    }
  ]
}
```

### Chat ack

```json
{
  "silences": []
}
```

### Notifications bootstrap

This URL must actually accept a WebSocket with Bearer authorization; it is not SignalR.

```json
{
  "has_more": false,
  "notifications": [],
  "notification_endpoint": "ws://osu.example/notifications"
}
```

### WebSocket client chat.start

```json
{
  "event": "chat.start",
  "data": null,
  "error": null
}
```

### WebSocket client chat.end

```json
{
  "event": "chat.end",
  "data": null,
  "error": null
}
```

### WebSocket server chat.message.new

Exactly one users entry must match each messages[].sender_id (OnDeserialized uses Single).

```json
{
  "event": "chat.message.new",
  "data": {
    "messages": [
      {
        "message_id": 1,
        "channel_id": 1,
        "is_action": false,
        "timestamp": "2026-11-13T00:00:00Z",
        "content": "Hello",
        "sender_id": 2,
        "uuid": "123e4567-e89b-12d3-a456-426614174000"
      }
    ],
    "users": [
      {
        "id": 2,
        "username": "Shrine",
        "country_code": "US",
        "avatar_url": "http://osu.example/avatar/2.png"
      }
    ]
  }
}
```

### WebSocket server chat.channel.join

```json
{
  "event": "chat.channel.join",
  "data": {
    "channel_id": 1,
    "name": "#osu",
    "description": "General",
    "type": "PUBLIC",
    "users": [],
    "last_message_id": 1,
    "last_read_id": 0,
    "active_user_count": 1,
    "message_length_limit": 500
  }
}
```

### WebSocket server chat.channel.part

```json
{
  "event": "chat.channel.part",
  "data": {
    "channel_id": 1,
    "name": "#osu",
    "type": "PUBLIC"
  }
}
```

### WebSocket server new

```json
{
  "event": "new",
  "data": {
    "id": 1,
    "name": "user_achievement_unlock",
    "created_at": "2026-11-13T00:00:00Z",
    "object_type": "achievement",
    "object_id": 1,
    "source_user_id": 2,
    "is_read": false,
    "details": {
      "achievement_id": 1,
      "achievement_mode": "osu",
      "cover_url": "http://osu.example/medal.png",
      "slug": "example-medal",
      "title": "Example medal",
      "description": "An achievement",
      "user_id": 2
    }
  }
}
```

### WebSocket read (envelope only; payload UNVERIFIED)

This is a generic envelope the client ignores, **not** a verified osu-web read-event payload. No implementation should rely on the empty data object representing the upstream schema.

```json
{
  "event": "read",
  "data": {}
}
```

