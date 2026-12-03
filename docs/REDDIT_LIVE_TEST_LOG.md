# Reddit live test log — 2026-12-02

A record of every request we sent to Reddit during the first live write test. Reddit **banned the test account** minutes afterwards. Use this log to plan a safer test next time.

Times are IST (UTC+5:30). No token values are stored here.

## 1. Outcome

- Our API's writes worked against real Reddit: text post, comment, edit comment, edit post, and delete all succeeded.
- Reddit rate-limited 2 of the 4 create calls ("doing that too much, wait 8 min").
- Reddit returned its HTML **403 block page** on 5 calls.
- **Within about 10 minutes of the test, Reddit banned the account.** The profile now shows "This account has been banned".

## 2. Setup

| Item | Value |
|---|---|
| Account | `Adventurous-Bit5688`, created 2026-12-02 16:25, **about 3 hours old** at test time, **1 karma**, no history |
| Auth | `token_v2` cookie copied from a logged-in browser session. This is a token issued to Reddit's **own web app**, not to an app of ours. |
| Tokens used | 2 different `token_v2`s from **2 separate browser logins**, about 5 minutes apart |
| Client | `social-agent` (Rust, reqwest with rustls) at `https://oauth.reddit.com`, plus a few `curl` calls for debugging |
| User-Agent | `letwemarket-social-agent/0.1`, a non-browser UA. Reddit saw the web app's token arriving from a different client. |
| Network | The developer's machine, the same IP as the browser that logged in |
| Target | r/test, posts and comments with clearly labelled test text |
| Pacing | Our script waited 60 s between steps, but debugging added extra calls in between (see §3) |

Token handling was fine: the token was stored in a private temp file (mode 600), never logged, and shredded afterwards.
The token was pasted into a chat once, which is not ideal. It expires after about 24 h.

## 3. Every request sent to Reddit

| # | Time | From | Request | Token | Result |
|---|---|---|---|---|---|
| 1 | 19:19:21 | our API | `GET /api/v1/me` | A | **403** (we reported it as `REDDIT_TOKEN_EXPIRED`) |
| 2 | ~19:20 | curl | `GET /api/v1/me` | A | 200 |
| 3 | 19:20:09 | our API (rebuilt) | `GET /api/v1/me` | A | **403** |
| 4–6 | ~19:21 | curl | `GET /api/v1/me` ×3 (HTTP/1.1, HTTP/2, no Accept header) | A | 200 ×3 |
| 7 | ~19:21 | curl | `GET /api/v1/me` (gzip/br) | A | 200 |
| — | ~19:22 | browser | **second login**, new token B | — | — |
| 8 | ~19:23:05 | our API (port 8787) | `GET /api/v1/me` | B | 200 |
| 9 | 19:23:31 | our API (port 8788, fresh start) | `GET /api/v1/me` | B | **403** |
| 10–15 | 19:23:51–19:24:19 | our API, both ports alternating | `GET /api/v1/me` ×6, 5 s apart | B | 200 ×6 |
| 16 | 19:24:35 | our API | `GET /api/v1/me` | B | 200 |
| 17 | 19:25:36 | our API | `POST /api/submit` (self post to r/test) | B | 201, `t3_1yaz6ir` |
| 18 | 19:26:36 | our API | `POST /api/comment` on `t3_1yaz6ir` | B | 201, `t1_19tioe8xge61w` |
| 19 | 19:27:37 | our API | `POST /api/comment` replying to the comment | B | **RATELIMIT**, wait 480 s |
| 20 | 19:28:38 | our API | `POST /api/editusertext` (comment) | B | 200 |
| 21 | 19:29:38 | our API | `POST /api/editusertext` (post) | B | 200 |
| 22 | 19:30:39 | our API | `POST /api/submit` (link to example.com) | B | **RATELIMIT** |
| — | 19:31:40 | our API → Arctic Shift | read the post back (not a Reddit call) | — | 200, archived after about 6 min |
| 23 | 19:32:41 | our API | `POST /api/del` (comment) | B | 200 |
| 24 | 19:33:42 | our API | `POST /api/del` (post) | B | 200 |
| 25–26 | ~19:34 | curl | `GET /api/info?id=…` to check the deletes | B | **403 HTML block page** ×2 |
| — | ~19:40 | — | account shows **banned** | — | — |

