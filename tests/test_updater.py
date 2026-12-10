"""Unit and GUI integration tests for remote release fetching and self-update helpers."""

from __future__ import annotations

import gc
import hashlib
import io
import json
from pathlib import Path
import sys
import threading
import time
import tkinter as tk
from urllib.error import HTTPError, URLError
import zipfile

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from app import BoardDiffApp
from serial_manager import SerialManager
from updater import (
    ALLOWED_WEB_HOSTS,
    APP_VERSION,
    DEFAULT_REPO_SLUG,
    MAX_API_RESPONSE_BYTES,
    RELEASES_PAGE_URL,
    ReleaseAsset,
    ReleaseInfo,
    UpdateCheckResult,
    UpdateError,
    UpdateSettings,
    UpdateSettingsStore,
    _HttpsOnlyRedirectHandler,
    build_windows_update_script,
    check_for_updates,
    compare_versions,
    download_release_asset,
    extract_exe_from_zip,
    fetch_releases,
    is_newer_version,
    parse_version,
    safe_staging_subdir,
    select_preferred_asset,
    validate_https_url,
    validate_repo_slug,
)
from workflow_engine import WorkflowStore


class _FakeHTTPResponse:
    """In-memory context-managed HTTP response for offline opener tests."""

    def __init__(self, data: bytes, headers: dict[str, str] | None = None) -> None:
        self._stream = io.BytesIO(data)
        self.headers = headers or {}

    def read(self, size: int = -1) -> bytes:
        return self._stream.read(size)

    def __enter__(self) -> _FakeHTTPResponse:
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        return None


def _pump_ui(root: tk.Tk, duration_s: float = 0.08) -> None:
    deadline = time.monotonic() + duration_s
    while time.monotonic() < deadline:
        root.update()
        time.sleep(0.01)


# ----------------------------------------------------------------------
# Version parsing and comparison tests
# ----------------------------------------------------------------------


def test_version_parsing_and_comparisons() -> None:
    assert parse_version("v0.2.0") == ((0, 2, 0), ())
    assert parse_version("1.0.0-rc.1+build.5") == ((1, 0, 0), ((1, "rc"), (0, 1)))
    assert parse_version("invalid-tag") is None

    assert compare_versions("v0.2.0", "0.1.0") == 1
    assert compare_versions("1.10.0", "1.2.0") == 1
    assert compare_versions("1.2", "1.2.0") == 0
    assert compare_versions("1.0.0", "1.0.0-rc.1") == 1
    assert compare_versions("1.0.0-rc.2", "1.0.0-rc.1") == 1
    assert compare_versions("1.0.0-beta.1", "1.0.0-alpha.9") == 1

    assert is_newer_version("v0.2.0", "0.1.0") is True
    assert is_newer_version("0.1.0", "0.1.0") is False
    assert is_newer_version("0.0.9", "0.1.0") is False
    assert is_newer_version("unparseable", "0.1.0") is False


# ----------------------------------------------------------------------
# Release fetching and update check tests
# ----------------------------------------------------------------------


def test_check_for_updates_empty_releases() -> None:
    def fake_opener(req, timeout=15.0):
        assert DEFAULT_REPO_SLUG in req.full_url
        return _FakeHTTPResponse(b"[]")

    result = check_for_updates(current_version="0.1.0", opener=fake_opener)
    assert result.repo_slug == DEFAULT_REPO_SLUG
    assert result.latest_release is None
    assert result.available_releases == []
    assert result.update_available is False
    assert "No releases published" in result.status_message


