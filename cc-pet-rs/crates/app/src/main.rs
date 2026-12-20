mod sessions;

use cc_pet_cleaner::CleanerManager;
use cc_pet_live::{LiveState, PreheatManager};
use cc_pet_server::{
    build_router, file_to_data_url, find_repo_root, load_pet_config, refresh_all_data_with_agy_cli,
    sync_agy_quota_if_stale, PlatformHooks, AGY_QUOTA_SYNC_INTERVAL_MS, Rect, ServerState, PANEL_HEIGHT, PANEL_WIDTH,
};
use cc_pet_sources::{default_db_path, home_dir, SourcesState};
use notify::{EventKind, RecursiveMode, Watcher};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::broadcast;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RUN_REG_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_REG_NAME: &str = "CCPet";

/// Job object with KILL_ON_JOB_CLOSE. The handle is never closed explicitly: when
/// cc-pet.exe exits for any reason (including taskkill /F or a crash) the OS closes
/// it and terminates every process assigned to it, so the pet window and
/// panel-host never outlive us as orphans.
fn child_kill_job() -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    static JOB: OnceLock<Option<usize>> = OnceLock::new();
    let raw = *JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(None, windows::core::PCWSTR::null()).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .ok()?;
        Some(job.0 as usize)
    });
    raw.map(|h| HANDLE(h as *mut std::ffi::c_void))
}

fn tie_child_to_parent(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::AssignProcessToJobObject;
    if let Some(job) = child_kill_job() {
        let proc = HANDLE(child.as_raw_handle());
        if let Err(err) = unsafe { AssignProcessToJobObject(job, proc) } {
            eprintln!("AssignProcessToJobObject failed: {err}");
        }
    }
}

fn apply_rounded_corners_to_pid(target_pid: u32) {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    struct WinRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
            l_param: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
        fn GetWindowRect(hwnd: isize, lp_rect: *mut WinRect) -> i32;
        fn SetWindowRgn(hwnd: isize, hrgn: isize, redraw: i32) -> i32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateRoundRectRgn(x1: i32, y1: i32, x2: i32, y2: i32, w: i32, h: i32) -> isize;
    }

    unsafe extern "system" fn enum_cb(hwnd: isize, lparam: isize) -> i32 {
        let want_pid = lparam as u32;
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == want_pid {
            let mut rc = WinRect::default();
            if GetWindowRect(hwnd, &mut rc) != 0 {
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                if w >= 300 && h >= 200 {
                    // DWMWA_WINDOW_CORNER_PREFERENCE = 33, DWMWCP_ROUND = 2 (Windows 11 smooth anti-aliased corners)
                    let pref: u32 = 2;
                    let hr = DwmSetWindowAttribute(
                        hwnd,
                        33,
                        &pref as *const u32 as *const c_void,
                        std::mem::size_of::<u32>() as u32,
                    );
                    if hr != 0 {
                        // Fallback for Windows 10: clip window corners with a rounded region
                        let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, 16, 16);
                        if rgn != 0 {
                            SetWindowRgn(hwnd, rgn, 1);
                        }
                    }
                }
            }
        }
        1
    }

    unsafe {
        EnumWindows(enum_cb, target_pid as isize);
    }
}

struct AppHooks {
    headless: bool,
    autostart_file: Option<PathBuf>,
    repo_root: PathBuf,
    port: u16,
    panel_stdin: Mutex<Option<ChildStdin>>,
    panel_pid: Mutex<Option<u32>>,
    panel_restarts: Mutex<Vec<Instant>>,
    wpf_pet: Mutex<Option<Child>>,
    is_quitting: Mutex<bool>,
    server_state: OnceLock<Arc<ServerState>>,
    shutdown_tx: tokio::sync::Notify,
    rt_handle: tokio::runtime::Handle,
}

impl AppHooks {
    fn new(
        headless: bool,
        autostart_file: Option<PathBuf>,
        repo_root: PathBuf,
        port: u16,
        rt_handle: tokio::runtime::Handle,
    ) -> Self {
        Self {
            headless,
            autostart_file,
            repo_root,
            port,
            panel_stdin: Mutex::new(None),
            panel_pid: Mutex::new(None),
            panel_restarts: Mutex::new(Vec::new()),
            wpf_pet: Mutex::new(None),
            is_quitting: Mutex::new(false),
            server_state: OnceLock::new(),
            shutdown_tx: tokio::sync::Notify::new(),
            rt_handle,
        }
    }

