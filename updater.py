"""Pure-Python GitHub Releases updater, downloader, and Windows self-update helpers."""

from __future__ import annotations

from dataclasses import dataclass, field
import hashlib
import json
import os
from pathlib import Path
import re
import ssl
import subprocess
import sys
import tempfile
import threading
from typing import Any, Callable
from urllib.error import HTTPError, URLError
from urllib.parse import urlparse
from urllib.request import HTTPRedirectHandler, HTTPSHandler, Request, build_opener
import zipfile


APP_VERSION = "0.1.0"
DEFAULT_REPO_OWNER = "max071985"
DEFAULT_REPO_NAME = "com-helper"
DEFAULT_REPO_SLUG = f"{DEFAULT_REPO_OWNER}/{DEFAULT_REPO_NAME}"
DEFAULT_REPO_URL = f"https://github.com/{DEFAULT_REPO_SLUG}"
RELEASES_PAGE_URL = f"{DEFAULT_REPO_URL}/releases"
GITHUB_API_BASE = "https://api.github.com"
USER_AGENT = f"COMBoardDiff/{APP_VERSION}"
REQUEST_TIMEOUT_S = 15.0
DOWNLOAD_TIMEOUT_S = 60.0
SETTINGS_SCHEMA_VERSION = 1
MAX_API_RESPONSE_BYTES = 2 * 1024 * 1024
MAX_DOWNLOAD_BYTES = 250 * 1024 * 1024

ALLOWED_WEB_HOSTS = frozenset({"github.com"})
ALLOWED_DOWNLOAD_HOSTS = frozenset(
    {
        "github.com",
        "api.github.com",
        "objects.githubusercontent.com",
        "release-assets.githubusercontent.com",
        "codeload.github.com",
    }
)

_REPO_SLUG_RE = re.compile(
    r"^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})/[A-Za-z0-9._-]{1,100}$"
)
_SHA256_HEX_RE = re.compile(r"^[0-9a-f]{64}$")
_UNSAFE_BATCH_CHARS = frozenset('"%!&|<>^\r\n\0')

_VERSION_RE = re.compile(
    r"^(?:[a-zA-Z_-]*?)(\d+(?:\.\d+)*)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$"
)


class UpdateError(RuntimeError):
    """Raised when checking for, downloading, or applying an update fails."""


def validate_repo_slug(slug: str) -> str:
    """Validate and normalize a GitHub 'owner/repo' slug."""
    cleaned = (slug or "").strip().strip("/")
    if not cleaned or ".." in cleaned.split("/") or not _REPO_SLUG_RE.match(cleaned):
        raise UpdateError(f"Invalid GitHub repository slug: {slug!r}")
    return cleaned


def is_trusted_github_host(hostname: str, allowed_hosts: frozenset[str]) -> bool:
    """Return True if hostname is an allowed GitHub host or download CDN subdomain."""
    host = (hostname or "").strip().lower().rstrip(".")
    if not host:
        return False
    if host in allowed_hosts:
        return True
    if allowed_hosts is ALLOWED_DOWNLOAD_HOSTS and host.endswith(".githubusercontent.com"):
        return len(host) > len(".githubusercontent.com")
    return False


def validate_https_url(
    url: str,
    allowed_hosts: frozenset[str] = ALLOWED_DOWNLOAD_HOSTS,
) -> str:
    """Validate that url is a credential-free HTTPS URL on a trusted GitHub host."""
    cleaned = (url or "").strip()
    parsed = urlparse(cleaned)
    if parsed.scheme.lower() != "https":
        raise UpdateError(f"Refusing non-HTTPS URL: {url!r}")
    if parsed.username is not None or parsed.password is not None:
        raise UpdateError("Refusing URL containing embedded credentials.")
    hostname = parsed.hostname or ""
    if not is_trusted_github_host(hostname, allowed_hosts):
        raise UpdateError(f"Refusing untrusted host {hostname!r} in URL: {url!r}")
    return cleaned