def test_check_for_updates_selects_highest_semver_and_preferred_asset() -> None:
    payload = [
        {
            "tag_name": "v0.1.5",
            "name": "v0.1.5",
            "body": "Patch release",
            "html_url": "https://github.com/max071985/com-helper/releases/tag/v0.1.5",
            "published_at": "2026-12-01T10:00:00Z",
            "prerelease": False,
            "draft": False,
            "assets": [
                {
                    "name": "COMBoardDiff.zip",
                    "browser_download_url": "https://github.com/max071985/com-helper/releases/download/v0.1.5/COMBoardDiff.zip",
                    "size": 5000,
                }
            ],
        },
        {
            "tag_name": "v0.3.0-rc.1",
            "name": "v0.3.0-rc.1",
            "body": "Preview",
            "html_url": "https://github.com/max071985/com-helper/releases/tag/v0.3.0-rc.1",
            "prerelease": True,
            "draft": False,
            "assets": [],
        },
        {
            "tag_name": "v0.9.0",
            "name": "Draft",
            "body": "Draft",
            "html_url": "https://github.com/max071985/com-helper/releases/tag/v0.9.0",
            "prerelease": False,
            "draft": True,
            "assets": [],
        },
        {
            "tag_name": "v0.2.0",
            "name": "Release 0.2.0",
            "body": "Added updater",
            "html_url": "https://github.com/max071985/com-helper/releases/tag/v0.2.0",
            "published_at": "2026-12-10T10:00:00Z",
            "prerelease": False,
            "draft": False,
            "assets": [
                {
                    "name": "COMBoardDiff.zip",
                    "browser_download_url": "https://github.com/max071985/com-helper/releases/download/v0.2.0/COMBoardDiff.zip",
                    "size": 9000,
                },
                {
                    "name": "COMBoardDiff.exe",
                    "browser_download_url": "https://github.com/max071985/com-helper/releases/download/v0.2.0/COMBoardDiff.exe",
                    "size": 8000,
                },
            ],
        },
    ]

    def fake_opener(req, timeout=15.0):
        return _FakeHTTPResponse(json.dumps(payload).encode("utf-8"))

    res_stable = check_for_updates(
        current_version="0.1.0",
        include_prereleases=False,
        opener=fake_opener,
    )
    assert res_stable.update_available is True
    assert res_stable.latest_release is not None
    assert res_stable.latest_release.version == "0.2.0"
    assert len(res_stable.available_releases) == 2
    assert res_stable.latest_release.preferred_asset is not None
    assert res_stable.latest_release.preferred_asset.name == "COMBoardDiff.exe"

    res_pre = check_for_updates(
        current_version="0.1.0",
        include_prereleases=True,
        opener=fake_opener,
    )
    assert res_pre.latest_release is not None
    assert res_pre.latest_release.version == "0.3.0-rc.1"
    assert len(res_pre.available_releases) == 3

    res_up_to_date = check_for_updates(
        current_version="0.2.0",
        include_prereleases=False,
        opener=fake_opener,
    )
    assert res_up_to_date.update_available is False
    assert "up to date" in res_up_to_date.status_message.lower()


def test_fetch_releases_error_mapping() -> None:
    def opener_404(req, timeout=15.0):
        raise HTTPError(req.full_url, 404, "Not Found", {}, None)

    with pytest.raises(UpdateError, match="404"):
        fetch_releases(opener=opener_404)

    def opener_rate_limit(req, timeout=15.0):
        raise HTTPError(
            req.full_url,
            403,
            "Forbidden",
            {"X-RateLimit-Remaining": "0"},
            None,
        )

    with pytest.raises(UpdateError, match="rate limit"):
        fetch_releases(opener=opener_rate_limit)

    def opener_network(req, timeout=15.0):
        raise URLError("DNS lookup failed")

    with pytest.raises(UpdateError, match="Network error"):
        fetch_releases(opener=opener_network)


def test_select_preferred_asset_priority() -> None:
    zip_only = [ReleaseAsset(name="COMBoardDiff.zip", download_url="https://example.com/a.zip")]
    assert select_preferred_asset(zip_only) == zip_only[0]

    other = [ReleaseAsset(name="notes.txt", download_url="https://example.com/notes.txt")]
    assert select_preferred_asset(other) is None


# ----------------------------------------------------------------------
# Download, SHA-256 verification, zip extraction, and script tests
# ----------------------------------------------------------------------