    fn stop_wpf_pet(&self) {
        let mut guard = self.wpf_pet.lock().unwrap();
        if let Some(mut child) = guard.take() {
            let pid = child.id();
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn start_panel_host(self: &Arc<Self>) {
        if self.headless {
            return;
        }
        let exe = self.repo_root.join("src").join("bin").join("panel-host.exe");
        if !exe.exists() {
            eprintln!("panel-host.exe not found at: {}", exe.display());
            return;
        }
        let ico = self.repo_root.join("src").join("assets").join("cc-pet.ico");
        let url = format!("http://127.0.0.1:{}/panel.html", self.port);
        let pw = PANEL_WIDTH.to_string();
        let ph = PANEL_HEIGHT.to_string();
        let mut args = vec!["--url", &url, "--width", &pw, "--height", &ph];
        let ico_str = ico.to_string_lossy().to_string();
        if ico.exists() {
            args.push("--icon");
            args.push(&ico_str);
        }

        let Ok(mut child) = Command::new(&exe)
            .args(&args)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        tie_child_to_parent(&child);

        let panel_pid = child.id();
        *self.panel_pid.lock().unwrap() = Some(panel_pid);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        *self.panel_stdin.lock().unwrap() = stdin;

        let hooks = Arc::clone(self);
        std::thread::spawn(move || {
            if let Some(out) = stdout {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    let Some(state) = hooks.server_state.get() else {
                        continue;
                    };
                    let ev = msg.get("event").and_then(|v| v.as_str()).unwrap_or("");
                    match ev {
                        "ready" => {
                            apply_rounded_corners_to_pid(panel_pid);
                            if let Some(mons) = msg.get("monitors").and_then(|v| v.as_array()) {
                                let parsed: Vec<Rect> = mons
                                    .iter()
                                    .filter_map(|m| serde_json::from_value(m.clone()).ok())
                                    .collect();
                                if !parsed.is_empty() {
                                    *state.monitors.lock().unwrap() = parsed;
                                }
                            }
                            if let Some(hk) = msg.get("hotkey").and_then(|v| v.as_str()) {
                                *state.active_toggle_hotkey.lock().unwrap() = hk.to_string();
                            }
                            if let Some(reg) = msg.get("hotkeyRegistered").and_then(|v| v.as_bool()) {
                                *state.toggle_hotkey_registered.lock().unwrap() = reg;
                            }
                            state.refresh_tray_state();
                        }
                        "tray-click" => {
                            state.toggle_panel(None);
                        }
                        "hotkey" => {
                            let hidden = *state.pet_hidden.lock().unwrap();
                            state.set_pet_hidden(!hidden);
                        }
                        "tray-menu" => {
                            let id = msg.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            match id {
                                "open-panel" => {
                                    let rect = *state.last_pet_rect.lock().unwrap();
                                    state.show_panel(rect);
                                }
                                "toggle-pet" => {
                                    let hidden = *state.pet_hidden.lock().unwrap();
                                    state.set_pet_hidden(!hidden);
                                }
                                "restart-pet" => {
                                    hooks.start_wpf_pet();
                                }
                                "refresh" => {
                                    let s = Arc::clone(state);
                                    hooks.rt_handle.spawn(async move {
                                        let _ = refresh_all_data_with_agy_cli(&s).await;
                                    });
                                }
                                "toggle-login" => {
                                    let cur = hooks.get_open_at_login();
                                    if let Err(err) = hooks.set_open_at_login(!cur) {
                                        eprintln!("{err}");
                                    }
                                    state.refresh_tray_state();
                                }
                                "quit" => {
                                    hooks.quit_app();
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            }

            let _ = child.wait();
            *hooks.panel_stdin.lock().unwrap() = None;
            *hooks.panel_pid.lock().unwrap() = None;
            if let Some(state) = hooks.server_state.get() {
                *state.panel_visible.lock().unwrap() = false;
            }
            if *hooks.is_quitting.lock().unwrap() {
                return;
            }
            let now = Instant::now();
            let should_restart = {
                let mut restarts = hooks.panel_restarts.lock().unwrap();
                restarts.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
                if restarts.len() >= 5 {
                    false
                } else {
                    restarts.push(now);
                    true
                }
            };
            if should_restart {
                std::thread::sleep(Duration::from_millis(1500));
                if !*hooks.is_quitting.lock().unwrap() {
                    hooks.start_panel_host();
                }
            }
        });
    }
}

impl PlatformHooks for AppHooks {
    fn send_host_cmd(&self, cmd: Value) {
        if self.headless {
            return;
        }
        let is_show = cmd.get("cmd").and_then(|v| v.as_str()) == Some("show");
        let mut guard = self.panel_stdin.lock().unwrap();
        if let Some(ref mut stdin) = *guard {
            let line = format!("{}\n", serde_json::to_string(&cmd).unwrap_or_default());
            if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
                *guard = None;
            }
        }
        drop(guard);
        if is_show {
            if let Some(pid) = *self.panel_pid.lock().unwrap() {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(30));
                    apply_rounded_corners_to_pid(pid);
                });
            }
        }
    }

    fn start_wpf_pet(&self) {
        if let Some(state) = self.server_state.get() {
            *state.pet_hidden.lock().unwrap() = false;
            state.refresh_tray_state();
        }
        self.stop_wpf_pet();
        if self.headless {
            return;
        }
        let script = self.repo_root.join("src").join("pet").join("cc-pet.ps1");
        let cfg_path = cc_pet_sources::user_data_dir().join("pet-config.json");
        let _ = load_pet_config();
        let child = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
                &script.to_string_lossy(),
                "-Port",
                &self.port.to_string(),
                "-PetConfigPath",
                &cfg_path.to_string_lossy(),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(c) = child {
            tie_child_to_parent(&c);
            *self.wpf_pet.lock().unwrap() = Some(c);
        }
    }

    fn ensure_wpf_pet_running(&self) {
        if self.headless {
            return;
        }
        let need_start = {
            let mut guard = self.wpf_pet.lock().unwrap();
            match guard.as_mut() {
                None => true,
                Some(c) => matches!(c.try_wait(), Ok(Some(_)) | Err(_)),
            }
        };
        if need_start {
            self.start_wpf_pet();
        }
    }

    fn get_open_at_login(&self) -> bool {
        if let Some(ref f) = self.autostart_file {
            return f.exists();
        }
        Command::new("reg.exe")
            .args(["query", RUN_REG_KEY, "/v", RUN_REG_NAME])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    fn set_open_at_login(&self, enabled: bool) -> Result<(), String> {
        if let Some(ref f) = self.autostart_file {
            if enabled {
                if let Some(parent) = f.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(f, "on").map_err(|e| format!("开启自启失败: {e}"))?;
            } else if let Err(e) = std::fs::remove_file(f) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(format!("关闭自启失败: {e}"));
                }
            }
        } else if enabled || self.get_open_at_login() {
            let mut reg = Command::new("reg.exe");
            if enabled {
                let vbs = self.repo_root.join("start-pet.vbs");
                let value = format!("wscript.exe \"{}\"", vbs.display());
                reg.args(["add", RUN_REG_KEY, "/v", RUN_REG_NAME, "/t", "REG_SZ", "/d", &value, "/f"]);
            } else {
                reg.args(["delete", RUN_REG_KEY, "/v", RUN_REG_NAME, "/f"]);
            }
            let status = reg.creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                .status().map_err(|e| format!("设置开机自启失败: {e}"))?;
            if !status.success() {
                return Err("更新自启注册表失败，请检查权限".to_string());
            }
        }
        if self.get_open_at_login() != enabled {
            return Err("开机自启设置未生效".to_string());
        }
        Ok(())
    }

    fn pick_pet_image_native(&self) -> Value {
        if self.headless {
            return json!({ "canceled": true });
        }
        let ps = [
            "Add-Type -AssemblyName System.Windows.Forms",
            "$dlg = New-Object System.Windows.Forms.OpenFileDialog",
            "$dlg.Title = \"选择自定义宠物图片或 Codex 精灵图\"",
            "$dlg.Filter = \"图片文件 (*.png;*.jpg;*.jpeg;*.webp;*.gif)|*.png;*.jpg;*.jpeg;*.webp;*.gif\"",
            "$form = New-Object System.Windows.Forms.Form",
            "$form.TopMost = $true",
            "$res = $dlg.ShowDialog($form)",
            "if ($res -eq [System.Windows.Forms.DialogResult]::OK) { [Console]::Out.Write($dlg.FileName) }",
        ]
        .join("; ");
        let Ok(out) = Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-WindowStyle", "Hidden", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            return json!({ "canceled": true });
        };
        let fp_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if fp_str.is_empty() {
            return json!({ "canceled": true });
        }
        let fp = PathBuf::from(&fp_str);
        if !fp.exists() {
            return json!({ "canceled": true });
        }
        let file_name = fp
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        json!({
            "canceled": false,
            "filePath": fp_str,
            "fileName": file_name,
            "dataUrl": file_to_data_url(&fp),
        })
    }

