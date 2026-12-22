"""Publish the complete, verified release from the current Actions run."""

import hashlib
import json
import os
import subprocess
from pathlib import Path


def output(*command):
    return subprocess.check_output(command, text=True).strip()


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


def verify_remote_tag(tag):
    ref = f"refs/tags/{tag}"
    lines = output("git", "ls-remote", "--exit-code", "origin", ref, f"{ref}^{{}}")
    refs = {name: commit for commit, name in (line.split() for line in lines.splitlines())}
    if refs.get(f"{ref}^{{}}", refs.get(ref)) != output("git", "rev-parse", "HEAD"):
        raise SystemExit(f"Remote tag {tag} no longer points at the built commit")


def sha256(path):
    with path.open("rb") as asset:
        return hashlib.file_digest(asset, "sha256").hexdigest()


def uploaded_digests(endpoint):
    return {
        asset["name"]: asset["digest"] if asset["state"] == "uploaded" else None
        for asset in api_list(endpoint)
    }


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

    verify_remote_tag(tag)
    if release is None:
        subprocess.run(
            ["gh", "release", "create", tag, "--verify-tag", "--draft", "--generate-notes"],
            check=True,
        )
        release = release_for_tag(releases_endpoint, tag)
    if release is None or not release["draft"]:
        raise SystemExit(f"Could not confirm a draft release for {tag}")

    release_endpoint = f"{releases_endpoint}/{release['id']}"
    assets_endpoint = f"{release_endpoint}/assets"
    existing = uploaded_digests(assets_endpoint)
    unexpected = existing.keys() - expected.keys()
    if unexpected:
        raise SystemExit(f"Unexpected assets in draft {tag}: {', '.join(sorted(unexpected))}")
    # Resume a partial upload and replace only incomplete or different assets.
    pending = [str(path) for path in hashes if existing.get(path.name) != expected[path.name]]
    if pending:
        subprocess.run(["gh", "release", "upload", tag, *pending, "--clobber"], check=True)
    if uploaded_digests(assets_endpoint) != expected:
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
