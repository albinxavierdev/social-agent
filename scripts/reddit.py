#!/usr/bin/env python3
"""Hand-test the Reddit endpoints: signs each request like LetWeMarket does and prints the response.
Standard library only.

  ./scripts/reddit.py GET  '/reddit/posts?subreddit=rust&sort=new&limit=3'
  ./scripts/reddit.py GET  '/reddit/comments/1abcd?sort=top'
  ./scripts/reddit.py POST /reddit/comments '{"thing_id":"t3_1abcd","text":"hello"}'     # asks you to paste token_v2

Paths are relative to /internal/v1. GET defaults to x-allowed-actions=read, other methods to publish.
token_v2 (needed for writes and /reddit/me), first match wins:
  --token VALUE      paste it on the command line (note: stays in your shell history)
  --token-file PATH  read it from a file
  $REDDIT_TOKEN_V2   environment variable
  otherwise          you are asked to paste it (hidden input, not saved anywhere)
Use a THROWAWAY Reddit account for writes.

Env: API_BASE (default http://127.0.0.1:8787), DEV_SECRET (must match INTERNAL_AUTH_SECRETS on the server).
"""
import argparse, getpass, hashlib, hmac, json, os, sys, time, urllib.error, urllib.request

BASE = os.environ.get("API_BASE", "http://127.0.0.1:8787")
SECRET = os.environ.get("DEV_SECRET", "dev-secret-dev-secret-dev-secret-1234")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("method", choices=["GET", "POST", "PATCH", "DELETE"], type=str.upper)
    ap.add_argument("path", help="e.g. /reddit/posts?subreddit=rust (prefix /internal/v1 is added)")
    ap.add_argument("body", nargs="?", default="", help="JSON body for POST/PATCH")
    ap.add_argument("--actions", help="x-allowed-actions (default: read for GET, publish otherwise)")
    ap.add_argument("--tenant", default="t1")
    ap.add_argument("--brand", default="b1")
    ap.add_argument("-t", "--token", help="token_v2 value (stays in shell history; omit it to be prompted instead)")
    ap.add_argument("--token-file", help="file containing the token_v2")
    ap.add_argument("--no-token", action="store_true", help="do not send x-reddit-token even if set")
    ap.add_argument("-v", "--verbose", action="store_true", help="also print status line and response headers")
    a = ap.parse_args()

    path = a.path if a.path.startswith("/internal/v1") else "/internal/v1" + (a.path if a.path.startswith("/") else "/" + a.path)
    body = a.body.encode()
    if body:
        json.loads(body)  # fail fast on bad JSON
    ts = str(int(time.time()))
    sig = hmac.new(SECRET.encode(), f"{ts}\n{a.method}\n{path}\n{hashlib.sha256(body).hexdigest()}".encode(), hashlib.sha256).hexdigest()
    headers = {
        "content-type": "application/json",
        "x-lwm-timestamp": ts,
        "x-lwm-signature": sig,
        "x-tenant-id": a.tenant,
        "x-brand-id": a.brand,
        "x-allowed-actions": a.actions or ("read" if a.method == "GET" else "publish"),
    }
    needs_token = a.method != "GET" or path.split("?")[0].rstrip("/").endswith("/reddit/me")
    token = None
    if a.token:
        token = a.token.strip()
    elif a.token_file:
        token = open(os.path.expanduser(a.token_file)).read().strip()
    elif os.environ.get("REDDIT_TOKEN_V2"):
        token = os.environ["REDDIT_TOKEN_V2"].strip()
    elif needs_token and not a.no_token and sys.stdin.isatty():
        token = getpass.getpass("Paste token_v2 (hidden) and press Enter: ").strip()
    if token and token.lower().startswith("token_v2="):
        token = token.split("=", 1)[1]  # tolerate pasting the whole cookie pair
    if token and not a.no_token:
        headers["x-reddit-token"] = token

    req = urllib.request.Request(BASE + path, data=body or None, method=a.method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=180) as r:
            status, rh, raw = r.status, r.headers, r.read()
    except urllib.error.HTTPError as e:
        status, rh, raw = e.code, e.headers, e.read()
    except urllib.error.URLError as e:
        sys.exit(f"cannot reach {BASE}: {e.reason}  (is the server running?)")
    if a.verbose:
        print(f"HTTP {status}", file=sys.stderr)
        for k in ("x-request-id", "x-trace-id", "retry-after"):
            if rh.get(k):
                print(f"{k}: {rh.get(k)}", file=sys.stderr)
    try:
        print(json.dumps(json.loads(raw), indent=2, ensure_ascii=False))
    except ValueError:
        print(raw.decode(errors="replace"))
    sys.exit(0 if status < 400 else 1)


if __name__ == "__main__":
    main()