def safe_staging_subdir(version_label: str, base_dir: Path | None = None) -> Path:
    """Return a sanitized staging directory strictly contained within base_dir."""
    root = (base_dir or default_updates_dir()).resolve()
    sanitized = re.sub(r"[^A-Za-z0-9._-]", "_", (version_label or "").strip())
    sanitized = sanitized.lstrip("._") or "release"
    target = (root / f"rel_{sanitized}").resolve()
    if not target.is_relative_to(root):
        raise UpdateError(f"Invalid staging directory for version {version_label!r}")
    return target


def _validate_batch_path(path: Path, label: str) -> str:
    """Resolve a path and reject characters that could inject commands into cmd.exe .bat."""
    resolved = str(path.resolve())
    if not resolved or any(ch in _UNSAFE_BATCH_CHARS for ch in resolved):
        raise UpdateError(f"Unsafe characters in {label} path: {resolved!r}")
    return resolved


def parse_version(
    raw: str,
) -> tuple[tuple[int, ...], tuple[tuple[int, int | str], ...]] | None:
    """Parse a SemVer-like version or tag (e.g. 'v1.2.3-rc.1+build') for comparison."""
    text = (raw or "").strip()
    if not text:
        return None
    match = _VERSION_RE.match(text)
    if not match:
        return None

    core_str, prerelease_str = match.group(1), match.group(2)
    core = tuple(int(part) for part in core_str.split("."))

    prerelease: list[tuple[int, int | str]] = []
    if prerelease_str:
        for token in prerelease_str.split("."):
            if not token:
                return None
            if token.isdigit():
                prerelease.append((0, int(token)))
            else:
                prerelease.append((1, token.lower()))

    return core, tuple(prerelease)


def compare_versions(v1: str, v2: str) -> int:
    """Compare two version strings (-1 if v1 < v2, 0 if equal, 1 if v1 > v2)."""
    parsed1 = parse_version(v1)
    parsed2 = parse_version(v2)
    if parsed1 is None or parsed2 is None:
        raise ValueError(f"Unparseable version: {v1!r} vs {v2!r}")

    core1, pre1 = parsed1
    core2, pre2 = parsed2
    max_len = max(len(core1), len(core2))
    padded1 = core1 + (0,) * (max_len - len(core1))
    padded2 = core2 + (0,) * (max_len - len(core2))

    if padded1 != padded2:
        return 1 if padded1 > padded2 else -1

    # Stable release has higher precedence than any prerelease with the same core.
    if not pre1 and not pre2:
        return 0
    if not pre1:
        return 1
    if not pre2:
        return -1

    for tok1, tok2 in zip(pre1, pre2):
        if tok1 != tok2:
            return 1 if tok1 > tok2 else -1

    if len(pre1) != len(pre2):
        return 1 if len(pre1) > len(pre2) else -1
    return 0


def is_newer_version(remote: str, current: str) -> bool:
    """Return True if remote is strictly newer than current; False if equal, older, or unparseable."""
    try:
        return compare_versions(remote, current) > 0
    except ValueError:
        return False


@dataclass(frozen=True)
class ReleaseAsset:
    """Downloadable asset attached to a GitHub Release."""

    name: str
    download_url: str
    size: int = 0
    content_type: str = ""
    digest: str = ""


def select_preferred_asset(assets: list[ReleaseAsset]) -> ReleaseAsset | None:
    """Select the most appropriate Windows release asset (.exe preferred over .zip)."""
    if not assets:
        return None

    def _is_named_app(name: str) -> bool:
        low = name.lower()
        return "comboarddiff" in low or "com-helper" in low

    for asset in assets:
        if asset.name.lower().endswith(".exe") and _is_named_app(asset.name):
            return asset
    for asset in assets:
        if asset.name.lower().endswith(".exe"):
            return asset
    for asset in assets:
        if asset.name.lower().endswith(".zip") and _is_named_app(asset.name):
            return asset
    for asset in assets:
        if asset.name.lower().endswith(".zip"):
            return asset
    return None