def test_download_release_asset_verifies_sha256_and_progress(tmp_path: Path) -> None:
    content = b"MZ" + b"0123456789" * 1000
    digest = "sha256:" + hashlib.sha256(content).hexdigest()
    asset = ReleaseAsset(
        name="COMBoardDiff.exe",
        download_url="https://github.com/max071985/com-helper/releases/download/v0.2.0/COMBoardDiff.exe",
        size=len(content),
        digest=digest,
    )
    progress_calls: list[tuple[int, int]] = []

    def fake_opener(req, timeout=60.0):
        return _FakeHTTPResponse(content, headers={"Content-Length": str(len(content))})

    out = download_release_asset(
        asset,
        tmp_path,
        progress_cb=lambda d, t: progress_calls.append((d, t)),
        opener=fake_opener,
    )
    assert out == tmp_path / "COMBoardDiff.exe"
    assert out.read_bytes() == content
    assert progress_calls[-1] == (len(content), len(content))


def test_download_release_asset_rejects_bad_checksum_and_non_https(tmp_path: Path) -> None:
    bad_url_asset = ReleaseAsset(
        name="COMBoardDiff.exe",
        download_url="http://example.com/COMBoardDiff.exe",
    )
    with pytest.raises(UpdateError, match="HTTPS"):
        download_release_asset(bad_url_asset, tmp_path)

    bad_hash_asset = ReleaseAsset(
        name="COMBoardDiff.exe",
        download_url="https://github.com/max071985/com-helper/releases/download/v0.2.0/COMBoardDiff.exe",
        digest="sha256:" + ("0" * 64),
    )

    with pytest.raises(UpdateError, match="checksum mismatch"):
        download_release_asset(
            bad_hash_asset,
            tmp_path,
            opener=lambda req, timeout=60.0: _FakeHTTPResponse(b"actual-bytes"),
        )
    assert not (tmp_path / "COMBoardDiff.exe.part").exists()
    assert not (tmp_path / "COMBoardDiff.exe").exists()


def test_download_release_asset_cancellation(tmp_path: Path) -> None:
    cancel_event = threading.Event()
    cancel_event.set()
    asset = ReleaseAsset(
        name="COMBoardDiff.exe",
        download_url="https://github.com/max071985/com-helper/releases/download/v0.2.0/COMBoardDiff.exe",
    )
    with pytest.raises(UpdateError, match="cancelled"):
        download_release_asset(
            asset,
            tmp_path,
            cancel_event=cancel_event,
            opener=lambda req, timeout=60.0: _FakeHTTPResponse(b"hello"),
        )
    assert not (tmp_path / "COMBoardDiff.exe.part").exists()


def test_extract_exe_from_zip_safe_and_handles_missing_exe(tmp_path: Path) -> None:
    zip_path = tmp_path / "bundle.zip"
    with zipfile.ZipFile(zip_path, "w") as zf:
        zf.writestr("../../evil/COMBoardDiff.exe", b"exe-bytes")
        zf.writestr("COMBoardDiff/HOW_TO_USE.txt", b"docs")

    extract_dir = tmp_path / "out"
    extracted = extract_exe_from_zip(zip_path, extract_dir)
    assert extracted == extract_dir / "COMBoardDiff.exe"
    assert extracted.read_bytes() == b"exe-bytes"

    empty_zip = tmp_path / "empty.zip"
    with zipfile.ZipFile(empty_zip, "w") as zf:
        zf.writestr("README.txt", b"no exe here")

    with pytest.raises(UpdateError, match="No .exe"):
        extract_exe_from_zip(empty_zip, extract_dir)


def test_build_windows_update_script_quotes_paths() -> None:
    script = build_windows_update_script(
        pid=4321,
        source_exe=Path(r"C:\Temp\My Updates\COMBoardDiff.exe"),
        target_exe=Path(r"C:\Program Files\COM Board Diff\COMBoardDiff.exe"),
        cleanup_dir=Path(r"C:\Temp\My Updates"),
    )
    assert 'set "PID=4321"' in script
    assert 'set "SRC=C:\\Temp\\My Updates\\COMBoardDiff.exe"' in script
    assert 'set "DST=C:\\Program Files\\COM Board Diff\\COMBoardDiff.exe"' in script
    assert 'start "" "%DST%"' in script
    assert 'rmdir /S /Q "C:\\Temp\\My Updates"' in script