**Totals:** 26 Reddit API calls in about 15 minutes, from 2 tokens and 2 clients (our API and curl).
That was 4 create attempts (2 succeeded, 2 rate-limited), 2 edits and 2 deletes. 17 of the calls were `/me` checks, mostly for debugging.

## 4. What most likely triggered the ban

We can't know Reddit's exact rules. These are the signals we sent, most likely first:

1. **A 3-hour-old account with 1 karma and no history** immediately posting, commenting, editing and deleting.
2. **The web app's session token used from a non-browser client** with a custom User-Agent. This is not the official OAuth path, and Reddit can tell.
3. **A burst of activity:** 26 calls in 15 minutes, with create/edit/delete cycles on our own content, which looks like scripted spam testing.
4. **Ignoring warnings:** we kept going after Reddit's first 403 block pages and the RATELIMIT replies.
5. **Two separate logins** within minutes, with requests from several clients.
6. Repeated `/me` debugging calls, including the same call made different ways (HTTP versions, headers). From Reddit's side that can look like probing.

The intermittent 403s were Reddit's **HTML block page**, not token problems. Our first guess, a TLS-fingerprint block, was wrong.

## 5. Mistakes on our side

- We kept testing after the first 403 block page. **That was the signal to stop.**
- We debugged against live Reddit (17 `/me` calls) instead of stopping and thinking first.
- We used a brand-new account. A warmed-up account (days old, some normal manual activity) is far less suspicious.
- We used 60-second gaps between writes. That's too fast for a new account: Reddit itself asked for 8 minutes.
- We did a full create→edit→delete cycle in one session. That is a spam-like pattern.
- Our API reported a 403 block as `REDDIT_TOKEN_EXPIRED`, which hid what was really happening (fix proposed, PLAN.md Q5).

## 6. Safer protocol for next time

**Do this first:** get an official decision on the method (PLAN.md Q6).
Official OAuth, meaning a registered app with scopes `identity read submit edit`, is the only route that doesn't put accounts at risk.
`token_v2` showed a real ban risk on the very first test. Don't use it on customers' accounts.

**If any live write test happens again (with approval):**

- [ ] Use official OAuth if at all possible. If not, get a written OK on the ban risk first.
- [ ] Use an account that is **at least 1–2 weeks old with some normal, manual activity and karma**. Never a fresh throwaway.
- [ ] **Never create a new account to get around a ban.** That's ban evasion.
- [ ] Use one token and one client. **No debugging against live Reddit.** Reproduce problems with mocks or by reading logs.
- [ ] Use a descriptive User-Agent with a contact, in Reddit's format: `<platform>:<app id>:<version> (by /u/<username>)`.
- [ ] Make **at most 1 write per 10 minutes**, and **at most about 3 writes per session**. Spread a full test over days.
- [ ] Don't create-then-delete in the same session. Leave content up a while, or test edit and delete in a later session.
- [ ] Post only where tests are allowed (r/test), with clearly labelled, non-promotional text, and no links at first.
- [ ] **Stop at the first** 403 block page, `RATELIMIT`, or any warning, and wait at least 24 h.
- [ ] Respect `x-ratelimit-remaining` / `x-ratelimit-reset` and every RATELIMIT wait time. Never retry writes automatically.
- [ ] Don't paste tokens into chats or tickets. Use the script's hidden prompt or a 600-permission file, and log out of the session afterwards.
- [ ] Prefer read-only checks (`/me` once, then stop). Verify writes in a browser, not with extra API calls.

## 7. What is still safe to use

- **Reads via Arctic Shift** need no Reddit account and weren't involved in the ban.
- **Mock-based tests** (`cargo test`, 167 tests) cover the write logic without touching Reddit.
- The **`RedditWriter` trait** lets an official-OAuth writer replace `token_v2` without changing the endpoints.