@dataclass(frozen=True)
class ReleaseInfo:
    """Metadata for a single GitHub Release."""

    tag_name: str
    version: str
    name: str
    body: str
    html_url: str
    published_at: str = ""
    prerelease: bool = False
    draft: bool = False
    assets: list[ReleaseAsset] = field(default_factory=list)

    @property
    def preferred_asset(self) -> ReleaseAsset | None:
        return select_preferred_asset(self.assets)


@dataclass(frozen=True)
class UpdateCheckResult:
    """Result of checking a remote repository for newer releases."""

    current_version: str
    latest_release: ReleaseInfo | None
    available_releases: list[ReleaseInfo]
    update_available: bool
    repo_slug: str
    status_message: str


@dataclass
class UpdateSettings:
    """Persisted user preferences for update checks."""

    repo_slug: str = DEFAULT_REPO_SLUG
    include_prereleases: bool = False
    check_on_startup: bool = False

    def to_dict(self) -> dict[str, Any]:
        return {
            "repo_slug": self.repo_slug,
            "include_prereleases": self.include_prereleases,
            "check_on_startup": self.check_on_startup,
        }

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> UpdateSettings:
        raw_slug = str(data.get("repo_slug") or DEFAULT_REPO_SLUG)
        try:
            slug = validate_repo_slug(raw_slug)
        except UpdateError:
            slug = DEFAULT_REPO_SLUG
        return cls(
            repo_slug=slug,
            include_prereleases=bool(data.get("include_prereleases", False)),
            check_on_startup=bool(data.get("check_on_startup", False)),
        )


def default_settings_path() -> Path:
    """Return the default persistent settings JSON path."""
    appdata = os.environ.get("APPDATA")
    if appdata:
        return Path(appdata) / "COMBoardDiff" / "settings.json"
    return Path.home() / ".comboarddiff" / "settings.json"


class UpdateSettingsStore:
    """Persistent atomic JSON storage for UpdateSettings."""

    def __init__(self, path: Path | None = None) -> None:
        self.path = path or default_settings_path()

    def load(self) -> UpdateSettings:
        if not self.path.exists():
            return UpdateSettings()
        raw = json.loads(self.path.read_text(encoding="utf-8"))
        if isinstance(raw, dict) and isinstance(raw.get("updates"), dict):
            return UpdateSettings.from_dict(raw["updates"])
        if isinstance(raw, dict):
            return UpdateSettings.from_dict(raw)
        return UpdateSettings()

    def save(self, settings: UpdateSettings) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "schema_version": SETTINGS_SCHEMA_VERSION,
            "updates": settings.to_dict(),
        }
        fd, tmp_name = tempfile.mkstemp(
            dir=str(self.path.parent),
            prefix="settings_",
            suffix=".tmp",
        )
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as fh:
                json.dump(payload, fh, indent=2)
            os.replace(tmp_name, self.path)
        except Exception:
            try:
                os.unlink(tmp_name)
            except OSError:
                pass
            raise


def create_ssl_context() -> ssl.SSLContext:
    """Create a verifying SSLContext with both OS certs and certifi CA bundle."""
    ctx = ssl.create_default_context()
    try:
        import certifi

        cafile = certifi.where()
        if cafile and Path(cafile).exists():
            ctx.load_verify_locations(cafile=cafile)
    except Exception:
        pass
    return ctx