def test_update_settings_store_round_trip(tmp_path: Path) -> None:
    store = UpdateSettingsStore(path=tmp_path / "settings.json")
    defaults = store.load()
    assert defaults.repo_slug == DEFAULT_REPO_SLUG
    assert defaults.include_prereleases is False
    assert defaults.check_on_startup is False

    updated = UpdateSettings(
        repo_slug="max071985/com-helper",
        include_prereleases=True,
        check_on_startup=True,
    )
    store.save(updated)
    reloaded = store.load()
    assert reloaded == updated


# ----------------------------------------------------------------------
# GUI integration tests (offline mocks)
# ----------------------------------------------------------------------


def test_gui_updates_dialog_with_new_release_and_download(tmp_path: Path, monkeypatch) -> None:
    root = tk.Tk()
    root.withdraw()

    calls: list[tuple[str, bool]] = []
    rel = ReleaseInfo(
        tag_name="v0.2.0",
        version="0.2.0",
        name="Release 0.2.0",
        body="New remote update feature.",
        html_url="https://github.com/max071985/com-helper/releases/tag/v0.2.0",
        published_at="2026-12-10T12:00:00Z",
        assets=[
            ReleaseAsset(
                name="COMBoardDiff.exe",
                download_url="https://github.com/max071985/com-helper/releases/download/v0.2.0/COMBoardDiff.exe",
                size=2048,
            )
        ],
    )

    def fake_checker(current_version=APP_VERSION, repo_slug=DEFAULT_REPO_SLUG, include_prereleases=False):
        calls.append((repo_slug, include_prereleases))
        return UpdateCheckResult(
            current_version=current_version,
            latest_release=rel,
            available_releases=[rel],
            update_available=True,
            repo_slug=repo_slug,
            status_message=f"Update available: v0.2.0 (installed: v{current_version})",
        )

    def fake_downloader(asset, dest_dir, progress_cb=None, cancel_event=None):
        if progress_cb is not None:
            progress_cb(1024, 2048)
            progress_cb(2048, 2048)
        dest_dir.mkdir(parents=True, exist_ok=True)
        out = dest_dir / asset.name
        out.write_bytes(b"fake-exe")
        return out

    settings_store = UpdateSettingsStore(path=tmp_path / "settings.json")
    app = BoardDiffApp(
        root,
        serial_manager=SerialManager(),
        workflow_store=WorkflowStore(path=tmp_path / "wf.json"),
        update_settings_store=settings_store,
        update_checker=fake_checker,
        asset_downloader=fake_downloader,
    )
    try:
        assert f"v{APP_VERSION}" in root.title()
        assert app.updates_btn.cget("text") == "Updates"
        assert calls == []  # check_on_startup defaults to False

        dlg = app.open_updates_dialog(auto_fetch=True)
        _pump_ui(root, 0.15)

        assert len(calls) == 1
        assert app.updates_btn.cget("text") == "Update v0.2.0"
        assert "Update available: v0.2.0" in app._upd_status_var.get()
        assert "v0.2.0" in app._upd_release_var.get()
        assert "New remote update feature." in app._upd_notes_text.get("1.0", tk.END)

        # Toggle Check on startup and verify persistence.
        app._upd_startup_var.set(True)
        app.update_settings.check_on_startup = True
        app._save_update_settings()
        assert settings_store.load().check_on_startup is True

        # Trigger download with mocked directory picker and info dialog.
        dl_dir = tmp_path / "downloads"
        monkeypatch.setattr("app.filedialog.askdirectory", lambda **_kw: str(dl_dir))
        info_calls: list[tuple[str, str]] = []
        monkeypatch.setattr(
            "app.messagebox.showinfo",
            lambda title, msg, **_kw: info_calls.append((title, msg)),
        )

        app.download_selected_release()
        _pump_ui(root, 0.15)

        assert (dl_dir / "COMBoardDiff.exe").read_bytes() == b"fake-exe"
        assert info_calls and info_calls[0][0] == "Download Complete"
        assert dlg.winfo_exists()
    finally:
        app.on_close()
        gc.collect()