    fn quit_app(&self) {
        {
            let mut q = self.is_quitting.lock().unwrap();
            if *q {
                return;
            }
            *q = true;
        }
        self.send_host_cmd(json!({ "cmd": "quit" }));
        self.stop_wpf_pet();
        if let Some(st) = self.server_state.get() {
            let _ = st.shutdown_tx.send(true);
        }
        self.shutdown_tx.notify_waiters();
    }

    fn get_active_sessions(&self) -> Vec<Value> {
        if self.headless {
            return vec![
                json!({ "id": "codex", "label": "Codex", "running": false, "count": 0 }),
                json!({ "id": "agy", "label": "Antigravity", "running": false, "count": 0 }),
                json!({ "id": "claude", "label": "Claude", "running": false, "count": 0 }),
                json!({ "id": "claude-desktop", "label": "Claude Desktop", "running": false, "count": 0 }),
            ];
        }
        sessions::detect_active_sessions()
    }

    fn get_live_conversations(&self) -> Vec<Value> {
        sessions::collect_live_conversations(&self.get_active_sessions())
    }
}

/// Coalesce bursts of file events into one action, then ignore the events our own
/// action causes. Reading cc-switch.db through SQLite touches `-wal`/`-shm`, which
/// without this would re-trigger the watcher forever (~40 pushes/s, making the panel
/// re-render so fast that clicks never land).
fn run_debounced_watch(
    rx: &std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
    is_relevant: impl Fn(&notify::Event) -> bool,
    action: impl Fn(),
) {
    use std::sync::mpsc::RecvTimeoutError;
    const QUIET: Duration = Duration::from_millis(600);
    const SELF_INDUCED: Duration = Duration::from_millis(1500);
    loop {
        match rx.recv() {
            Ok(Ok(ev)) if is_relevant(&ev) => {}
            Ok(_) => continue,
            Err(_) => return,
        }
        // Wait until the burst goes quiet.
        loop {
            match rx.recv_timeout(QUIET) {
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        action();
        // Swallow events caused by the action itself (the 15s interval covers anything missed).
        let until = std::time::Instant::now() + SELF_INDUCED;
        while let Some(rem) = until.checked_duration_since(std::time::Instant::now()) {
            match rx.recv_timeout(rem) {
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

fn start_watchers(state: Arc<ServerState>) {
    let db_path = default_db_path();
    if let Some(db_dir) = db_path.parent() {
        if db_dir.exists() {
            let s = Arc::clone(&state);
            let dir = db_dir.to_path_buf();
            std::thread::spawn(move || {
                let (tx, rx) = std::sync::mpsc::channel();
                let Ok(mut watcher) = notify::recommended_watcher(tx) else {
                    return;
                };
                if watcher.watch(&dir, RecursiveMode::NonRecursive).is_err() {
                    return;
                }
                run_debounced_watch(&rx, |ev| {
                    matches!(ev.kind, EventKind::Modify(_) | EventKind::Create(_))
                        && ev.paths.iter().any(|p| {
                            p.file_name()
                                .and_then(|n| n.to_str())
                                // `-shm` changes on every SQLite *read* (incl. our own), so it
                                // carries no new data; real writes touch the db or `-wal`.
                                .is_some_and(|n| n.starts_with("cc-switch.db") && !n.ends_with("-shm"))
                        })
                }, || {
                    s.broadcast_dashboard_data(None);
                });
            });
        }
    }

    let agy_dir = home_dir().join(".gemini").join("antigravity-cli");
    if agy_dir.exists() {
        let s = Arc::clone(&state);
        std::thread::spawn(move || {
            let (tx, rx) = std::sync::mpsc::channel();
            let Ok(mut watcher) = notify::recommended_watcher(tx) else {
                return;
            };
            if watcher.watch(&agy_dir, RecursiveMode::NonRecursive).is_err() {
                return;
            }
            run_debounced_watch(&rx, |ev| {
                ev.paths.iter().any(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n == "cc-pet-quota.json")
                })
            }, || {
                s.clear_agy_quota_cache();
                s.broadcast_dashboard_data(None);
            });
        });
    }

    let s = Arc::clone(&state);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        interval.tick().await;
        loop {
            interval.tick().await;
            s.broadcast_dashboard_data(None);
        }
    });

    // Keep the Claude login token and quota snapshot fresh on a timer, so the quota never
    // goes stale just because Claude Code itself hasn't run for a while.
    let s = Arc::clone(&state);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5 * 60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            cc_pet_live::keep_claude_quota_fresh(&s.live).await;
        }
    });

    // Periodically re-query Antigravity quota via `agy -p /usage`; otherwise the
    // cached value only changes when the agy statusline runs or on manual refresh.
    if home_dir().join(".gemini").join("antigravity-cli").exists() {
        let s = Arc::clone(&state);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(
                AGY_QUOTA_SYNC_INTERVAL_MS as u64,
            ));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                sync_agy_quota_if_stale(&s).await;
            }
        });
    }
}