class _HttpsOnlyRedirectHandler(HTTPRedirectHandler):
    """Ensure HTTP redirects stay on HTTPS and trusted GitHub hosts."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        validate_https_url(newurl, ALLOWED_DOWNLOAD_HOSTS)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def _default_open(
    req: Request,
    timeout: float,
    opener: Callable[..., Any] | None,
) -> Any:
    if opener is not None:
        return opener(req, timeout=timeout)
    url_opener = build_opener(
        HTTPSHandler(context=create_ssl_context()),
        _HttpsOnlyRedirectHandler(),
    )
    return url_opener.open(req, timeout=timeout)


def _normalize_version_string(tag_name: str) -> str:
    stripped = (tag_name or "").strip()
    if stripped.startswith(("v", "V")) and len(stripped) > 1 and stripped[1].isdigit():
        return stripped[1:]
    return stripped


def _parse_release_item(item: dict[str, Any]) -> ReleaseInfo:
    tag_name = str(item.get("tag_name") or "").strip()
    version = _normalize_version_string(tag_name)
    name = str(item.get("name") or tag_name or "Release").strip()
    body = str(item.get("body") or "").strip()
    raw_html_url = str(item.get("html_url") or RELEASES_PAGE_URL).strip()
    try:
        html_url = validate_https_url(raw_html_url, ALLOWED_WEB_HOSTS)
    except UpdateError:
        html_url = RELEASES_PAGE_URL
    published_at = str(item.get("published_at") or "").strip()
    prerelease = bool(item.get("prerelease", False))
    draft = bool(item.get("draft", False))

    assets: list[ReleaseAsset] = []
    raw_assets = item.get("assets") or []
    if isinstance(raw_assets, list):
        for raw_asset in raw_assets:
            if not isinstance(raw_asset, dict):
                continue
            asset_name = str(raw_asset.get("name") or "").strip()
            download_url = str(raw_asset.get("browser_download_url") or "").strip()
            if not asset_name or not download_url:
                continue
            try:
                size = max(0, int(raw_asset.get("size") or 0))
            except (TypeError, ValueError):
                size = 0
            assets.append(
                ReleaseAsset(
                    name=asset_name,
                    download_url=download_url,
                    size=size,
                    content_type=str(raw_asset.get("content_type") or "").strip(),
                    digest=str(raw_asset.get("digest") or "").strip(),
                )
            )

    return ReleaseInfo(
        tag_name=tag_name,
        version=version,
        name=name,
        body=body,
        html_url=html_url,
        published_at=published_at,
        prerelease=prerelease,
        draft=draft,
        assets=assets,
    )


def fetch_releases(
    repo_slug: str = DEFAULT_REPO_SLUG,
    include_prereleases: bool = False,
    timeout: float = REQUEST_TIMEOUT_S,
    opener: Callable[..., Any] | None = None,
) -> list[ReleaseInfo]:
    """Fetch non-draft releases from the GitHub Releases API."""
    slug = validate_repo_slug(repo_slug or DEFAULT_REPO_SLUG)
    url = f"{GITHUB_API_BASE}/repos/{slug}/releases?per_page=20"
    req = Request(
        url,
        headers={
            "Accept": "application/vnd.github+json",
            "User-Agent": USER_AGENT,
            "X-GitHub-Api-Version": "2022-11-28",
        },
    )

    try:
        with _default_open(req, timeout, opener) as resp:
            raw_bytes = resp.read(MAX_API_RESPONSE_BYTES + 1)
    except HTTPError as exc:
        if exc.code == 404:
            raise UpdateError(
                f"Repository '{slug}' was not found or is private (HTTP 404)."
            ) from exc
        if exc.code == 403:
            remaining = exc.headers.get("X-RateLimit-Remaining", "") if exc.headers else ""
            if remaining == "0":
                raise UpdateError(
                    "GitHub API rate limit exceeded. Try again later or open the Releases page."
                ) from exc
            raise UpdateError("GitHub API access denied (HTTP 403).") from exc
        raise UpdateError(f"GitHub API returned HTTP {exc.code}.") from exc
    except (URLError, TimeoutError, OSError) as exc:
        raise UpdateError(f"Network error while checking updates: {exc}") from exc

    if len(raw_bytes) > MAX_API_RESPONSE_BYTES:
        raise UpdateError("GitHub Releases API response exceeded size limit.")

    try:
        payload = json.loads(raw_bytes.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise UpdateError(f"Invalid JSON response from GitHub Releases API: {exc}") from exc

    if not isinstance(payload, list):
        raise UpdateError("Unexpected GitHub Releases API response format.")

    releases: list[ReleaseInfo] = []
    for item in payload:
        if not isinstance(item, dict):
            continue
        rel = _parse_release_item(item)
        if rel.draft:
            continue
        if rel.prerelease and not include_prereleases:
            continue
        releases.append(rel)
    return releases


def _sort_releases_newest_first(releases: list[ReleaseInfo]) -> list[ReleaseInfo]:
    indexed = list(enumerate(releases))

    def _cmp_key(item: tuple[int, ReleaseInfo]) -> tuple[int, str, int]:
        # Not directly sortable via key with pad-comparison; use bubble/cmp_to_key.
        return (0, item[1].version, -item[0])

    from functools import cmp_to_key

    def _compare(a: tuple[int, ReleaseInfo], b: tuple[int, ReleaseInfo]) -> int:
        idx_a, rel_a = a
        idx_b, rel_b = b
        pa = parse_version(rel_a.version)
        pb = parse_version(rel_b.version)
        if pa is not None and pb is not None:
            c = compare_versions(rel_b.version, rel_a.version)
            if c != 0:
                return c
        elif pa is not None:
            return -1
        elif pb is not None:
            return 1
        return -1 if idx_a < idx_b else (1 if idx_a > idx_b else 0)

    _ = _cmp_key
    indexed.sort(key=cmp_to_key(_compare))
    return [rel for _, rel in indexed]


def check_for_updates(
    current_version: str = APP_VERSION,
    repo_slug: str = DEFAULT_REPO_SLUG,
    include_prereleases: bool = False,
    timeout: float = REQUEST_TIMEOUT_S,
    opener: Callable[..., Any] | None = None,
) -> UpdateCheckResult:
    """Check remote GitHub Releases and compare against current_version."""
    slug = validate_repo_slug(repo_slug or DEFAULT_REPO_SLUG)
    releases = fetch_releases(
        repo_slug=slug,
        include_prereleases=include_prereleases,
        timeout=timeout,
        opener=opener,
    )
    if not releases:
        return UpdateCheckResult(
            current_version=current_version,
            latest_release=None,
            available_releases=[],
            update_available=False,
            repo_slug=slug,
            status_message=f"No releases published on {slug} yet.",
        )

    sorted_releases = _sort_releases_newest_first(releases)
    latest = sorted_releases[0]
    update_available = is_newer_version(latest.version, current_version)
    if update_available:
        status_message = f"Update available: v{latest.version} (installed: v{current_version})"
    else:
        status_message = f"You are up to date (v{current_version})"

    return UpdateCheckResult(
        current_version=current_version,
        latest_release=latest,
        available_releases=sorted_releases,
        update_available=update_available,
        repo_slug=slug,
        status_message=status_message,
    )


def download_release_asset(
    asset: ReleaseAsset,
    dest_dir: Path,
    progress_cb: Callable[[int, int], None] | None = None,
    cancel_event: threading.Event | None = None,
    timeout: float = DOWNLOAD_TIMEOUT_S,
    opener: Callable[..., Any] | None = None,
    max_bytes: int = MAX_DOWNLOAD_BYTES,
) -> Path:
    """Download a ReleaseAsset over HTTPS to dest_dir, verifying optional SHA-256 digest."""
    safe_url = validate_https_url(asset.download_url, ALLOWED_DOWNLOAD_HOSTS)

    safe_name = Path(asset.name).name
    if not safe_name or safe_name in {".", ".."}:
        raise UpdateError(f"Invalid asset filename: {asset.name!r}")

    dest_dir.mkdir(parents=True, exist_ok=True)
    final_path = dest_dir / safe_name
    part_path = dest_dir / f"{safe_name}.part"

    req = Request(
        safe_url,
        headers={
            "Accept": "application/octet-stream",
            "User-Agent": USER_AGENT,
        },
    )

    hasher = hashlib.sha256()
    downloaded = 0
    total_bytes = max(0, int(asset.size))

    try:
        with _default_open(req, timeout, opener) as resp:
            if total_bytes == 0 and getattr(resp, "headers", None):
                content_len = resp.headers.get("Content-Length")
                if content_len and str(content_len).isdigit():
                    total_bytes = int(content_len)
            if total_bytes > max_bytes:
                raise UpdateError(
                    f"Asset {safe_name} exceeds maximum allowed download size ({max_bytes} bytes)."
                )

            with open(part_path, "wb") as out_fh:
                while True:
                    if cancel_event is not None and cancel_event.is_set():
                        raise UpdateError("Download cancelled.")
                    chunk = resp.read(65536)
                    if not chunk:
                        break
                    downloaded += len(chunk)
                    if downloaded > max_bytes:
                        raise UpdateError(
                            f"Download of {safe_name} exceeded maximum allowed size ({max_bytes} bytes)."
                        )
                    out_fh.write(chunk)
                    hasher.update(chunk)
                    if progress_cb is not None:
                        progress_cb(downloaded, total_bytes)

        expected_digest = (asset.digest or "").strip()
        if expected_digest.lower().startswith("sha256:"):
            expected_hex = expected_digest.split(":", 1)[1].strip().lower()
            if not _SHA256_HEX_RE.match(expected_hex):
                raise UpdateError(f"Invalid SHA-256 digest format for {safe_name}.")
            actual_hex = hasher.hexdigest().lower()
            if actual_hex != expected_hex:
                raise UpdateError(
                    f"SHA-256 checksum mismatch for {safe_name}: "
                    f"expected {expected_hex}, got {actual_hex}"
                )

        os.replace(part_path, final_path)
        return final_path
    except HTTPError as exc:
        _unlink_quietly(part_path)
        raise UpdateError(f"Download failed with HTTP {exc.code}.") from exc
    except (URLError, TimeoutError, OSError) as exc:
        _unlink_quietly(part_path)
        raise UpdateError(f"Download failed: {exc}") from exc
    except Exception:
        _unlink_quietly(part_path)
        raise


def _unlink_quietly(path: Path) -> None:
    try:
        if path.exists():
            path.unlink()
    except OSError:
        pass


def extract_exe_from_zip(
    zip_path: Path,
    dest_dir: Path,
    max_bytes: int = MAX_DOWNLOAD_BYTES,
) -> Path:
    """Safely extract the main .exe from a release zip into dest_dir without Zip Slip."""
    dest_dir.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(zip_path, "r") as zf:
        exe_members = [
            info
            for info in zf.infolist()
            if not info.is_dir() and Path(info.filename).name.lower().endswith(".exe")
        ]
        if not exe_members:
            raise UpdateError(f"No .exe file found inside archive '{zip_path.name}'.")

        preferred = next(
            (
                info
                for info in exe_members
                if Path(info.filename).name.lower()
                in {"comboarddiff.exe", "com-helper.exe"}
            ),
            exe_members[0],
        )
        if preferred.file_size > max_bytes:
            raise UpdateError(
                f"Archive entry '{preferred.filename}' exceeds maximum allowed size ({max_bytes} bytes)."
            )
        safe_name = Path(preferred.filename).name
        if not safe_name or safe_name in {".", ".."}:
            raise UpdateError(f"Invalid executable entry in archive: {preferred.filename!r}")

        target_path = dest_dir / safe_name
        part_path = dest_dir / f"{safe_name}.part"
        extracted_bytes = 0
        try:
            with zf.open(preferred, "r") as src_fh, open(part_path, "wb") as dst_fh:
                while True:
                    chunk = src_fh.read(65536)
                    if not chunk:
                        break
                    extracted_bytes += len(chunk)
                    if extracted_bytes > max_bytes:
                        raise UpdateError(
                            f"Extracted executable '{safe_name}' exceeded maximum allowed size ({max_bytes} bytes)."
                        )
                    dst_fh.write(chunk)
            os.replace(part_path, target_path)
            return target_path
        except Exception:
            _unlink_quietly(part_path)
            raise


def is_frozen_executable() -> bool:
    """Return True when running as a frozen PyInstaller executable."""
    return bool(getattr(sys, "frozen", False))


def can_write_directory(path: Path) -> bool:
    """Return True if the current process can create and remove a file in path."""
    try:
        path.mkdir(parents=True, exist_ok=True)
        fd, tmp_name = tempfile.mkstemp(dir=str(path), prefix=".write_probe_")
        os.close(fd)
        os.unlink(tmp_name)
        return True
    except OSError:
        return False


def default_updates_dir() -> Path:
    """Return a writable staging directory for downloaded updates."""
    local_app_data = os.environ.get("LOCALAPPDATA")
    if local_app_data:
        return Path(local_app_data) / "COMBoardDiff" / "updates"
    return Path(tempfile.gettempdir()) / "COMBoardDiff-updates"


def build_windows_update_script(
    pid: int,
    source_exe: Path,
    target_exe: Path,
    cleanup_dir: Path | None = None,
) -> str:
    """Build a Windows .bat script that waits for pid, replaces target_exe, and relaunches."""
    if int(pid) <= 0:
        raise UpdateError(f"Invalid process ID for update script: {pid!r}")

    src = _validate_batch_path(source_exe, "source_exe")
    dst = _validate_batch_path(target_exe, "target_exe")
    bak = f"{dst}.bak"

    cleanup_line = ""
    if cleanup_dir is not None:
        resolved_cleanup = cleanup_dir.resolve()
        if resolved_cleanup.parent == resolved_cleanup:
            raise UpdateError("Refusing to clean up a filesystem root directory.")
        cleanup_str = _validate_batch_path(resolved_cleanup, "cleanup_dir")
        cleanup_line = f'rmdir /S /Q "{cleanup_str}" >nul 2>&1\r\n'

    return (
        "@echo off\r\n"
        "setlocal\r\n"
        f'set "PID={int(pid)}"\r\n'
        f'set "SRC={src}"\r\n'
        f'set "DST={dst}"\r\n'
        f'set "BAK={bak}"\r\n'
        "set /a COUNT=0\r\n"
        ":wait_loop\r\n"
        'tasklist /FI "PID eq %PID%" 2>nul | findstr /R /C:" %PID% " >nul\r\n'
        "if not errorlevel 1 (\r\n"
        "    set /a COUNT+=1\r\n"
        "    if %COUNT% GEQ 30 goto do_replace\r\n"
        "    ping -n 2 127.0.0.1 >nul\r\n"
        "    goto wait_loop\r\n"
        ")\r\n"
        ":do_replace\r\n"
        'if exist "%BAK%" del /F /Q "%BAK%" >nul 2>&1\r\n'
        'if exist "%DST%" copy /Y "%DST%" "%BAK%" >nul 2>&1\r\n'
        'copy /Y "%SRC%" "%DST%" >nul 2>&1\r\n'
        "if errorlevel 1 (\r\n"
        '    if exist "%BAK%" copy /Y "%BAK%" "%DST%" >nul 2>&1\r\n'
        "    exit /b 1\r\n"
        ")\r\n"
        'if exist "%BAK%" del /F /Q "%BAK%" >nul 2>&1\r\n'
        'start "" "%DST%"\r\n'
        f"{cleanup_line}"
        'del /F /Q "%~f0" >nul 2>&1\r\n'
    )


def launch_windows_self_update(
    source_exe: Path,
    target_exe: Path | None = None,
    pid: int | None = None,
    cleanup_dir: Path | None = None,
) -> Path:
    """Write and launch the detached Windows self-update batch script."""
    resolved_target = (target_exe or Path(sys.executable)).resolve()
    resolved_source = source_exe.resolve()
    if resolved_source.suffix.lower() != ".exe" or resolved_target.suffix.lower() != ".exe":
        raise UpdateError("Self-update source and target must both be .exe files.")

    resolved_pid = os.getpid() if pid is None else int(pid)
    script_dir = default_updates_dir()
    script_dir.mkdir(parents=True, exist_ok=True)
    bat_path = script_dir / "apply_update.bat"
    script_text = build_windows_update_script(
        pid=resolved_pid,
        source_exe=resolved_source,
        target_exe=resolved_target,
        cleanup_dir=cleanup_dir,
    )
    bat_path.write_text(script_text, encoding="utf-8")

    creationflags = 0
    if sys.platform == "win32":
        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0) | getattr(
            subprocess, "DETACHED_PROCESS", 0
        )

    subprocess.Popen(
        ["cmd.exe", "/c", str(bat_path)],
        creationflags=creationflags,
        close_fds=True,
    )
    return bat_path
