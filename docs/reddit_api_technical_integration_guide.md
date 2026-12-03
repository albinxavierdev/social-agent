# Reddit API – Technical Integration Guide for Developers

## Objective

Build an integration that allows our application to connect to Reddit accounts and perform the following operations:

1. Fetch Reddit posts.
2. Fetch comments on posts.
3. Publish new posts to subreddits.
4. Publish comments and replies.
5. Retrieve, edit and delete our own comments and posts.
6. Manage multiple connected Reddit accounts through OAuth 2.0.

**Recommended approach:** Use the official Reddit API (OAuth 2.0), not web scraping or unofficial Reddit libraries.

## 1. Reddit developer account and API access

The developer needs to:

1. Create or access a Reddit developer account.
2. Open [Reddit App Preferences](https://www.reddit.com/prefs/apps).
3. Create an application.
4. Select **Web App** as the application type for a server-side integration supporting multiple users.
5. Configure the OAuth redirect URL.
6. Obtain:
   - Client ID
   - Client Secret
   - Redirect URI

**Important:** Reddit requires OAuth authentication. For a multi-user SaaS integration, each customer must authorize their own Reddit account. Do not use one employee's credentials for every customer.

Reddit also has API access and developer policy requirements. Confirm that the intended commercial use is permitted before building the production integration.

## 2. Required OAuth permissions (scopes)

Request the following scopes:

| Scope | Purpose |
|---|---|
| `identity` | Identify the connected Reddit account |
| `read` | Read posts, comments and threads |
| `submit` | Publish posts and comments |
| `edit` | Edit and delete your own posts/comments |

These permissions should cover the core integration requirements.

## 3. OAuth 2.0 authentication flow

Use Reddit's authorization-code flow.

1. **User clicks Connect Reddit:** Redirect the user to Reddit's authorization page.
2. **Reddit authorization:** User logs into Reddit and approves the requested permissions.
3. **Authorization code:** Reddit redirects to your configured callback URL with a temporary `code`.
4. **Exchange code for tokens:** Backend exchanges the code for an access token and refresh token.
5. **Store account connection:** Store tokens securely against the corresponding application user.
6. **Access Reddit API:** Use the access token to fetch posts, comments and publish content.

**Authorization URL:**

```text
https://www.reddit.com/api/v1/authorize
```

Example parameters:

```text
client_id=YOUR_CLIENT_ID
response_type=code
state=RANDOM_CSRF_VALUE
redirect_uri=YOUR_CALLBACK_URL
duration=permanent
scope=identity read submit edit
```

**Token endpoint:**

```http
POST https://www.reddit.com/api/v1/access_token
```

Exchange the authorization code using:

```text
grant_type=authorization_code
code=AUTHORIZATION_CODE
redirect_uri=YOUR_CALLBACK_URL
```

Authenticate the token request using HTTP Basic authentication with your client ID and client secret.

For refreshing:

```text
grant_type=refresh_token
refresh_token=YOUR_REFRESH_TOKEN
```

Use the refresh token to obtain a new access token without asking the user to authorize again.

## 4. Reddit API endpoints required

The primary API base URL is:

```text
https://oauth.reddit.com
```

### A. Fetch posts

| Requirement | Method | Endpoint |
|---|---|---|
| Fetch subreddit posts | GET | `/r/{subreddit}/new` |
| Fetch popular posts | GET | `/r/{subreddit}/hot` |
| Fetch top posts | GET | `/r/{subreddit}/top` |
| Fetch posts from home feed | GET | `/best` |
| Search Reddit posts | GET | `/search` |
| Fetch a specific post | GET | `/api/info?id=t3_POST_ID` |

Example:

```http
GET https://oauth.reddit.com/r/technology/new?limit=25
```

### B. Fetch comments

| Requirement | Method | Endpoint |
|---|---|---|
| Fetch comments for a post | GET | `/comments/{post_id}` |
| Fetch comments sorted by newest | GET | `/comments/{post_id}?sort=new` |
| Fetch comments sorted by top | GET | `/comments/{post_id}?sort=top` |
| Fetch additional comments | GET | `/api/morechildren` |

Example:

```http
GET https://oauth.reddit.com/comments/POST_ID?limit=100&sort=new
```

The response includes the post and its comment tree. Implement recursive parsing because comments can contain nested replies.

### C. Publish posts

Endpoint:

```http
POST https://oauth.reddit.com/api/submit
```

Text post example:

```json
{
  "sr": "technology",
  "kind": "self",
  "title": "Our new product launch",
  "text": "Here is our announcement.",
  "api_type": "json"
}
```

Link post example:

```json
{
  "sr": "technology",
  "kind": "link",
  "title": "Read our latest article",
  "url": "https://example.com/article",
  "api_type": "json"
}
```

Supported post types include text, link, image and video posts. Media publishing requires additional handling and should be implemented against Reddit's current media-upload documentation.

### D. Publish comments and replies

Endpoint:

```http
POST https://oauth.reddit.com/api/comment
```

Example:

```json
{
  "thing_id": "t3_POST_ID",
  "text": "Thanks for sharing this!",
  "api_type": "json"
}
```

For replying to an existing comment, use its `t1_` fullname instead of the post's `t3_` fullname.

### E. Edit posts and comments

Endpoint:

```http
POST https://oauth.reddit.com/api/editusertext
```

Example:

```json
{
  "thing_id": "t1_COMMENT_ID",
  "text": "Updated comment content",
  "api_type": "json"
}
```

This endpoint supports editing comment text and self-post body text.

### F. Delete posts and comments

Endpoint:

```http
POST https://oauth.reddit.com/api/del
```

Example:

```text
id=t1_COMMENT_ID
```

The authenticated account can delete its own content, subject to Reddit permissions.

## 5. Required API headers

Every OAuth API request should include:

```http
Authorization: Bearer ACCESS_TOKEN
User-Agent: web:com.yourcompany.reddit:v1.0.0 (by /u/YOUR_USERNAME)
```

For POST requests, send parameters in the format required by the endpoint, generally `application/x-www-form-urlencoded`.

**Important:** Use a unique, descriptive User-Agent. Avoid generic browser or library User-Agent values.

## 6. Pagination and data handling

Reddit uses cursor-based pagination rather than conventional page numbers.

| Field | Purpose |
|---|---|
| `after` | Fetch the next set of results |
| `before` | Fetch previous results |
| `limit` | Number of results |
| `children` | Returned comments |
| `data` | Actual response content |

Recommended implementation:

- Default limit: 25–100 results, subject to endpoint limits.
- Save the `after` cursor.
- Load additional results when requested.
- Support nested comments and replies.
- Avoid fetching entire Reddit communities repeatedly.

## 7. Rate limits and API restrictions

Reddit documents rate limits for its Data API. Limits and access conditions can depend on the access arrangement and may change. Do not hard-code an assumed universal quota.

The developer should:

- Monitor `X-Ratelimit-Used`.
- Monitor `X-Ratelimit-Remaining`.
- Monitor `X-Ratelimit-Reset`.
- Implement exponential backoff for HTTP 429 responses.
- Cache frequently requested data.
- Avoid unnecessary repeated API requests.

Other important restrictions:

- Follow Reddit's Developer Terms, Data API Terms and Responsible Builder Policy.
- Respect Reddit's rules for retention, deletion and use of Reddit content.
- Commercial API usage may require additional approval or arrangements.
- Confirm current data-retention requirements with Reddit before deciding what to store.

## 8. Recommended integration architecture

For a SaaS application, implement the integration as follows:

```mermaid
flowchart TD
    A[Your Application] --> B[Connect Reddit]
    B --> C[Reddit OAuth 2.0]
    C --> D[User Authorization]
    D --> E[Backend OAuth Callback]
    E --> F[Encrypted Token Storage]
    F --> G[Reddit API Service]
    G --> H[Fetch Posts]
    G --> I[Fetch Comments]
    G --> J[Publish Posts]
    G --> K[Publish Comments]
    G --> L[Edit / Delete Content]
    H --> M[Application Database]
    I --> M
    J --> M
    K --> M
```

### Backend modules to develop

| Module | Responsibility |
|---|---|
| `reddit-oauth` | Account connection and authorization |
| `reddit-auth` | Token management and refreshing |
| `reddit-posts` | Fetch and publish posts |
| `reddit-comments` | Fetch, publish and reply to comments |
| `reddit-search` | Search posts and communities |
| `reddit-media` | Image and video publishing |
| `reddit-sync` | Synchronization and pagination |
| `reddit-notifications` | Internal event handling and notifications |

Do not assume Reddit provides webhooks for all post and comment events. Polling and synchronization may be required.

## 9. Suggested database structure

Create a table for connected Reddit accounts.

### `reddit_accounts`

| Field | Description |
|---|---|
| `id` | Internal account ID |
| `user_id` | Application user ID |
| `reddit_username` | Connected Reddit username |
| `reddit_user_id` | Reddit account identifier |
| `access_token` | Encrypted OAuth access token |
| `refresh_token` | Encrypted refresh token |
| `token_expires_at` | Access token expiry |
| `scopes` | Authorized scopes |
| `connected_at` | Connection date |
| `status` | Connected / Disconnected |

Create separate tables for synchronized posts and comments if the application needs to display or manage synchronized content. Apply Reddit's current retention and deletion requirements to any stored Reddit data.

## 10. Developer acceptance checklist

- [ ] Connect Reddit account using OAuth.
- [ ] Retrieve authenticated Reddit username.
- [ ] Fetch subreddit posts.
- [ ] Fetch home feed posts.
- [ ] Search Reddit posts.
- [ ] Fetch comments and nested replies.
- [ ] Publish text posts.
- [ ] Publish link posts.
- [ ] Publish comments.
- [ ] Reply to comments.
- [ ] Edit own comments.
- [ ] Edit own text posts.
- [ ] Delete own posts and comments.
- [ ] Implement pagination.
- [ ] Implement token refresh.
- [ ] Implement rate-limit handling.
- [ ] Encrypt and securely store tokens.
- [ ] Support multiple connected Reddit accounts.
- [ ] Handle revoked access and disconnected accounts.
- [ ] Handle API errors and permission failures.

## 11. Official documentation and resources

| Resource | Link |
|---|---|
| Reddit Developer Portal | https://developers.reddit.com/ |
| Reddit API documentation | https://www.reddit.com/dev/api/ |
| OAuth2 guide | https://github.com/reddit-archive/reddit/wiki/OAuth2 |
| Reddit App Registration | https://www.reddit.com/prefs/apps |
| Data API Terms | https://redditinc.com/policies/data-api-terms |
| Developer Terms | https://redditinc.com/policies/developer-terms |
| Reddit Data API access information | https://support.reddithelp.com/hc/en-us/articles/16160319875092-Reddit-Data-API-Wiki |
| Reddit Developer Community | https://www.reddit.com/r/redditdev/ |

## 12. Important: confirm API access before production development

Reddit's API access and commercial-use requirements can change. Creating an application does not automatically grant unrestricted production access.

Before committing to production development:

1. Register the Reddit application.
2. Review the current Data API access requirements.
3. Contact Reddit through its [Data API access information page](https://support.reddithelp.com/hc/en-us/articles/16160319875092-Reddit-Data-API-Wiki).
4. Explain that the application is a SaaS platform allowing users to connect their own Reddit accounts, read posts/comments and publish content.
5. Confirm commercial-use permission, applicable pricing and production access.

## Recommended implementation

Build this as a dedicated Reddit connector using OAuth 2.0, with separate account connections and a unified publishing and comment-management service. This will also make it easier to integrate Reddit alongside other social platforms later.

**Critical dependency:** Confirm Reddit's approval and commercial-use requirements for the intended SaaS use case before committing to production development.

curl -H "Authorization: Bearer reddit-api-2798c181dfce659b080928b5a72a37f41addb750210f7f03" \
  "https://api.redditapis.com/api/reddit/posts?subreddit=technology&sort=new&limit=25"