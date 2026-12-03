# Reddit endpoints

REST endpoints shaped like the Reddit integration guide (§4 A–F), under `/internal/v1/reddit`.

- **Reads** come from [Arctic Shift](https://arctic-shift.photon-reddit.com), a free public archive. No Reddit login.
- **Writes** go to Reddit with the user's **`token_v2`**, which you send with each request. We never store or log it.

Code: [src/reddit/](../src/reddit). Schemas: [openapi.json](openapi.json) (tag `reddit`).

## Headers

All endpoints use the normal HMAC signing (`x-lwm-timestamp`, `x-lwm-signature`). Context is sent in headers:

| Header | Required | Notes |
|---|---|---|
| `x-tenant-id`, `x-brand-id` | yes | |
| `x-allowed-actions` | yes | Comma list. Reads and `/me` need `read`. Writes need `publish`. |
| `x-actor-id` | no | Defaults to `letwemarket`. |
| `x-request-id` | no | Created if missing. Sent back in the response. |
| `x-quota-remaining` | no | `0` or less blocks the call (`QUOTA_EXCEEDED`). |
| `x-reddit-token` | writes and `/me` | The user's `token_v2`. A `Bearer ` prefix is accepted. |

> The HMAC signature covers method, path, query and body. It does **not** cover headers. The token and permission headers are protected only by TLS. Never send them over plain HTTP.

## Endpoints

| Guide | Ours | Source | Accuracy |
|---|---|---|---|
| `GET /r/{sub}/new` | `GET /reddit/posts?subreddit=&sort=new` | Arctic | exact |
| `GET /r/{sub}/hot` | `GET /reddit/posts?subreddit=&sort=hot` | Arctic, ranked by us | **approximate** |
| `GET /r/{sub}/top` | `GET /reddit/posts?subreddit=&sort=top&t=day` | Arctic, sorted by us | **approximate** |
| `GET /best` | `GET /reddit/best` | — | always `501 NOT_SUPPORTED` |
| `GET /search` | `GET /reddit/search?q=&subreddit=` | Arctic | exact keyword match (see limits) |
| `GET /api/info` | `GET /reddit/posts/{id}` | Arctic | exact |
| `GET /comments/{id}` | `GET /reddit/comments/{post_id}[?sort=new\|old\|top]` | Arctic | exact (`top` is approximate) |
| `GET /api/morechildren` | `GET /reddit/comments/{post_id}/more?parent_id=t1_…` or `?children=a,b` | Arctic | exact, different shape |
| `POST /api/submit` | `POST /reddit/posts` | Reddit | exact |
| `POST /api/comment` | `POST /reddit/comments` | Reddit | exact |
| `POST /api/editusertext` | `PATCH /reddit/content/{fullname}` | Reddit | exact |
| `POST /api/del` | `DELETE /reddit/content/{fullname}` | Reddit | exact |
| identity check | `GET /reddit/me` | Reddit | exact |

### Read response

```json
{ "data": [ ... ], "paging": { "after": "1796214346~1yaxad6" }, "source": "arctic_shift",
  "approximate": false, "data_may_lag": true, "notes": [], "sample_size": 120 }
```

- **Paging:** pass `paging.after` back as `?after=`. It is `null` on the last page. Treat it as an opaque string.
- `approximate: true` comes with a note that explains why. `sample_size` is how many items were ranked.
- `GET /reddit/posts/{id}` returns one post object in `data`, not a list.
- **Comment trees:** each comment node has the archived comment fields plus `kind: "comment"`, `depth`, `replies: [...]`, and a full `permalink`. Collapsed replies appear as `{ "kind": "more", "parent_id", "count", "children": [ids] }`. To load them, call `/more?children=<ids>` (returns a flat list) or `/more?parent_id=t1_<id>` (returns a subtree).

### Write bodies

```jsonc
// POST /reddit/posts
{ "subreddit": "test", "title": "Hello", "kind": "self", "text": "body" }
{ "subreddit": "test", "title": "Hello", "kind": "link", "url": "https://example.com", "flair_id": "…" }
// optional: flair_text, resubmit (default true), nsfw, spoiler

// POST /reddit/comments   (t3_ = comment on a post, t1_ = reply to a comment)
{ "thing_id": "t3_abc123", "text": "Nice post" }

// PATCH /reddit/content/t1_xyz
{ "text": "edited text" }
```

Response: `{ "id": "t1_…", "kind": "comment", "permalink": "https://www.reddit.com/…", "notes": [...] }`. Create calls return `201`. `DELETE` also returns `"deleted": true`.

Checks done before calling Reddit: title is 1–300 characters, comments are 1–10,000 characters, text posts are up to 40,000 characters, link posts need an `http(s)` URL, fullnames must match `t1_` or `t3_`, and the subreddit name must be valid. Image and video posts are not supported.

## Errors

These use the standard error envelope. Reddit-specific codes:

| Code | HTTP | Meaning | What the caller should do |
|---|---|---|---|
| `REDDIT_TOKEN_EXPIRED` | 401 | Reddit rejected the `token_v2` (401, `USER_REQUIRED`, or 403 on `/me`). | Ask the user to reconnect. |
| `REDDIT_RATE_LIMITED` | 429 | Reddit's `RATELIMIT` or HTTP 429. Includes `details.retry_after_seconds` and a `Retry-After` header. | Wait that long. We never retry writes automatically. |
| `REDDIT_WRITE_FAILED` | 502 | Reddit returned another error. `details.reddit_code` and `details.reddit_message` hold Reddit's reason. Also used for timeouts and 5xx, when the outcome is unknown. | Show the reason. Check that the post doesn't already exist before retrying. |
| `REDDIT_READ_UNAVAILABLE` | 502 | Arctic Shift timed out or returned 5xx after 2 retries. Retryable. | Back off. |
| `NOT_SUPPORTED` | 501 | `/reddit/best`. | Use `posts?sort=hot`. |
| `VALIDATION_ERROR` | 400 | Bad input, missing token, or a query Arctic refused (`details.upstream_message`). | Fix the request. |

Reddit often reports failures as **HTTP 200** with `json.errors`. We always check for that.

## Honest limits

- **Data lag:** Arctic Shift is an archive. New items can be minutes to hours late. Scores and comment counts are captured soon after posting, so they are usually far below the live values. Every read sets `data_may_lag: true`.
- **hot** uses Reddit's classic formula on posts from the last 48 hours, up to `ARCTIC_MAX_PAGES` × 100 posts. **top** sorts the same kind of sample by archived score. When the sample is cut off, a note says so. Treat both as estimates.
- **search** needs `subreddit` or `author`, because Arctic keyword search can't search all of Reddit. Results are ordered by time, not by relevance. Date filters are `since` and `until`, which take epoch seconds, ISO dates, or offsets like `7d`.
- **Delete:** Reddit reports success even when the item doesn't exist or isn't yours.
- **Spam filter:** a successful post or comment can still be removed silently, especially from new or low-karma accounts.
- **`token_v2`** is not official OAuth and goes against Reddit's terms. It expires after about 24 hours and can't be refreshed. Accounts that use it risk bans. Test only with throwaway accounts.
- Live test 2026-12-02: writes worked, but the test account was **banned** minutes later. Read [REDDIT_LIVE_TEST_LOG.md](REDDIT_LIVE_TEST_LOG.md) before any live test.

## Try it by hand (local)

```bash
./scripts/reddit-server.sh                     # terminal 1: builds + starts the API (no database needed); Ctrl+C stops it
./scripts/reddit.py GET '/reddit/posts?subreddit=rust&sort=hot&limit=3'    # terminal 2
./scripts/reddit.py -v GET '/reddit/comments/<post_id>?sort=top'
./scripts/reddit.py GET /reddit/me             # prompts you to paste token_v2 (hidden); or -t TOKEN / --token-file / $REDDIT_TOKEN_V2. Throwaway account only.
```

## Configuration

| Env | Default |
|---|---|
| `ARCTIC_SHIFT_BASE_URL` | `https://arctic-shift.photon-reddit.com` |
| `ARCTIC_TIMEOUT_SECS` | `20` (comment trees get at least 45 s) |
| `ARCTIC_CACHE_TTL_SECS` | `60` (in memory, per process, keyed by URL) |
| `ARCTIC_MAX_PAGES` | `5` |
| `REDDIT_BASE_URL` | `https://oauth.reddit.com` |
| `REDDIT_USER_AGENT` | `letwemarket-social-agent/0.1` |

Base URLs must use `https` unless `ALLOW_HTTP=true`. In staging and production, they can't point at localhost, `.invalid`, `.local` or mock hosts. To turn endpoints off, add `reddit` (all) or `reddit.<route>` (e.g. `reddit.create_post`) to `DISABLED_TOOLS`.

## Metrics

- `reddit_requests_total{route,source,outcome}`
- `reddit_request_seconds{route,source}`
- `reddit_upstream_errors_total{source,code}`
- `reddit_cache_hits_total{source}`

Alerts are in [alerts.yml](../deploy/prometheus/alerts.yml) (`Reddit*`).