def test_gui_updates_dialog_handles_empty_releases(tmp_path: Path) -> None:
    root = tk.Tk()
    root.withdraw()

    def empty_checker(current_version=APP_VERSION, repo_slug=DEFAULT_REPO_SLUG, include_prereleases=False):
        return UpdateCheckResult(
            current_version=current_version,
            latest_release=None,
            available_releases=[],
            update_available=False,
            repo_slug=repo_slug,
            status_message=f"No releases published on {repo_slug} yet.",
        )

    app = BoardDiffApp(
        root,
        serial_manager=SerialManager(),
        workflow_store=WorkflowStore(path=tmp_path / "wf.json"),
        update_settings_store=UpdateSettingsStore(path=tmp_path / "settings.json"),
        update_checker=empty_checker,
    )
    try:
        app.open_updates_dialog(auto_fetch=True)
        _pump_ui(root, 0.15)

        assert app.updates_btn.cget("text") == "Updates"
        assert "No releases published" in app._upd_status_var.get()
        assert str(app._upd_download_btn.cget("state")) == tk.DISABLED
        assert str(app._upd_install_btn.cget("state")) == tk.DISABLED
    finally:
        app.on_close()
        gc.collect()


# ----------------------------------------------------------------------
# Security hardening regression tests
# ----------------------------------------------------------------------


def test_validate_repo_slug_and_https_url() -> None:
    assert validate_repo_slug("max071985/com-helper") == "max071985/com-helper"
    for bad_slug in ("", "owner", "../../evil", "owner/repo?x=1", "owner/repo#frag", "a/b/c"):
        with pytest.raises(UpdateError):
            validate_repo_slug(bad_slug)

    assert (
        validate_https_url(
            "https://objects.githubusercontent.com/github-production-release-asset/a.exe"
        )
        == "https://objects.githubusercontent.com/github-production-release-asset/a.exe"
    )
    for bad_url in (
        "http://github.com/max071985/com-helper/releases",
        "file:///C:/Windows/System32/calc.exe",
        "javascript:alert(1)",
        "https://evil.example.com/COMBoardDiff.exe",
        "https://user:pass@github.com/max071985/com-helper",
    ):
        with pytest.raises(UpdateError):
            validate_https_url(bad_url)

    with pytest.raises(UpdateError):
        validate_https_url("https://objects.githubusercontent.com/file", ALLOWED_WEB_HOSTS)


def test_redirect_handler_blocks_downgrade_and_untrusted_host() -> None:
    from urllib.request import Request

    handler = _HttpsOnlyRedirectHandler()
    req = Request("https://github.com/max071985/com-helper/releases/download/v0.1.0/a.exe")

    with pytest.raises(UpdateError, match="non-HTTPS"):
        handler.redirect_request(
            req, None, 302, "Found", {}, "http://github.com/a.exe"
        )
    with pytest.raises(UpdateError, match="untrusted host"):
        handler.redirect_request(
            req, None, 302, "Found", {}, "https://evil.example.com/a.exe"
        )


def test_fetch_releases_enforces_size_limit_and_sanitizes_html_url() -> None:
    oversized = b"[" + (b" " * (MAX_API_RESPONSE_BYTES + 10)) + b"]"
    with pytest.raises(UpdateError, match="size limit"):
        fetch_releases(opener=lambda req, timeout=15.0: _FakeHTTPResponse(oversized))

    malicious_payload = [
        {
            "tag_name": "v0.2.0",
            "name": "Evil URL",
            "body": "Notes",
            "html_url": "file:///C:/Windows/System32/calc.exe",
            "prerelease": False,
            "draft": False,
            "assets": [],
        }
    ]
    releases = fetch_releases(
        opener=lambda req, timeout=15.0: _FakeHTTPResponse(
            json.dumps(malicious_payload).encode("utf-8")
        )
    )
    assert len(releases) == 1
    assert releases[0].html_url == RELEASES_PAGE_URL


