//! Updater hardening: only the app's own exe is installed, slow downloads are not cut off by a
//! whole-body timeout, and the swap script never leaves a missing or truncated exe behind.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use comboard_core::updater::*;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("comboard_det_upd_{tag}_{}", comboard_core::workflow::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zw = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        zw.start_file(*name, opts).unwrap();
        zw.write_all(data).unwrap();
    }
    zw.finish().unwrap();
}

// ---------------------------------------------------------------- COR-UPD-6

#[test]
fn zip_without_the_app_exe_is_refused_instead_of_installing_another_exe() {
    let dir = temp_dir("zip_other");
    let zip_path = dir.join("tools.zip");
    write_zip(&zip_path, &[("drivers/CH341SER.exe", b"driver"), ("COMBoardDiff-Setup.exe", b"installer"), ("com-helper.exe", b"py")]);
    let out = dir.join("out");
    let e = extract_exe_from_zip(&zip_path, &out, MAX_DOWNLOAD_BYTES).unwrap_err();
    assert!(e.0.contains("No COMBoardDiff.exe"), "{e}");
    assert!(!out.join("CH341SER.exe").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn zip_app_exe_is_matched_by_exact_name_in_any_case() {
    let dir = temp_dir("zip_case");
    let zip_path = dir.join("COMBoardDiff-v9.zip");
    write_zip(&zip_path, &[("a/other.exe", b"other"), ("COMBoardDiff/comboarddiff.EXE", b"app")]);
    let out = dir.join("out");
    let exe = extract_exe_from_zip(&zip_path, &out, MAX_DOWNLOAD_BYTES).unwrap();
    assert_eq!(exe, out.join("comboarddiff.EXE"));
    assert_eq!(std::fs::read(&exe).unwrap(), b"app");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn only_the_app_exe_or_a_zip_is_installable() {
    for ok in ["COMBoardDiff.exe", "comboarddiff.EXE", "COMBoardDiff.zip", "COMBoardDiff-v1.2.zip", "release.ZIP"] {
        assert!(check_installable_asset_name(ok).is_ok(), "{ok}");
    }
    for bad in ["COMBoardDiff-Setup.exe", "CH341SER.exe", "com-helper.exe", "COMBoardDiff.exe.zip.msi", "COMBoardDiff.msi", "COMBoardDiff"] {
        assert!(check_installable_asset_name(bad).is_err(), "{bad}");
    }
}

// ---------------------------------------------------------------- COR-UPD-5

struct Recorder {
    seen: Mutex<Vec<Duration>>,
    body: Vec<u8>,
}

impl HttpGet for Recorder {
    fn get(&self, _url: &str, _headers: &[(&str, String)], timeout: Duration) -> Result<HttpResponse, String> {
        self.seen.lock().unwrap().push(timeout);
        Ok(HttpResponse { status: 200, headers: vec![], body: Box::new(Cursor::new(self.body.clone())) })
    }
}

#[test]
fn downloads_get_a_long_total_budget_and_api_calls_keep_the_short_one() {
    // A ~6 MB exe over an 80 KB/s link takes ~75 s: the total budget must not be what limits it.
    assert!(DOWNLOAD_TIMEOUT >= Duration::from_secs(30 * 60), "{DOWNLOAD_TIMEOUT:?}");
    assert!(IDLE_TIMEOUT < DOWNLOAD_TIMEOUT && CONNECT_TIMEOUT < DOWNLOAD_TIMEOUT);

    let dir = temp_dir("timeouts");
    let fake = Recorder { seen: Mutex::new(vec![]), body: b"payload".to_vec() };
    let asset = ReleaseAsset {
        name: "COMBoardDiff.exe".into(),
        download_url: "https://github.com/o/r/releases/download/v1/COMBoardDiff.exe".into(),
        size: 0,
        content_type: String::new(),
        digest: String::new(),
    };
    download_release_asset(&fake, &asset, &dir, &mut |_, _| {}, &AtomicBool::new(false), MAX_DOWNLOAD_BYTES).unwrap();
    assert_eq!(*fake.seen.lock().unwrap(), vec![DOWNLOAD_TIMEOUT]);

    let api = Recorder { seen: Mutex::new(vec![]), body: b"[]".to_vec() };
    check_for_updates(&api, "0.1.0", "o/r", false).unwrap();
    assert_eq!(*api.seen.lock().unwrap(), vec![REQUEST_TIMEOUT]);
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------- COR-UPD-4 / SEC-UPD-3 (script text)

fn script(pid: i64, cleanup: Option<&Path>) -> String {
    build_windows_update_script(pid, Path::new("C:/app/rel_x/COMBoardDiff.exe"), Path::new("C:/app/COMBoardDiff.exe"), cleanup).unwrap()
}

#[test]
fn script_calls_system_tools_by_full_path() {
    let text = script(42, Some(Path::new("C:/app/rel_x")));
    assert!(text.contains("set \"SYS=%SystemRoot%\\System32\"\r\n"));
    for tool in ["tasklist.exe", "findstr.exe", "PING.EXE", "fc.exe"] {
        assert!(text.contains(&format!("\"%SYS%\\{tool}\"")), "{tool}");
    }
    for line in text.lines().map(str::trim_start) {
        for bare in ["tasklist ", "findstr ", "ping ", "fc ", "timeout "] {
            assert!(!line.to_ascii_lowercase().starts_with(bare), "bare tool call: {line}");
        }
    }
    // The relaunched app starts in its own folder, not in the script's System32 working directory.
    assert!(text.contains("start \"\" /D \"%DIR%\" \"%DST%\"\r\n"));
    assert!(text.contains("set \"DIR=C:\\app\"\r\n"));
}

#[test]
fn script_never_swaps_while_the_app_runs_and_keeps_the_backup() {
    let text = script(42, Some(Path::new("C:/app/rel_x")));
    assert!(text.contains("if %COUNT% GEQ 30 goto done\r\n"), "timeout must give up, not force the swap");
    assert!(!text.contains("do_replace"));
    // The backup is a move whose failure abandons the swap; it is never deleted after a successful swap.
    assert!(text.contains("    move /Y \"%DST%\" \"%BAK%\" >nul 2>&1\r\n    if errorlevel 1 goto relaunch\r\n"));
    let after_copy = &text[text.find("copy /Y \"%SRC%\" \"%DST%\"").unwrap()..];
    assert!(!after_copy.contains("del /F /Q \"%BAK%\""));
    // Cleanup and self-delete sit after `:done`, which every path reaches.
    let done = &text[text.find(":done\r\n").unwrap()..];
    assert!(done.contains("rmdir /S /Q \"C:\\app\\rel_x\""));
    assert!(done.contains("del /F /Q \"%~f0\""));
    assert!(!text.contains("exit /b"));
}

#[test]
fn backup_lives_next_to_the_exe_and_is_removed_on_the_next_start() {
    let dir = temp_dir("bak");
    let exe = dir.join("COMBoardDiff.exe");
    assert_eq!(update_backup_path(&exe), dir.join("COMBoardDiff.exe.bak"));
    remove_update_backup(&exe).unwrap();
    std::fs::write(dir.join("COMBoardDiff.exe.bak"), b"old").unwrap();
    remove_update_backup(&exe).unwrap();
    assert!(!dir.join("COMBoardDiff.exe.bak").exists());
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------- COR-UPD-4 (the script, run for real)

#[cfg(windows)]
mod run_script {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::process::CommandExt;

    struct Case {
        dir: PathBuf,
        src: PathBuf,
        dst: PathBuf,
        stage: PathBuf,
    }

    impl Case {
        fn new(tag: &str) -> Self {
            let dir = temp_dir(tag);
            let stage = dir.join("rel_x");
            std::fs::create_dir_all(&stage).unwrap();
            let (src, dst) = (stage.join("COMBoardDiff.exe"), dir.join("COMBoardDiff.exe"));
            std::fs::write(&src, b"new version").unwrap();
            std::fs::write(&dst, b"old version").unwrap();
            Self { dir, src, dst, stage }
        }

        fn bak(&self) -> PathBuf {
            update_backup_path(&self.dst)
        }

        fn started(&self) -> bool {
            self.dir.join("started.flag").exists()
        }

        /// Run the generated script to completion. `start` is replaced by a marker file so nothing
        /// is launched, and `wait_rounds` shortens the wait for a process that is still alive.
        fn run(&self, pid: u32, wait_rounds: u32) {
            let text = build_windows_update_script(i64::from(pid), &self.src, &self.dst, Some(&self.stage)).unwrap();
            let start = "start \"\" /D \"%DIR%\" \"%DST%\"\r\n";
            assert!(text.contains(start));
            let text = text
                .replace(start, "echo started>\"%DIR%\\started.flag\"\r\n")
                .replace("GEQ 30", &format!("GEQ {wait_rounds}"));
            let bat = self.dir.join("apply_update_test.bat");
            std::fs::write(&bat, text).unwrap();
            let sys = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap().join("System32");
            std::process::Command::new(sys.join("cmd.exe"))
                .arg("/d")
                .arg("/c")
                .arg(&bat)
                .current_dir(&sys)
                .creation_flags(0x0800_0000)
                .status()
                .unwrap();
            assert!(!bat.exists(), "the script deletes itself on every path");
            assert!(!self.stage.exists(), "the staging folder is removed on every path");
        }
    }

    impl Drop for Case {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// The PID of a process that has already exited.
    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("cmd.exe").args(["/d", "/c", "exit"]).creation_flags(0x0800_0000).spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    #[test]
    fn successful_swap_installs_the_new_exe_keeps_the_backup_and_relaunches() {
        let c = Case::new("swap_ok");
        c.run(dead_pid(), 30);
        assert_eq!(std::fs::read(&c.dst).unwrap(), b"new version");
        assert_eq!(std::fs::read(c.bak()).unwrap(), b"old version");
        assert!(c.started());
    }

    #[test]
    fn failed_backup_keeps_the_old_exe_and_relaunches_it() {
        let c = Case::new("swap_nobak");
        // Hold the installed exe open without delete sharing: it can be neither moved nor replaced.
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0x1).open(&c.dst).unwrap();
        c.run(dead_pid(), 30);
        drop(lock);
        assert_eq!(std::fs::read(&c.dst).unwrap(), b"old version");
        assert!(!c.bak().exists());
        assert!(c.started(), "the untouched old exe is started again");
    }

    #[test]
    fn failed_copy_restores_the_backup_and_relaunches_the_old_exe() {
        let c = Case::new("swap_nocopy");
        // A vanished source makes the copy fail after the backup was taken.
        std::fs::remove_file(&c.src).unwrap();
        c.run(dead_pid(), 30);
        assert_eq!(std::fs::read(&c.dst).unwrap(), b"old version");
        assert!(!c.bak().exists());
        assert!(c.started());
    }

    #[test]
    fn app_still_running_after_the_wait_means_no_swap_and_no_second_instance() {
        let c = Case::new("swap_alive");
        c.run(std::process::id(), 1);
        assert_eq!(std::fs::read(&c.dst).unwrap(), b"old version");
        assert!(!c.bak().exists());
        assert!(!c.started());
    }
}

// ---------------------------------------------------------------- DET-DIFF-LOCK-1

/// The `diff` / `diff_report` commands copy the logs out of the session (`snapshot().logs`) and diff
/// them after releasing the lock; the result must be exactly what `Session::diff` / `diff_report` give.
/// The export uses `format_normalized_diff` (COR-DIFF-EXPORT), so its body agrees with the verdict.
#[test]
fn diffing_snapshot_logs_off_the_lock_matches_the_session_diff() {
    use comboard_core::diff::{DiffOptions, GOOD_LABEL, TEST_LABEL, compute_side_by_side_diff, format_normalized_diff};
    use comboard_core::dto::DiffView;
    use comboard_core::session::{Session, Slot};
    use comboard_core::workflow::store::WorkflowStore;

    let dir = temp_dir("diff");
    let mut s = Session::new(Box::new(comboard_core::demo::DemoPorts), WorkflowStore::new(dir.join("workflows.json")), true);
    s.set_log(Slot::Good, "boot\nversion 1.0\r\nOK\n\n12:00:01 ready\n").unwrap();
    s.set_log(Slot::Test, "boot\nversion 1.1\r\nok\n12:00:09 ready\nextra\n").unwrap();
    for options in [
        DiffOptions::default(),
        DiffOptions { ignore_case: true, ignore_timestamps: true, ignore_blank_lines: true, diffs_only: true, context_lines: 0, ..DiffOptions::default() },
    ] {
        let logs = s.snapshot().logs;
        let off_lock = DiffView::from_result(&compute_side_by_side_diff(&logs.good, &logs.test, &options));
        assert_eq!(serde_json::to_value(&off_lock).unwrap(), serde_json::to_value(s.diff(&options)).unwrap());
        assert_eq!(format_normalized_diff(&logs.good, &logs.test, &options, GOOD_LABEL, TEST_LABEL), s.diff_report(&options));
    }
    let _ = std::fs::remove_dir_all(dir);
}
