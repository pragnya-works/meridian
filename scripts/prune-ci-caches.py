#!/usr/bin/env python3

import json
import os
import re
import subprocess
import sys
from urllib.parse import quote

HASH_SUFFIX = re.compile(r"(-[0-9a-f]{8,})+$")
PULL_REF = re.compile(r"refs/pull/(\d+)/(?:merge|head)")
BRANCH_REF = re.compile(r"refs/heads/(.+)")
PAGE = 100
BUDGET = 25 * 10**8


class NotFound(Exception):
    pass


def api(path, method="GET"):
    result = subprocess.run(["gh", "api", "--method", method, path], stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, text=True)
    if result.returncode != 0:
        if "(HTTP 404)" in result.stderr:
            raise NotFound(path)
        sys.stderr.write(result.stderr)
        raise SystemExit(f"GitHub API {method} {path} failed")
    return json.loads(result.stdout) if result.stdout.strip() else None


def pages(path, field=None):
    items, page = [], 1
    while True:
        reply = api(f"{path}{'&' if '?' in path else '?'}per_page={PAGE}&page={page}")
        batch = reply[field] if field else reply
        items += batch
        if len(batch) < PAGE:
            return items
        page += 1


def family(cache):
    return cache["ref"], HASH_SUFFIX.sub("", cache["key"]), cache["version"]


def branch_exists(repo, name):
    try:
        api(f"repos/{repo}/git/ref/heads/{quote(name, safe='/')}")
        return True
    except NotFound:
        return False


def plan(repo):
    caches = pages(f"repos/{repo}/actions/caches?sort=created_at&direction=desc", "actions_caches")
    default = api(f"repos/{repo}")["default_branch"]
    open_pulls = {pull["number"] for pull in pages(f"repos/{repo}/pulls?state=open")}
    live = {}
    for ref in sorted({cache["ref"] for cache in caches}):
        if pull := PULL_REF.fullmatch(ref):
            live[ref] = int(pull[1]) in open_pulls
        elif (branch := BRANCH_REF.fullmatch(ref)) and branch[1] != default:
            live[ref] = branch_exists(repo, branch[1])
        else:
            live[ref] = True

    newest = {}
    for cache in caches:
        if live[cache["ref"]]:
            current = newest.get(family(cache))
            if current is None or (cache["created_at"], cache["id"]) > (current["created_at"], current["id"]):
                newest[family(cache)] = cache
    kept = {cache["id"] for cache in newest.values()}
    stale = [cache for cache in caches if cache["id"] not in kept]

    remaining = [cache for cache in caches if cache["id"] in kept]
    size = sum(cache["size_in_bytes"] for cache in remaining)
    evictable = sorted(remaining, key=lambda cache: (cache["ref"] == f"refs/heads/{default}",
                                                     cache["last_accessed_at"], cache["id"]))
    for cache in evictable:
        if size <= BUDGET:
            break
        stale.append(cache)
        size -= cache["size_in_bytes"]
        if cache["ref"] == f"refs/heads/{default}":
            print(f"::warning::Evicting {cache['key']} from {default} to stay within the "
                  f"{BUDGET / 1e9:.1f} GB cache budget. Shrink what the jobs cache.")
    return caches, stale


def gigabytes(caches):
    return f"{sum(cache['size_in_bytes'] for cache in caches) / 1e9:.2f} GB"


def main():
    repo = os.environ["GH_REPO"]
    dry_run = sys.argv[1:] == ["--dry-run"]
    if sys.argv[1:] and not dry_run:
        raise SystemExit("usage: prune-ci-caches.py [--dry-run]")
    caches, stale = plan(repo)
    for cache in stale:
        print(f"{'Would delete' if dry_run else 'Deleting'} {cache['key']} on {cache['ref']}", flush=True)
        if not dry_run:
            try:
                api(f"repos/{repo}/actions/caches/{cache['id']}", method="DELETE")
            except NotFound:
                pass
    kept = [cache for cache in caches if cache not in stale]
    print(f"Kept {len(kept)} caches ({gigabytes(kept)}); "
          f"{'would free' if dry_run else 'freed'} {gigabytes(stale)} from {len(stale)}.")


if __name__ == "__main__":
    main()
