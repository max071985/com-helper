//! Storage and updater I/O: files on disk, redirects, digests and archives.

use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use comboard_core::updater::*;
use comboard_core::workflow::store::WorkflowStore;
use comboard_core::workflow::*;
use serde_json::json;
use sha2::{Digest, Sha256};

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("comboard-test-{name}-{}", new_id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn corrupt_workflows_file_is_backed_up_and_reset() {
    let dir = temp_dir("corrupt");
    let path = dir.join("workflows.json");
    std::fs::write(&path, "{ not json").unwrap();
    let store = WorkflowStore::new(path.clone());
    assert!(store.load_all().unwrap().is_empty());
    assert!(!path.exists());
    let backups: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("workflows.json.corrupt-"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(std::fs::read_to_string(dir.join(&backups[0])).unwrap(), "{ not json");
    let warning = store.take_warning().expect("warning");
    assert!(warning.contains(&backups[0]));
    assert!(store.take_warning().is_none(), "the warning is one-time");
    // The store is usable afterwards.
    let mut wf = Workflow::new("w1", "After", vec![WorkflowStep::command("a")]);
    assert_eq!(store.upsert(&mut wf).unwrap().len(), 1);
}

#[test]
fn store_round_trips_and_imports_both_formats() {
    let dir = temp_dir("store");
    let store = WorkflowStore::new(dir.join("sub").join("workflows.json"));
    assert!(store.load_all().unwrap().is_empty());
    let mut wf = Workflow::new("w1", "Boot check", parse_script("ver\n@until \"> \"\n").unwrap());
    wf.script_text = "ver\n@until \"> \"\n".into();
    store.upsert(&mut wf).unwrap();
    let mut other = Workflow::new("w2", "Other", vec![WorkflowStep::command("a")]);
    let all = store.upsert(&mut other).unwrap();
    assert_eq!(all.len(), 2);
    wf.name = "Renamed".into();
    store.upsert(&mut wf).unwrap();
    let loaded = store.load_all().unwrap();
    assert_eq!(loaded.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), ["Renamed", "Other"]);
    assert_eq!(loaded[0], wf);
    let text = std::fs::read_to_string(&store.path).unwrap();
    assert_eq!(text, WorkflowStore::store_text(&loaded));
    assert!(std::fs::read_dir(store.path.parent().unwrap()).unwrap().all(|e| !e.unwrap().path().to_string_lossy().ends_with(".tmp")));
    assert_eq!(store.delete("w2").unwrap().len(), 1);

    let exported = dir.join("out").join("wf.json");
    WorkflowStore::export_workflow(&wf, &exported).unwrap();
    assert_eq!(WorkflowStore::import_workflow(&exported).unwrap(), wf);
    let bare = dir.join("bare.json");
    std::fs::write(&bare, "\u{feff}{\"name\": \"Bare\", \"steps\": [{\"command\": \"x\"}]}").unwrap();
    assert_eq!(WorkflowStore::import_workflow(&bare).unwrap().name, "Bare");
    let bad = dir.join("bad.json");
    std::fs::write(&bad, "[1, 2]").unwrap();
    assert!(WorkflowStore::import_workflow(&bad).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

type Route = (String, u16, Vec<(String, String)>, Vec<u8>);

/// Serves canned responses per URL and records what was requested.
struct Fake {
    routes: Vec<Route>,
    seen: Mutex<Vec<String>>,
}

impl HttpGet for Fake {
    fn get(&self, url: &str, _h: &[(&str, String)], _t: Duration) -> Result<HttpResponse, String> {
        self.seen.lock().unwrap().push(url.to_string());
        let (_, status, headers, body) = self.routes.iter().find(|r| r.0 == url).ok_or_else(|| format!("no route {url}"))?;
        Ok(HttpResponse { status: *status, headers: headers.clone(), body: Box::new(Cursor::new(body.clone())) })
    }
}

fn redirect(from: &str, to: &str) -> (String, u16, Vec<(String, String)>, Vec<u8>) {
    (from.into(), 302, vec![("location".into(), to.into())], vec![])
}

fn ok(url: &str, body: &[u8]) -> (String, u16, Vec<(String, String)>, Vec<u8>) {
    (url.into(), 200, vec![], body.to_vec())
}

fn asset(url: &str, digest: &str) -> ReleaseAsset {
    ReleaseAsset { name: "COMBoardDiff.exe".into(), download_url: url.into(), size: 0, content_type: String::new(), digest: digest.into() }
}

#[test]
fn downloads_follow_only_trusted_redirects_and_check_digests() {
    let dir = temp_dir("dl");
    let body = b"MZ fake exe".to_vec();
    let sha: String = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
    let start = "https://github.com/o/r/releases/download/v1/COMBoardDiff.exe";
    let cdn = "https://release-assets.githubusercontent.com/x/y";
    let fake = Fake { routes: vec![redirect(start, cdn), ok(cdn, &body)], seen: Mutex::new(vec![]) };
    let mut last = (0, 0);
    let path = download_release_asset(&fake, &asset(start, &format!("sha256:{sha}")), &dir, &mut |d, t| last = (d, t), &AtomicBool::new(false), MAX_DOWNLOAD_BYTES).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), body);
    assert_eq!(last.0, body.len() as u64);

    let bad = download_release_asset(&fake, &asset(start, &format!("sha256:{}", "0".repeat(64))), &dir, &mut |_, _| {}, &AtomicBool::new(false), MAX_DOWNLOAD_BYTES);
    assert!(bad.unwrap_err().0.starts_with("SHA-256 checksum mismatch for COMBoardDiff.exe"));
    assert!(!dir.join("COMBoardDiff.exe.part").exists());

    let evil = Fake { routes: vec![redirect(start, "https://evil.example/payload")], seen: Mutex::new(vec![]) };
    let refused = download_release_asset(&evil, &asset(start, ""), &dir, &mut |_, _| {}, &AtomicBool::new(false), MAX_DOWNLOAD_BYTES);
    assert!(refused.unwrap_err().0.starts_with("Refusing untrusted host 'evil.example'"));
    assert_eq!(evil.seen.lock().unwrap().len(), 1, "the untrusted hop must never be requested");

    let http = Fake { routes: vec![redirect(start, "http://github.com/plain")], seen: Mutex::new(vec![]) };
    assert!(download_release_asset(&http, &asset(start, ""), &dir, &mut |_, _| {}, &AtomicBool::new(false), MAX_DOWNLOAD_BYTES).unwrap_err().0.starts_with("Refusing non-HTTPS URL"));

    let small = download_release_asset(&fake, &asset(start, ""), &dir, &mut |_, _| {}, &AtomicBool::new(false), 4);
    assert!(small.unwrap_err().0.contains("exceeded maximum allowed size (4 bytes)"));
    let cancelled = download_release_asset(&fake, &asset(start, ""), &dir, &mut |_, _| {}, &AtomicBool::new(true), MAX_DOWNLOAD_BYTES);
    assert_eq!(cancelled.unwrap_err().0, "Download cancelled.");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn api_errors_are_explained() {
    let url = "https://api.github.com/repos/o/r/releases?per_page=20";
    let cases = [
        (404, vec![], "Repository 'o/r' was not found or is private (HTTP 404)."),
        (403, vec![("x-ratelimit-remaining".to_string(), "0".to_string())], "GitHub API rate limit exceeded. Try again later or open the Releases page."),
        (403, vec![], "GitHub API access denied (HTTP 403)."),
        (500, vec![], "GitHub API returned HTTP 500."),
    ];
    for (status, headers, msg) in cases {
        let fake = Fake { routes: vec![(url.into(), status, headers, vec![])], seen: Mutex::new(vec![]) };
        assert_eq!(check_for_updates(&fake, "0.1.0", "o/r", false).unwrap_err().0, msg);
    }
    let fake = Fake { routes: vec![ok(url, b"{\"not\": \"a list\"}")], seen: Mutex::new(vec![]) };
    assert_eq!(check_for_updates(&fake, "0.1.0", "o/r", false).unwrap_err().0, "Unexpected GitHub Releases API response format.");
}

#[test]
fn zip_extraction_takes_only_the_app_exe_by_file_name() {
    let dir = temp_dir("zip");
    let zip_path = dir.join("COMBoardDiff.zip");
    {
        let mut zw = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("../../evil/other.exe", opts).unwrap();
        zw.write_all(b"other").unwrap();
        zw.start_file("COMBoardDiff/../../COMBoardDiff.exe", opts).unwrap();
        zw.write_all(b"app").unwrap();
        zw.finish().unwrap();
    }
    let out = dir.join("x");
    let exe = extract_exe_from_zip(&zip_path, &out, MAX_DOWNLOAD_BYTES).unwrap();
    assert_eq!(exe, out.join("COMBoardDiff.exe"));
    assert_eq!(std::fs::read(&exe).unwrap(), b"app");
    assert!(!dir.join("evil").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn settings_keep_the_python_layout_and_the_ui_section() {
    let dir = temp_dir("settings");
    let store = SettingsStore { path: dir.join("settings.json") };
    assert_eq!(store.load(), UpdateSettings::default());
    store.save_ui(json!({"theme": "dark"})).unwrap();
    let s = UpdateSettings { repo_slug: "a/b".into(), include_prereleases: true, check_on_startup: true, auto_install: false };
    store.save(&s).unwrap();
    assert_eq!(store.load(), s);
    let s_auto = UpdateSettings { auto_install: true, ..s.clone() };
    store.save(&s_auto).unwrap();
    assert_eq!(store.load(), s_auto);
    store.save(&s).unwrap();
    assert_eq!(store.load_ui(), json!({"theme": "dark"}));
    let text = std::fs::read_to_string(&store.path).unwrap();
    assert!(text.starts_with("{\n  \"schema_version\": 1,\n  \"updates\": {\n    \"repo_slug\": \"a/b\""), "{text}");
    // A flat legacy file is still understood.
    std::fs::write(&store.path, r#"{"repo_slug": "c/d"}"#).unwrap();
    assert_eq!(store.load().repo_slug, "c/d");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn release_download_urls_must_belong_to_the_configured_repo() {
    let slug = "Owner/Repo";
    for ok in [
        "https://github.com/owner/repo/releases/download/v1.0.0/App.exe",
        "https://github.com/OWNER/REPO/releases/download/v1/a.zip",
        "https://api.github.com/repos/owner/repo/releases/assets/12345",
    ] {
        assert!(validate_release_download_url(ok, slug).is_ok(), "{ok}");
    }
    for bad in [
        "https://github.com/evil/repo/releases/download/v1/a.exe",
        "https://github.com/owner/repo/archive/main.zip",
        "https://github.com/owner/repo/releases/download/",
        "https://github.com/owner/repo/releases/download/../../../evil/x/a.exe",
        "https://api.github.com/repos/evil/repo/releases/assets/1",
        "https://objects.githubusercontent.com/owner/repo/releases/download/v1/a.exe",
        "http://github.com/owner/repo/releases/download/v1/a.exe",
        "https://github.com/owner/repo/releases/download/v1/%2e%2e/a.exe",
        "https://github.com/owner/repo/releases/download/v1/a%2f..%5cb.exe",
        r"https://github.com/owner/repo/releases/download/v1\a.exe",
    ] {
        assert!(validate_release_download_url(bad, slug).is_err(), "{bad}");
    }
    assert!(validate_release_download_url("HTTPS://github.com:443/owner/repo/releases/download/v1/App.exe", slug).is_ok());
}

#[test]
fn url_and_filename_hardening_blocks_bypass_vectors() {
    assert!(validate_https_url("https://github.com:443/p", HostSet::Web).is_ok());
    assert!(validate_https_url("HTTPS://GitHub.com./x", HostSet::Web).is_ok());
    for bad_url in [
        r"https://evil.com\.githubusercontent.com/x",
        "https://a..githubusercontent.com/x",
        "https://-a.githubusercontent.com/x",
        "https://github.com:8443/x",
        "https://github.com/a b",
        "https://github.com/a\r\nb",
    ] {
        assert!(validate_https_url(bad_url, HostSet::Download).is_err(), "{bad_url}");
    }

    let dir = temp_dir("hardening");
    let fake = Fake { routes: vec![], seen: Mutex::new(vec![]) };
    for bad_name in ["CON.exe", "nul.zip", "C:evil.exe", "app.exe:stream", ".exe", "bad..exe "] {
        let a = ReleaseAsset {
            name: bad_name.into(),
            download_url: "https://github.com/o/r/releases/download/v1/App.exe".into(),
            size: 0,
            content_type: String::new(),
            digest: String::new(),
        };
        assert!(
            download_release_asset(&fake, &a, &dir, &mut |_, _| {}, &AtomicBool::new(false), MAX_DOWNLOAD_BYTES).is_err(),
            "{bad_name}"
        );
    }

    let zip_path = dir.join("bad_entry.zip");
    {
        let mut zw = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("CON.exe", opts).unwrap();
        zw.write_all(b"x").unwrap();
        zw.finish().unwrap();
    }
    assert!(extract_exe_from_zip(&zip_path, &dir, MAX_DOWNLOAD_BYTES).is_err());

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn read_json_rejects_oversized_files() {
    let dir = temp_dir("bigjson");
    let path = dir.join("huge.json");
    let f = std::fs::File::create(&path).unwrap();
    f.set_len(comboard_core::workflow::store::MAX_JSON_FILE_BYTES + 1).unwrap();
    let err = WorkflowStore::import_workflow(&path).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::FileTooLarge);
    let _ = std::fs::remove_dir_all(dir);
}
