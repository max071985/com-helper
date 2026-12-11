//! Updater validation, version logic and release parsing must match the Python goldens.

mod common;

use std::io::Cursor;
use std::path::Path;
use std::time::Duration;

use comboard_core::updater::*;
use common::{golden, s};
use serde_json::{Value, json};

fn or_error<T: Into<Value>>(r: Result<T, UpdateError>) -> Value {
    match r {
        Ok(v) => v.into(),
        Err(e) => json!({"error": e.0}),
    }
}

#[test]
fn versions_match_python() {
    let g = golden("updater");
    for case in g["parse"].as_array().unwrap() {
        let got = parse_version(s(&case[0])).map(|(core, pre)| {
            let pre: Vec<Value> = pre
                .into_iter()
                .map(|t| match t {
                    PreToken::Num(n) => json!([0, n]),
                    PreToken::Text(t) => json!([1, t]),
                })
                .collect();
            json!([core, pre])
        });
        assert_eq!(json!(got), case[1], "parse {}", case[0]);
    }
    for case in g["compare"].as_array().unwrap() {
        assert_eq!(json!(compare_versions(s(&case[0]), s(&case[1]))), case[2], "compare {case}");
    }
    for case in g["newer"].as_array().unwrap() {
        assert_eq!(json!(is_newer_version(s(&case[0]), s(&case[1]))), case[2], "newer {case}");
    }
}

/// The Python goldens plus the two deliberate improvements made in the Rust port:
/// `chcp 65001` so non-ASCII paths survive (the script is written as UTF-8), and relaunching the
/// old exe after a failed replace is rolled back, so the user is not left without the app.
fn intended_script_edits(golden: &Value) -> Value {
    let Some(text) = golden.as_str() else { return golden.clone() };
    let text = text.replacen("@echo off\r\n", "@echo off\r\nchcp 65001 >nul\r\n", 1).replacen(
        "copy /Y \"%BAK%\" \"%DST%\" >nul 2>&1\r\n    exit /b 1",
        "copy /Y \"%BAK%\" \"%DST%\" >nul 2>&1\r\n    if exist \"%DST%\" start \"\" \"%DST%\"\r\n    exit /b 1",
        1,
    );
    Value::String(text)
}

#[test]
fn validation_matches_python() {
    let g = golden("updater");
    for case in g["slugs"].as_array().unwrap() {
        assert_eq!(or_error(validate_repo_slug(s(&case[0]))), case[1], "slug {}", case[0]);
    }
    for case in g["urls"].as_array().unwrap() {
        let set = if case[1] == "web" { HostSet::Web } else { HostSet::Download };
        assert_eq!(or_error(validate_https_url(s(&case[0]), set)), case[2], "url {case}");
    }
    for case in g["staging"].as_array().unwrap() {
        let got = safe_staging_subdir(s(&case[0]), Some(Path::new("C:/stage/base"))).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(or_error(got), case[1], "staging {}", case[0]);
    }
    for case in g["scripts"].as_array().unwrap() {
        let cleanup = case[3].as_str().map(Path::new);
        let got = build_windows_update_script(case[0].as_i64().unwrap(), Path::new(s(&case[1])), Path::new(s(&case[2])), cleanup);
        assert_eq!(or_error(got), intended_script_edits(&case[4]), "script {case}");
    }
    for case in g["settings"].as_array().unwrap() {
        assert_eq!(UpdateSettings::from_value(&case[0]).to_value(), case[1], "settings {}", case[0]);
    }
    assert_eq!(g["constants"]["default_slug"], DEFAULT_REPO_SLUG);
    assert_eq!(g["constants"]["releases_page"], RELEASES_PAGE_URL);
}

fn release_value(r: &ReleaseInfo) -> Value {
    json!({"tag_name": r.tag_name, "version": r.version, "name": r.name, "body": r.body, "html_url": r.html_url,
           "published_at": r.published_at, "prerelease": r.prerelease, "draft": r.draft,
           "assets": r.assets.iter().map(|a| json!([a.name, a.download_url, a.size, a.content_type, a.digest])).collect::<Vec<_>>()})
}

struct Stub(Vec<u8>);

impl HttpGet for Stub {
    fn get(&self, _url: &str, _headers: &[(&str, String)], _timeout: Duration) -> Result<HttpResponse, String> {
        Ok(HttpResponse { status: 200, headers: vec![], body: Box::new(Cursor::new(self.0.clone())) })
    }
}

#[test]
fn releases_match_python() {
    let g = golden("updater");
    for case in g["preferred"].as_array().unwrap() {
        let assets: Vec<ReleaseAsset> = case[0]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| ReleaseAsset {
                name: s(&a[0]).into(),
                download_url: format!("https://github.com/{}", s(&a[0])),
                size: a[1].as_u64().unwrap(),
                content_type: String::new(),
                digest: String::new(),
            })
            .collect();
        assert_eq!(json!(select_preferred_asset(&assets).map(|a| a.name.clone())), case[1], "preferred {}", case[0]);
    }
    let mut items = Vec::new();
    for case in g["parsed_items"].as_array().unwrap() {
        assert_eq!(release_value(&parse_release_item(&case[0])), case[1], "item {}", case[0]);
        items.push(case[0].clone());
    }
    let releases: Vec<ReleaseInfo> = items.iter().filter(|i| !comboard_core::pyjson::get_bool(i, "draft", false)).map(parse_release_item).collect();
    let order: Vec<String> = sort_releases_newest_first(releases).into_iter().map(|r| r.tag_name).collect();
    assert_eq!(json!(order), g["sort_order"]);
    let payload = serde_json::to_vec(&items).unwrap();
    for case in g["checks"].as_array().unwrap() {
        let body = if case["releases"].as_array().unwrap().is_empty() { b"[]".to_vec() } else { payload.clone() };
        let res = check_for_updates(&Stub(body), s(&case["current"]), "o/r", case["include_pre"].as_bool().unwrap()).unwrap();
        let got = json!({"current": case["current"], "include_pre": case["include_pre"], "status": res.status_message,
                         "update_available": res.update_available,
                         "latest": res.latest_release.as_ref().map(|r| r.tag_name.clone()),
                         "releases": res.available_releases.iter().map(|r| r.tag_name.clone()).collect::<Vec<_>>()});
        assert_eq!(got, *case);
    }
}