def test_download_and_zip_enforce_limits_and_digest_format(tmp_path: Path) -> None:
    untrusted_asset = ReleaseAsset(
        name="COMBoardDiff.exe",
        download_url="https://evil.example.com/COMBoardDiff.exe",
    )
    with pytest.raises(UpdateError, match="untrusted host"):
        download_release_asset(untrusted_asset, tmp_path)

    oversized_asset = ReleaseAsset(
        name="COMBoardDiff.exe",
        download_url="https://github.com/max071985/com-helper/releases/download/v0.2.0/COMBoardDiff.exe",
    )
    with pytest.raises(UpdateError, match="maximum allowed"):
        download_release_asset(
            oversized_asset,
            tmp_path,
            opener=lambda req, timeout=60.0: _FakeHTTPResponse(b"A" * 1024),
            max_bytes=100,
        )
    assert not (tmp_path / "COMBoardDiff.exe.part").exists()

    bad_digest_asset = ReleaseAsset(
        name="COMBoardDiff.exe",
        download_url="https://github.com/max071985/com-helper/releases/download/v0.2.0/COMBoardDiff.exe",
        digest="sha256:not-a-valid-hex-digest",
    )
    with pytest.raises(UpdateError, match="Invalid SHA-256"):
        download_release_asset(
            bad_digest_asset,
            tmp_path,
            opener=lambda req, timeout=60.0: _FakeHTTPResponse(b"hello"),
        )

    zip_path = tmp_path / "bomb.zip"
    with zipfile.ZipFile(zip_path, "w") as zf:
        zf.writestr("COMBoardDiff.exe", b"B" * 1024)
    with pytest.raises(UpdateError, match="maximum allowed size"):
        extract_exe_from_zip(zip_path, tmp_path / "out", max_bytes=100)


def test_staging_subdir_and_batch_script_injection_guards(tmp_path: Path) -> None:
    root = tmp_path.resolve()
    for bad_tag in ("../../Windows", '1.0" & calc & "', "..."):
        staging = safe_staging_subdir(bad_tag, base_dir=root)
        assert staging.is_relative_to(root)
        assert staging.parent == root

    with pytest.raises(UpdateError, match="process ID"):
        build_windows_update_script(
            pid=0,
            source_exe=tmp_path / "new.exe",
            target_exe=tmp_path / "old.exe",
        )

    with pytest.raises(UpdateError, match="Unsafe characters"):
        build_windows_update_script(
            pid=1234,
            source_exe=tmp_path / 'bad"&calc.exe',
            target_exe=tmp_path / "old.exe",
        )

    with pytest.raises(UpdateError, match="root directory"):
        build_windows_update_script(
            pid=1234,
            source_exe=tmp_path / "new.exe",
            target_exe=tmp_path / "old.exe",
            cleanup_dir=Path(tmp_path.anchor),
        )


def test_gui_open_releases_page_rejects_non_github_urls(tmp_path: Path, monkeypatch) -> None:
    root = tk.Tk()
    root.withdraw()
    opened_urls: list[str] = []
    monkeypatch.setattr("app.webbrowser.open", lambda url: opened_urls.append(url) or True)

    app = BoardDiffApp(
        root,
        serial_manager=SerialManager(),
        workflow_store=WorkflowStore(path=tmp_path / "wf.json"),
        update_settings_store=UpdateSettingsStore(path=tmp_path / "settings.json"),
    )
    try:
        app.open_releases_page("file:///C:/Windows/System32/calc.exe")
        app.open_releases_page("https://evil.example.com/phish")
        app.open_releases_page("https://github.com/max071985/com-helper/releases/tag/v0.1.0")
        assert opened_urls == [
            RELEASES_PAGE_URL,
            RELEASES_PAGE_URL,
            "https://github.com/max071985/com-helper/releases/tag/v0.1.0",
        ]
    finally:
        app.on_close()
        gc.collect()