fn launch_agy() -> Result<i32, String> {
    let env = cc_pet_sources::providers::agy_environment()?;
    for program in cc_pet_sources::get_agy_executable_candidates() {
        let mut cmd = Command::new(program);
        if !env.is_empty() {
            cmd.env_remove("GOOGLE_GEMINI_BASE_URL").envs(env.iter().map(|(k,v)| (k,v)));
        }
        match cmd.args(std::env::args_os().skip(2)).status() {
            Ok(status) => return Ok(status.code().unwrap_or(1)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("未找到 Antigravity CLI，请先安装 agy".into())
}

#[tokio::main]
async fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--agy")) {
        let status = launch_agy().unwrap_or_else(|e| { eprintln!("{e}"); 1 });
        std::process::exit(status);
    }
    let headless = std::env::var("CC_PET_HEADLESS").as_deref() == Ok("1");
    let autostart_file = std::env::var_os("CC_PET_AUTOSTART_FILE")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let port: u16 = std::env::var("CC_PET_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&p| p > 0)
        .unwrap_or(19847);
    let repo_root = find_repo_root();

    let addr = format!("127.0.0.1:{port}");
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            let client = reqwest::Client::new();
            let probe = client
                .get(format!("http://127.0.0.1:{port}/pet-visibility"))
                .timeout(Duration::from_secs(2))
                .send()
                .await;
            let is_cc_pet = match probe {
                Ok(resp) if resp.status().is_success() => {
                    if let Ok(v) = resp.json::<Value>().await {
                        v.get("hidden").and_then(|x| x.as_bool()).is_some()
                            && v.get("hotkey").and_then(|x| x.as_str()).is_some()
                    } else {
                        false
                    }
                }
                _ => false,
            };
            if !is_cc_pet {
                eprintln!("Port {port} is already in use by another application (not CC Pet).");
                std::process::exit(1);
            }
            let toggle = client
                .get(format!("http://127.0.0.1:{port}/toggle-panel"))
                .timeout(Duration::from_secs(2))
                .send()
                .await;
            match toggle {
                Ok(resp) if resp.status().is_success() => {
                    let ok = resp
                        .json::<Value>()
                        .await
                        .ok()
                        .and_then(|v| v.get("ok").and_then(|x| x.as_bool()))
                        .unwrap_or(false);
                    if ok {
                        std::process::exit(0);
                    }
                }
                _ => {}
            }
            eprintln!("Existing CC Pet on port {port} failed to toggle panel.");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("Failed to bind {addr}: {e}");
            std::process::exit(1);
        }
    };

    let (sse_tx, _) = broadcast::channel::<(String, String)>(256);
    let (shutdown_watch_tx, _) = tokio::sync::watch::channel(false);
    let sources = Arc::new(SourcesState::new());
    let live = Arc::new(LiveState::new());

    let sse_tx_ph = sse_tx.clone();
    let hooks = Arc::new(AppHooks::new(
        headless,
        autostart_file,
        repo_root.clone(),
        port,
        tokio::runtime::Handle::current(),
    ));
    let server_state_cell: Arc<OnceLock<Arc<ServerState>>> = Arc::new(OnceLock::new());
    let ss_for_cb = Arc::clone(&server_state_cell);

    let preheat = Arc::new(PreheatManager::new(
        Arc::clone(&live),
        Arc::clone(&sources),
        Arc::new(move |payload| {
            let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
            let _ = sse_tx_ph.send(("preheat-status".to_string(), data));
        }),
        Arc::new(move |key| {
            if let Some(st) = ss_for_cb.get() {
                st.cached_pet_live_quota.lock().unwrap().remove(key);
                st.broadcast_dashboard_data(None);
            }
        }),
    ));

    let sse_tx_clean = sse_tx.clone();
    let cleaner = Arc::new(CleanerManager::new(Arc::new(move |ev_name, payload| {
        let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
        let _ = sse_tx_clean.send((ev_name.to_string(), data));
    })));

    let state = Arc::new(ServerState {
        port,
        repo_root,
        sources,
        live,
        preheat: Arc::clone(&preheat),
        cleaner: Arc::clone(&cleaner),
        hooks: hooks.clone(),
        sse_tx,
        shutdown_tx: shutdown_watch_tx.clone(),
        current_range: Mutex::new("today".to_string()),
        cached_pet_live_quota: Mutex::new(Default::default()),
        in_flight_pet_live: Mutex::new(Default::default()),
        last_pet_rect: Mutex::new(None),
        monitors: Mutex::new(Vec::new()),
        panel_visible: Mutex::new(false),
        pet_config_version: Mutex::new(1),
        pet_hidden: Mutex::new(false),
        active_toggle_hotkey: Mutex::new("Ctrl+Shift+P".to_string()),
        toggle_hotkey_registered: Mutex::new(false),
        last_foreground_harness: Mutex::new(None),
        manual_selected_app: Mutex::new(None),
        last_login_check: Mutex::new(None),
        quick_login_lock: tokio::sync::Mutex::new(()),
        deep_login_lock: tokio::sync::Mutex::new(()),
        pet_runtime: Mutex::new(cc_pet_server::pet_state::PetRuntimeState::new()),
        pet_behavior: Mutex::new(cc_pet_server::pet_state::load_pet_behavior()),
        approval: Arc::new(cc_pet_server::approval::ApprovalManager::new()),
    });

    // Publish active localhost port so external hook scripts (e.g. Claude PermissionRequest) can find us.
    let port_file = cc_pet_sources::user_data_dir().join("server-port.txt");
    if let Some(parent) = port_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&port_file, port.to_string());

    let _ = hooks.server_state.set(Arc::clone(&state));
    let _ = server_state_cell.set(Arc::clone(&state));

    if !headless {
        hooks.start_panel_host();
        hooks.start_wpf_pet();
        start_watchers(Arc::clone(&state));
        cleaner.start_patrol();
    }
    preheat.start();

    let app = build_router(state);
    let hooks_for_shutdown = Arc::clone(&hooks);
    let mut shutdown_watch_rx = shutdown_watch_tx.subscribe();
    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        tokio::select! {
            _ = hooks_for_shutdown.shutdown_tx.notified() => {}
            _ = tokio::signal::ctrl_c() => {
                hooks_for_shutdown.quit_app();
            }
        }
    });

    tokio::select! {
        res = server => {
            if let Err(e) = res {
                eprintln!("Server error: {e}");
            }
        }
        _ = async {
            while !*shutdown_watch_rx.borrow() {
                if shutdown_watch_rx.changed().await.is_err() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        } => {}
    }
}
