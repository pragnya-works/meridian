from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import threading


NPX = """\
import os
from pathlib import Path
import shutil
import sys

args = sys.argv[1:]
with open(os.environ["FAKE_NPX_LOG"], "a") as log:
    print(" ".join(args), file=log)
assert args[:2] == ["--yes", "wrangler@4.171.0"]
assert args[2:4] == ["r2", "object"]
action = args[4]
bucket, key = args[5].split("/", 1)
assert bucket == "meridian-downloads"
path = Path(os.environ["FAKE_R2_STORE"]) / key
if action == "put":
    source = Path(args[args.index("--file") + 1])
    path.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, path)
elif action == "get":
    target = Path(args[args.index("--file") + 1])
    if not path.is_file():
        print("The specified object does not exist.", file=sys.stderr)
        sys.exit(1)
    shutil.copyfile(path, target)
else:
    raise AssertionError(args)
"""

CURL = """\
import json
import os
from pathlib import Path
import sys
from urllib.parse import unquote, urlsplit

args = sys.argv[1:]
if not args[-1].startswith("https://api.cloudflare.com/"):
    with open(os.environ["FAKE_CURL_LOG"], "a") as log:
        print(f"SITE {args[-1]}", file=log)
    if not args[-1].startswith("http://127.0.0.1:"):
        print("curl: (6) Could not resolve host", file=sys.stderr)
        print("000", end="")
        sys.exit(6)
    os.execv(os.environ["REAL_CURL"], ["curl", *args])
method = "GET"
output = None
data = []
body_file = None
url = None
value_options = {"--request", "--header", "--output", "--write-out", "--data-urlencode", "--data-binary", "--retry", "--connect-timeout", "--max-time"}
index = 0
while index < len(args):
    arg = args[index]
    if arg in value_options:
        value = args[index + 1]
        if arg == "--request":
            method = value
        elif arg == "--output":
            output = Path(value)
        elif arg == "--data-urlencode":
            data.append(value)
        elif arg == "--data-binary":
            body_file = Path(value[1:]) if value.startswith("@") else None
        index += 2
    elif arg.startswith("-"):
        index += 1
    else:
        url = arg
        index += 1

assert output is not None and url is not None
root = Path(os.environ["FAKE_R2_STORE"])
with open(os.environ["FAKE_CURL_LOG"], "a") as log:
    print(f"{method} {url}", file=log)


def respond(status, payload):
    output.write_text(json.dumps(payload))
    print(str(status), end="")
    sys.exit(0)


def failure(status, message):
    respond(status, {"success": False, "errors": [{"code": status, "message": message}], "messages": [], "result": None})

parts = urlsplit(url)
expected_prefix = f"/client/v4/accounts/{os.environ['CLOUDFLARE_ACCOUNT_ID']}/r2/buckets/meridian-downloads/objects"
if not parts.path.startswith(expected_prefix):
    failure(404, "unknown R2 objects route")

suffix = parts.path[len(expected_prefix):]
if method == "GET" and suffix == "":
    params = {}
    for entry in data:
        name, value = entry.split("=", 1)
        params[name] = value
    prefix = params.get("prefix", "")
    per_page = int(params.get("per_page", "1000"))
    per_page = int(os.environ.get("FAKE_R2_PAGE_SIZE", per_page))
    start = int(params.get("cursor", "0") or 0)
    object_keys = sorted(
        path.relative_to(root).as_posix()
        for path in root.rglob("*")
        if path.is_file() and path.relative_to(root).as_posix().startswith(prefix)
    )
    page = object_keys[start:start + per_page]
    end = start + len(page)
    truncated = end < len(object_keys)
    respond(200, {
        "success": True,
        "errors": [],
        "messages": [],
        "result": [{"key": key} for key in page],
        "result_info": {"cursor": str(end) if truncated else "", "is_truncated": truncated, "per_page": per_page},
    })

if method == "GET" and suffix.startswith("/"):
    key = unquote(suffix[1:])
    path = root / key
    if not path.is_file():
        failure(404, "The specified object key does not exist.")
    output.write_bytes(path.read_bytes())
    print("200", end="")
    sys.exit(0)

if method == "PUT" and suffix.startswith("/"):
    key = unquote(suffix[1:])
    assert body_file is not None
    path = root / key
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(body_file.read_bytes())
    respond(200, {"success": True, "errors": [], "messages": [], "result": {"key": key}})

if method == "DELETE" and suffix.startswith("/"):
    key = unquote(suffix[1:])
    once = os.environ.get("FAKE_R2_DELETE_FAIL_ONCE")
    marker = Path(os.environ["FAKE_R2_FAILURE_MARKS"]) / "delete-failed"
    if once == key and not marker.exists():
        marker.parent.mkdir(parents=True, exist_ok=True)
        marker.touch()
        failure(500, "injected delete failure")
    path = root / key
    if not path.is_file():
        failure(404, "The specified object key does not exist.")
    path.unlink()
    respond(200, {"success": True, "errors": [], "messages": [], "result": {"key": key}})

failure(400, "unsupported fake curl request")
"""


SIGNER = """import sys

print("A" * 86 + "==")
"""


class FakeSite:
    def __init__(self, store, latest=None, dmg=None):
        self.store = store
        self.latest = latest
        self.dmg = dmg
        self.requests = []

    def answer(self, method, path):
        prefix = "/download/macos/"
        if not path.startswith(prefix):
            return 404, {}, b""
        name = path[len(prefix):]
        stored = self.store / "macos" / name
        if name == "latest.json" and method == "GET":
            if self.latest is not None:
                return self.latest
            if not stored.is_file():
                return 404, {}, b""
            body = stored.read_bytes()
            return 200, {"Content-Length": str(len(body))}, body
        if name.endswith(".dmg") and method == "HEAD":
            if self.dmg is not None:
                status, length = self.dmg
                return status, {} if length is None else {"Content-Length": str(length)}, b""
            if not stored.is_file():
                return 404, {}, b""
            return 200, {"Content-Length": str(stored.stat().st_size)}, b""
        return 405, {}, b""

    def __enter__(self):
        site = self

        class Handler(BaseHTTPRequestHandler):
            def serve(self):
                site.requests.append((self.command, self.path, dict(self.headers)))
                status, headers, body = site.answer(self.command, self.path)
                self.send_response(status)
                for name, value in headers.items():
                    self.send_header(name, value)
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(body)

            do_GET = serve
            do_HEAD = serve

            def log_message(self, *arguments):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        self.thread = threading.Thread(target=self.server.serve_forever, args=(0.01,), daemon=True)
        self.thread.start()
        return self

    def __exit__(self, *error):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()
