"""Publish the complete, verified release from the current Actions run."""

import hashlib
import json
import os
import subprocess
from pathlib import Path
from urllib.parse import urlencode, urlsplit


def output(*command):
    return subprocess.check_output(command, encoding="utf-8").strip()


def api_list(endpoint):
    pages = json.loads(output("gh", "api", "--paginate", "--slurp", endpoint))
    return [item for page in pages for item in page]


def release_for_tag(releases_endpoint, tag):
    matches = [
        release for release in api_list(releases_endpoint) if release["tag_name"] == tag
    ]
    if len(matches) > 1:
        raise SystemExit(f"Multiple releases exist for {tag}")
    return next(iter(matches), None)


def create_draft(releases_endpoint, tag, commit):
    # Use the creation response. A new draft may not appear in the release list yet.
    release = json.loads(
        output(
            "gh", "api", "--method", "POST", releases_endpoint,
            "-f", f"tag_name={tag}", "-f", f"target_commitish={commit}",
            "-F", "draft=true", "-F", "generate_release_notes=true",
        )
    )
    if release.get("tag_name") != tag or release.get("draft") is not True:
        raise SystemExit(f"GitHub did not confirm a draft release for {tag}")
    return release


def verify_remote_tag(tag):
    ref = f"refs/tags/{tag}"
    lines = output("git", "ls-remote", "--exit-code", "origin", ref, f"{ref}^{{}}")
    refs = {name: commit for commit, name in (line.split() for line in lines.splitlines())}
    commit = output("git", "rev-parse", "HEAD")
    if refs.get(f"{ref}^{{}}", refs.get(ref)) != commit:
        raise SystemExit(f"Remote tag {tag} no longer points at the built commit")
    return commit


def sha256(path):
    with path.open("rb") as asset:
        return hashlib.file_digest(asset, "sha256").hexdigest()


def uploaded_digest(asset):
    if asset and asset["state"] == "uploaded":
        return asset.get("digest")
    return None


def upload_asset(upload_url, path):
    url = f"{upload_url}?{urlencode({'name': path.name})}"
    subprocess.run(
        [
            "gh", "api", "--method", "POST", url,
            "-H", "Content-Type: application/octet-stream",
            "-H", f"Content-Length: {path.stat().st_size}",
            "--input", str(path), "--silent",
        ],
        check=True,
    )


def publish():
    tag = os.environ["GITHUB_REF_NAME"]
    repository = os.environ["GH_REPO"]
    releases_endpoint = f"repos/{repository}/releases"
    release = release_for_tag(releases_endpoint, tag)
    if release is not None and not release["draft"]:
        print(f"{tag} is already published: {release['html_url']}")
        return

    dist = Path("dist")
    archives = sorted([*dist.glob("*.zip"), *dist.glob("*.tar.gz")])
    if len(archives) != 6 or any(
        not path.name.startswith(f"canvas-tui-{tag}-") for path in archives
    ):
        raise SystemExit(f"Expected six release archives for {tag}")

    hashes = {path: sha256(path) for path in archives}
    checksums = dist / "SHA256SUMS"
    checksums.write_text(
        "".join(f"{digest}  {path.name}\n" for path, digest in hashes.items()),
        encoding="ascii",
    )
    hashes[checksums] = sha256(checksums)
    expected = {path.name: f"sha256:{digest}" for path, digest in hashes.items()}

    commit = verify_remote_tag(tag)
    if release is None:
        release = create_draft(releases_endpoint, tag, commit)

    release_endpoint = f"{releases_endpoint}/{release['id']}"
    assets_endpoint = f"{release_endpoint}/assets"
    upload_url = release["upload_url"].split("{", 1)[0]
    parsed_upload_url = urlsplit(upload_url)
    if (
        parsed_upload_url.scheme != "https"
        or parsed_upload_url.netloc != "uploads.github.com"
        or parsed_upload_url.path.casefold() != f"/{assets_endpoint}".casefold()
        or parsed_upload_url.query
        or parsed_upload_url.fragment
    ):
        raise SystemExit(f"Unexpected upload URL for draft {tag}")

    existing = {asset["name"]: asset for asset in api_list(assets_endpoint)}
    unexpected = existing.keys() - expected.keys()
    if unexpected:
        raise SystemExit(f"Unexpected assets in draft {tag}: {', '.join(sorted(unexpected))}")
    # Resume a partial upload and replace only incomplete or different assets.
    for path in hashes:
        asset = existing.get(path.name)
        if uploaded_digest(asset) == expected[path.name]:
            continue
        if asset is not None:
            subprocess.run(
                [
                    "gh", "api", "--method", "DELETE",
                    f"{releases_endpoint}/assets/{asset['id']}", "--silent",
                ],
                check=True,
            )
        upload_asset(upload_url, path)
    uploaded = {
        asset["name"]: uploaded_digest(asset) for asset in api_list(assets_endpoint)
    }
    if uploaded != expected:
        raise SystemExit(f"GitHub does not have the complete verified asset set for {tag}")

    verify_remote_tag(tag)
    if json.loads(output("gh", "api", release_endpoint))["draft"]:
        subprocess.run(
            ["gh", "api", "--method", "PATCH", release_endpoint, "-F", "draft=false",
             "--jq", ".html_url"],
            check=True,
        )


if __name__ == "__main__":
    publish()
