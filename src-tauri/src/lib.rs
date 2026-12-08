use base64::{engine::general_purpose, Engine as _};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Emitter, Manager, State};

const CREATE_NO_WINDOW: u32 = 0x08000000;
const INVALID_HANDLE_VALUE: isize = -1;
const FILE_NOTIFY_CHANGE_FILE_NAME: u32 = 0x00000001;
const FILE_NOTIFY_CHANGE_DIR_NAME: u32 = 0x00000002;
const FILE_NOTIFY_CHANGE_LAST_WRITE: u32 = 0x00000010;
const WAIT_OBJECT_0: u32 = 0x00000000;
const INFINITE: u32 = 0xFFFFFFFF;

// 原生 Win32 API 結構與宣告：零延遲讀取 CPU/RAM 與原生資料夾異動監看
#[repr(C)]
struct MemoryStatusEx {
    dw_length: u32,
    dw_memory_load: u32,
    ull_total_phys: u64,
    ull_avail_phys: u64,
    ull_total_page_file: u64,
    ull_avail_page_file: u64,
    ull_total_virtual: u64,
    ull_avail_virtual: u64,
    ull_avail_extended_virtual: u64,
}

#[repr(C)]
struct FileTime {
    low: u32,
    high: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProcessorPowerInformation {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalMemoryStatusEx(lpBuffer: *mut MemoryStatusEx) -> i32;
    fn GetSystemTimes(
        lpIdleTime: *mut FileTime,
        lpKernelTime: *mut FileTime,
        lpUserTime: *mut FileTime,
    ) -> i32;
    fn FindFirstChangeNotificationW(
        lpPathName: *const u16,
        bWatchSubtree: i32,
        dwNotifyFilter: u32,
    ) -> isize;
    fn FindNextChangeNotification(hChangeHandle: isize) -> i32;
    fn FindCloseChangeNotification(hChangeHandle: isize) -> i32;
    fn CreateEventW(
        lpEventAttributes: *const std::ffi::c_void,
        bManualReset: i32,
        bInitialState: i32,
        lpName: *const u16,
    ) -> isize;
    fn SetEvent(hEvent: isize) -> i32;
    fn CloseHandle(hObject: isize) -> i32;
    fn WaitForMultipleObjects(
        nCount: u32,
        lpHandles: *const isize,
        bWaitAll: i32,
        dwMilliseconds: u32,
    ) -> u32;
}

#[link(name = "powrprof")]
unsafe extern "system" {
    fn CallNtPowerInformation(
        InformationLevel: i32,
        InputBuffer: *const std::ffi::c_void,
        InputBufferLength: u32,
        OutputBuffer: *mut std::ffi::c_void,
        OutputBufferLength: u32,
    ) -> i32;
}

static PREV_CPU_TIMES: Mutex<(u64, u64, u64)> = Mutex::new((0, 0, 0));
static CACHED_PYTHON_VER: OnceLock<String> = OnceLock::new();
static CACHED_CPU_NAME: OnceLock<String> = OnceLock::new();
static CACHED_RAM_NAME: OnceLock<String> = OnceLock::new();

pub struct WebUiProcessState {
    pub child: Mutex<Option<Child>>,
}

pub struct OutputWatcherState {
    pub stop_event: Mutex<Option<isize>>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct LauncherConfig {
    pub root_dir: String,
    pub bat_path: String,
    pub models_dir: String,
    pub extensions_dir: String,
    pub config_presets_file: String,
    pub wildcards_dir: String,
    pub outputs_dir: String,
    pub cli_args: String,
    pub hex_start: String,
    pub hex_end: String,
    pub preview_mode: String,
    pub custom_preview_path: String,
    pub silent_launch: bool,
    pub auto_open_browser: bool,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            root_dir: String::new(),
            bat_path: String::new(),
            models_dir: String::new(),
            extensions_dir: String::new(),
            config_presets_file: String::new(),
            wildcards_dir: String::new(),
            outputs_dir: String::new(),
            cli_args: String::new(),
            hex_start: "#e27dfd".to_string(),
            hex_end: "#39c5bb".to_string(),
            preview_mode: "latest".to_string(),
            custom_preview_path: String::new(),
            silent_launch: true,
            auto_open_browser: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct ResolvedPaths {
    pub root_dir: String,
    pub bat_path: String,
    pub models_dir: String,
    pub extensions_dir: String,
    pub config_presets_file: String,
    pub wildcards_dir: String,
    pub outputs_dir: String,
}

#[derive(Serialize, Clone)]
pub struct ModelEntry {
    pub name: String,
    pub display_name: String,
    pub base_model: Option<String>,
    pub base_model_type: Option<String>,
    pub model_type: String,
    pub sub_folder: String,
    pub size: String,
    pub size_bytes: u64,
    pub modified_ts: u64,
    pub trigger: String,
    pub tag_color: String,
    pub preview_image: Option<String>,
    pub activation_text: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct WildcardEntry {
    pub rel_path: String,
    pub lines: Vec<String>,
    pub modified_ts: u64,
}

#[derive(Serialize, Clone)]
pub struct ExtensionEntry {
    pub name: String,
    pub branch: String,
    pub has_git: bool,
}

#[derive(Serialize, Clone)]
pub struct SystemMetrics {
    pub gpu_name: String,
    pub gpu_percent: f32,
    pub vram_used_gb: f32,
    pub vram_total_gb: f32,
    pub cpu_name: String,
    pub cpu_speed_ghz: f32,
    pub cpu_percent: f32,
    pub ram_name: String,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub python_ver: String,
}

fn get_config_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    let config_dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("無法取得系統設定目錄: {}", e))?;

    if !config_dir.exists() {
        fs::create_dir_all(&config_dir)
            .map_err(|e| format!("無法建立設定目錄: {}", e))?;
    }

    Ok(config_dir.join("launcher_config.json"))
}

// 0-1. 從系統 %APPDATA% 讀取啟動器設定
#[tauri::command]
fn load_launcher_config(app: AppHandle) -> Result<LauncherConfig, String> {
    let file_path = get_config_file_path(&app)?;
    if !file_path.exists() {
        return Ok(LauncherConfig::default());
    }
    let content = fs::read_to_string(&file_path)
        .map_err(|e| format!("讀取設定檔失敗: {}", e))?;
    let config: LauncherConfig = serde_json::from_str(&content).unwrap_or_default();
    Ok(config)
}

// 0-2. 將啟動器設定寫入系統 %APPDATA% 目錄
#[tauri::command]
fn save_launcher_config(app: AppHandle, config: LauncherConfig) -> Result<(), String> {
    let file_path = get_config_file_path(&app)?;
    let json = serde_json::to_string_pretty(&config)
        .map_err(|e| format!("序列化設定檔失敗: {}", e))?;
    fs::write(&file_path, json)
        .map_err(|e| format!("寫入設定檔失敗: {}", e))?;
    Ok(())
}

fn find_subdir_case_insensitive(parent: &Path, targets: &[&str]) -> Option<PathBuf> {
    if let Ok(entries) = fs::read_dir(parent) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    let lower = name.to_lowercase();
                    if targets.iter().any(|t| lower == t.to_lowercase()) {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

fn find_file_recursive(dir: &Path, target_filename: &str, max_depth: usize) -> Option<PathBuf> {
    if max_depth == 0 || !dir.exists() {
        return None;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    if name.eq_ignore_ascii_case(target_filename) {
                        return Some(p);
                    }
                }
            } else if p.is_dir() {
                if let Some(found) = find_file_recursive(&p, target_filename, max_depth - 1) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn format_file_size(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.1} MB", b / MB)
    }
}

// 1. 智慧偵測與對齊本機 Neo Forge 目錄結構
#[tauri::command]
#[allow(non_snake_case)]
fn resolve_webui_paths(rootDir: String) -> Result<ResolvedPaths, String> {
    let clean_root = rootDir.trim().trim_matches('"');
    let root = Path::new(clean_root);
    if !root.exists() {
        return Err(format!("找不到指定的根目錄：{}", clean_root));
    }

    let mut webui_dir = root.to_path_buf();
    if !webui_dir.join("webui-user.bat").exists() && !webui_dir.join("webui.bat").exists() {
        for sub in ["webui", "sd-webui", "forge", "stable-diffusion-webui"] {
            let candidate = root.join(sub);
            if candidate.join("webui-user.bat").exists() || candidate.join("webui.bat").exists() {
                webui_dir = candidate;
                break;
            }
        }
    }

    let bat_path = if webui_dir.join("webui-user.bat").exists() {
        webui_dir.join("webui-user.bat")
    } else if webui_dir.join("webui.bat").exists() {
        webui_dir.join("webui.bat")
    } else if root.join("run.bat").exists() {
        root.join("run.bat")
    } else {
        webui_dir.join("webui-user.bat")
    };

    let models_dir = find_subdir_case_insensitive(&webui_dir, &["models"])
        .or_else(|| find_subdir_case_insensitive(root, &["models"]))
        .unwrap_or_else(|| webui_dir.join("models"));

    let extensions_dir = find_subdir_case_insensitive(&webui_dir, &["extensions"])
        .or_else(|| find_subdir_case_insensitive(root, &["extensions"]))
        .unwrap_or_else(|| webui_dir.join("extensions"));

    let config_presets_file = find_file_recursive(&extensions_dir, "config-txt2img.json", 4)
        .or_else(|| find_file_recursive(&webui_dir, "config-txt2img.json", 3))
        .unwrap_or_else(|| {
            extensions_dir
                .join("Config-Presets")
                .join("config-txt2img.json")
        });

    let wildcards_dir = find_subdir_case_insensitive(&webui_dir, &["wildcards"])
        .or_else(|| {
            find_subdir_case_insensitive(&extensions_dir, &["sd-dynamic-prompts"])
                .and_then(|dp| find_subdir_case_insensitive(&dp, &["wildcards"]))
        })
        .or_else(|| {
            if let Ok(entries) = fs::read_dir(&extensions_dir) {
                for entry in entries.flatten() {
                    if entry.path().is_dir() {
                        if let Some(wc) = find_subdir_case_insensitive(&entry.path(), &["wildcards"]) {
                            return Some(wc);
                        }
                    }
                }
            }
            None
        })
        .unwrap_or_else(|| {
            extensions_dir
                .join("sd-dynamic-prompts")
                .join("wildcards")
        });

    let base_out = find_subdir_case_insensitive(&webui_dir, &["output", "outputs"])
        .or_else(|| find_subdir_case_insensitive(root, &["output", "outputs"]))
        .unwrap_or_else(|| webui_dir.join("output"));

    let outputs_dir = find_subdir_case_insensitive(&base_out, &["txt2img-images", "txt2img"])
        .unwrap_or_else(|| base_out.clone());

    Ok(ResolvedPaths {
        root_dir: clean_root.to_string(),
        bat_path: bat_path.to_string_lossy().to_string(),
        models_dir: models_dir.to_string_lossy().to_string(),
        extensions_dir: extensions_dir.to_string_lossy().to_string(),
        config_presets_file: config_presets_file.to_string_lossy().to_string(),
        wildcards_dir: wildcards_dir.to_string_lossy().to_string(),
        outputs_dir: outputs_dir.to_string_lossy().to_string(),
    })
}

// 2. 開啟原生資料夾選擇視窗
#[tauri::command]
fn pick_root_folder() -> Result<Option<String>, String> {
    let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.FolderBrowserDialog
$dlg.Description = '請選擇 SD WebUI Neo Forge 安裝根目錄'
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
    Write-Output $dlg.SelectedPath
}
"#;
    let out = Command::new("powershell")
        .args(["-NoProfile", "-STA", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("開啟資料夾對話框失敗: {}", e))?;

    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() {
        Ok(None)
    } else {
        Ok(Some(path))
    }
}

// 2-2. 開啟原生自訂資料夾選擇視窗
#[tauri::command]
#[allow(non_snake_case)]
async fn pick_folder_path(title: Option<String>, initialDir: Option<String>) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let desc = title.unwrap_or_else(|| "請選擇目標資料夾".to_string()).replace('\'', "''");
        let init_dir = initialDir.unwrap_or_default().replace('\'', "''");
        let script = format!(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.FolderBrowserDialog
$dlg.Description = '{}'
if ('{}' -ne '' -and (Test-Path '{}')) {{
    $dlg.SelectedPath = '{}'
}}
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{
    Write-Output $dlg.SelectedPath
}}
"#,
            desc, init_dir, init_dir, init_dir
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("開啟資料夾對話框失敗: {}", e))?;

        let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if path.is_empty() {
            Ok(None)
        } else {
            Ok(Some(path))
        }
    })
    .await
    .map_err(|e| format!("資料夾選擇執行失敗: {}", e))?
}

// 2-3. 開啟原生自訂檔案選擇視窗
#[tauri::command]
#[allow(non_snake_case)]
async fn pick_file_path(
    title: Option<String>,
    filter: Option<String>,
    initialDir: Option<String>,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dlg_title = title.unwrap_or_else(|| "請選擇目標檔案".to_string()).replace('\'', "''");
        let dlg_filter = filter
            .unwrap_or_else(|| "所有檔案 (*.*)|*.*".to_string())
            .replace('\'', "''");
        let init_dir = initialDir.unwrap_or_default().replace('\'', "''");
        let script = format!(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.OpenFileDialog
$dlg.Title = '{}'
$dlg.Filter = '{}'
if ('{}' -ne '' -and (Test-Path '{}')) {{
    $dlg.InitialDirectory = '{}'
}}
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{
    Write-Output $dlg.FileName
}}
"#,
            dlg_title, dlg_filter, init_dir, init_dir, init_dir
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("開啟檔案對話框失敗: {}", e))?;

        let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if path.is_empty() {
            Ok(None)
        } else {
            Ok(Some(path))
        }
    })
    .await
    .map_err(|e| format!("檔案選擇執行失敗: {}", e))?
}

// 3. 掃描 models/ 底下所有實體子資料夾及內部嵌套子資料夾
#[tauri::command]
#[allow(non_snake_case)]
async fn scan_local_models(modelsDir: String) -> Result<Vec<ModelEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let base = Path::new(&modelsDir);
        let mut results: Vec<ModelEntry> = Vec::new();
        let valid_exts = ["safetensors", "ckpt", "pt", "pth", "bin", "gguf"];
        let palette = ["blue", "purple", "cyan", "emerald", "amber", "rose"];

        fn walk_models(
            category_root: &Path,
            dir: &Path,
            category_name: &str,
            tag_color: &str,
            valid_exts: &[&str],
            out: &mut Vec<ModelEntry>,
        ) {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        walk_models(category_root, &p, category_name, tag_color, valid_exts, out);
                    } else if p.is_file() {
                        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                            let lower_ext = ext.to_lowercase();
                            if valid_exts.contains(&lower_ext.as_str()) {
                                let file_name = p
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("unknown")
                                    .to_string();
                                let stem = p
                                    .file_stem()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("model")
                                    .to_string();
                                let meta = entry.metadata().ok();
                                let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                                let size = format_file_size(size_bytes);
                                let modified_ts = meta
                                    .and_then(|m| m.modified().ok())
                                    .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                                    .map(|d| d.as_secs())
                                    .unwrap_or(0);

                                let sub_folder = p
                                    .parent()
                                    .and_then(|par| par.strip_prefix(category_root).ok())
                                    .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                                    .unwrap_or_default();

                                let lower_cat = category_name.to_lowercase();
                                let trigger = if lower_cat.contains("lora") || lower_cat.contains("lycoris") {
                                    format!("<lora:{}:0.8>", stem)
                                } else if lower_cat.contains("embedding") {
                                    stem.clone()
                                } else if !sub_folder.is_empty() {
                                    format!("{}\\{}\\{}", category_name, sub_folder.replace('/', "\\"), file_name)
                                } else {
                                    format!("{}\\{}", category_name, file_name)
                                };

                                let parent_dir = p.parent().unwrap_or(dir);
                                let img_exts = ["png", "jpg", "jpeg", "webp"];
                                let mut found_preview: Option<String> = None;
                                for ext_img in img_exts {
                                    let c1 = parent_dir.join(format!("{}.{}", stem, ext_img));
                                    if c1.exists() {
                                        found_preview = Some(c1.to_string_lossy().to_string());
                                        break;
                                    }
                                    let c2 = parent_dir.join(format!("{}.preview.{}", stem, ext_img));
                                    if c2.exists() {
                                        found_preview = Some(c2.to_string_lossy().to_string());
                                        break;
                                    }
                                }

                                let mut found_activation: Option<String> = None;
                                let mut found_model_name: Option<String> = None;
                                let mut found_base_model: Option<String> = None;
                                let mut found_base_model_type: Option<String> = None;

                                let info_candidates = [
                                    parent_dir.join(format!("{}.civitai.info", stem)),
                                    parent_dir.join(format!("{}.json", stem)),
                                ];
                                for jp in info_candidates {
                                    if jp.exists() {
                                        if let Ok(jraw) = fs::read_to_string(&jp) {
                                            if let Ok(jval) = serde_json::from_str::<serde_json::Value>(&jraw) {
                                                if found_activation.is_none() {
                                                    if let Some(act) = jval.get("activation text").and_then(|v| v.as_str()) {
                                                        let trimmed_act = act.trim();
                                                        if !trimmed_act.is_empty() {
                                                            found_activation = Some(trimmed_act.to_string());
                                                        }
                                                    }
                                                }
                                                if found_model_name.is_none() {
                                                    let m_name = jval
                                                        .get("model")
                                                        .and_then(|m| m.get("name"))
                                                        .and_then(|v| v.as_str())
                                                        .or_else(|| jval.get("model name").and_then(|v| v.as_str()))
                                                        .or_else(|| jval.get("modelName").and_then(|v| v.as_str()));
                                                    if let Some(mn) = m_name {
                                                        let t = mn.trim();
                                                        if !t.is_empty() {
                                                            found_model_name = Some(t.to_string());
                                                        }
                                                    }
                                                }
                                                if found_base_model.is_none() {
                                                    let bm = jval
                                                        .get("baseModel")
                                                        .and_then(|v| v.as_str())
                                                        .or_else(|| jval.get("base model").and_then(|v| v.as_str()));
                                                    if let Some(b) = bm {
                                                        let t = b.trim();
                                                        if !t.is_empty() {
                                                            found_base_model = Some(t.to_string());
                                                        }
                                                    }
                                                }
                                                if found_base_model_type.is_none() {
                                                    let bmt = jval
                                                        .get("baseModelType")
                                                        .and_then(|v| v.as_str())
                                                        .or_else(|| jval.get("base model type").and_then(|v| v.as_str()));
                                                    if let Some(bt) = bmt {
                                                        let t = bt.trim();
                                                        if !t.is_empty() {
                                                            found_base_model_type = Some(t.to_string());
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                let display_name = found_model_name.clone().unwrap_or_else(|| file_name.clone());

                                out.push(ModelEntry {
                                    name: file_name,
                                    display_name,
                                    base_model: found_base_model,
                                    base_model_type: found_base_model_type,
                                    model_type: category_name.to_string(),
                                    sub_folder,
                                    size,
                                    size_bytes,
                                    modified_ts,
                                    trigger,
                                    tag_color: tag_color.to_string(),
                                    preview_image: found_preview,
                                    activation_text: found_activation,
                                });
                            }
                        }
                    }
                }
            }
        }

        if base.exists() {
            if let Ok(entries) = fs::read_dir(base) {
                let mut subdirs: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                subdirs.sort();

                for (idx, sub) in subdirs.into_iter().enumerate() {
                    if let Some(folder_name) = sub.file_name().and_then(|n| n.to_str()) {
                        let lower = folder_name.to_lowercase();
                        let color = if lower.contains("stable-diffusion") || lower.contains("unet") {
                            "blue"
                        } else if lower.contains("lora") {
                            "purple"
                        } else if lower.contains("vae") {
                            "cyan"
                        } else if lower.contains("controlnet") {
                            "emerald"
                        } else if lower.contains("adetailer") || lower.contains("esrgan") {
                            "amber"
                        } else {
                            palette[idx % palette.len()]
                        };
                        walk_models(&sub, &sub, folder_name, color, &valid_exts, &mut results);
                    }
                }
            }
        }

        if let Some(parent) = base.parent() {
            let emb_dir = parent.join("embeddings");
            if emb_dir.exists() {
                walk_models(&emb_dir, &emb_dir, "embeddings", "rose", &valid_exts, &mut results);
            }
        }

        results.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        results
    })
    .await
    .map_err(|e| format!("掃描模型失敗: {}", e))
}

// 4. 掃描 Wildcards (.yaml / .yml / .txt) 詞庫檔案
#[tauri::command]
#[allow(non_snake_case)]
async fn scan_wildcards(wildcardsDir: String) -> Result<Vec<WildcardEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let base = Path::new(&wildcardsDir);
        let mut results: Vec<WildcardEntry> = Vec::new();
        if !base.exists() {
            return results;
        }

        fn walk_wc(base: &Path, dir: &Path, out: &mut Vec<WildcardEntry>) {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        walk_wc(base, &p, out);
                    } else if p.is_file() {
                        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                            let lower_ext = ext.to_lowercase();
                            if lower_ext == "yaml" || lower_ext == "yml" || lower_ext == "txt" {
                                if let Ok(content) = fs::read_to_string(&p) {
                                    let rel = p
                                        .strip_prefix(base)
                                        .unwrap_or(&p)
                                        .to_string_lossy()
                                        .replace('\\', "/");
                                    let lines: Vec<String> =
                                        content.lines().map(|l| l.to_string()).collect();
                                    let modified_ts = entry
                                        .metadata()
                                        .ok()
                                        .and_then(|m| m.modified().ok())
                                        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                                        .map(|d| d.as_secs())
                                        .unwrap_or(0);
                                    out.push(WildcardEntry {
                                        rel_path: rel,
                                        lines,
                                        modified_ts,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        walk_wc(base, base, &mut results);
        results.sort_by(|a, b| a.rel_path.to_lowercase().cmp(&b.rel_path.to_lowercase()));
        results
    })
    .await
    .map_err(|e| format!("掃描 Wildcards 失敗: {}", e))
}

// 5. 儲存修改後的 Wildcard 檔案
#[tauri::command]
#[allow(non_snake_case)]
fn save_wildcard_file(wildcardsDir: String, relPath: String, content: String) -> Result<(), String> {
    let target = Path::new(&wildcardsDir).join(relPath.replace('/', "\\"));
    fs::write(&target, content).map_err(|e| format!("寫入 Wildcard 檔案失敗: {}", e))
}

// 6. 掃描本機擴充套件目錄
#[tauri::command]
#[allow(non_snake_case)]
async fn scan_extensions(extensionsDir: String) -> Result<Vec<ExtensionEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let base = Path::new(&extensionsDir);
        let mut results: Vec<ExtensionEntry> = Vec::new();
        if !base.exists() {
            return results;
        }

        if let Ok(entries) = fs::read_dir(base) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        let has_git = p.join(".git").exists();
                        let branch = if has_git {
                            Command::new("git")
                                .args(["rev-parse", "--abbrev-ref", "HEAD"])
                                .current_dir(&p)
                                .creation_flags(CREATE_NO_WINDOW)
                                .output()
                                .ok()
                                .filter(|o| o.status.success())
                                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| "main".to_string())
                        } else {
                            "本機目錄".to_string()
                        };
                        results.push(ExtensionEntry {
                            name: name.to_string(),
                            branch,
                            has_git,
                        });
                    }
                }
            }
        }

        results.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        results
    })
    .await
    .map_err(|e| format!("掃描擴充套件失敗: {}", e))
}

// 7. 對指定目錄執行真實 Git Pull 更新
#[tauri::command]
#[allow(non_snake_case)]
async fn git_pull_dir(dirPath: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let status_out = Command::new("git")
            .args(["status", "--porcelain", "--untracked-files=no"])
            .current_dir(&dirPath)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("無法檢查 Git 狀態: {}", e))?;

        let has_local_changes = !String::from_utf8_lossy(&status_out.stdout).trim().is_empty();
        let mut stashed = false;

        if has_local_changes {
            let stash_out = Command::new("git")
                .args(["stash", "push", "-m", "neoforge-launcher-autostash"])
                .current_dir(&dirPath)
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|e| format!("自動暫存本機變更失敗: {}", e))?;
            if stash_out.status.success() {
                stashed = true;
            }
        }

        let out = Command::new("git")
            .arg("pull")
            .current_dir(&dirPath)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("無法執行 git pull: {}", e))?;

        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();

        let mut stash_note = String::new();
        if stashed {
            if let Ok(pop_out) = Command::new("git")
                .args(["stash", "pop"])
                .current_dir(&dirPath)
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            {
                if pop_out.status.success() {
                    stash_note = "（已自動暫存並還原本機異動）".to_string();
                } else {
                    stash_note = "（已更新，原本機異動保留於 git stash）".to_string();
                }
            }
        }

        if out.status.success() {
            let msg = if stdout.is_empty() {
                "Already up to date.".to_string()
            } else {
                stdout
            };
            Ok(format!("{}{}", msg, stash_note))
        } else {
            Err(if stderr.is_empty() { stdout } else { stderr })
        }
    })
    .await
    .map_err(|e| format!("執行 git pull 失敗: {}", e))?
}

// 8. 啟動 WebUI (支援 CREATE_NO_WINDOW 完全隱藏外部黑窗，並相容原生 Python 環境)
#[tauri::command]
#[allow(non_snake_case)]
fn start_webui(
    app: AppHandle,
    state: State<'_, WebUiProcessState>,
    batPath: String,
    args: String,
    hideWindow: bool,
) -> Result<String, String> {
    let mut guard = state.child.lock().map_err(|e| e.to_string())?;
    if guard.is_some() {
        return Err("WebUI 已經在執行中".to_string());
    }

    let path = Path::new(&batPath);
    if !path.exists() {
        return Err(format!("找不到啟動檔案：{}", batPath));
    }
    let work_dir = path
        .parent()
        .ok_or_else(|| "無法取得工作目錄".to_string())?;

    let mut cmd = Command::new("cmd");
    cmd.arg("/C")
        .arg(path.file_name().unwrap_or_default())
        .current_dir(work_dir)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUNBUFFERED", "1")
        .stdin(Stdio::null());

    let trimmed_args = args.trim();
    if !trimmed_args.is_empty() {
        cmd.env("COMMANDLINE_ARGS", trimmed_args);
    }

    if hideWindow {
        cmd.creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("啟動程序失敗: {}", e))?;

    if let Some(stdout) = child.stdout.take() {
        let app_clone = app.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            while let Ok(n) = reader.read_until(b'\n', &mut buf) {
                if n == 0 {
                    break;
                }
                let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                if !line.is_empty() {
                    let _ = app_clone.emit("webui-log", line);
                }
                buf.clear();
            }
            let _ = app_clone.emit("webui-stopped", ());
        });
    }

    if let Some(stderr) = child.stderr.take() {
        let app_clone = app.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::new();
            while let Ok(n) = reader.read_until(b'\n', &mut buf) {
                if n == 0 {
                    break;
                }
                let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                if !line.is_empty() {
                    let _ = app_clone.emit("webui-log", line);
                }
                buf.clear();
            }
        });
    }

    *guard = Some(child);
    Ok("WebUI 已成功在背景啟動".to_string())
}

// 9. 停止 WebUI 與所有衍生 Python 子行程
#[tauri::command]
fn stop_webui(app: AppHandle, state: State<'_, WebUiProcessState>) -> Result<String, String> {
    let mut guard = state.child.lock().map_err(|e| e.to_string())?;
    let mut killed_any = false;
    if let Some(mut child) = guard.take() {
        let pid = child.id();
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let _ = child.kill();
        killed_any = true;
    }

    if let Ok(cfg_path) = get_config_file_path(&app) {
        if let Ok(raw) = fs::read_to_string(&cfg_path) {
            if let Ok(cfg) = serde_json::from_str::<LauncherConfig>(&raw) {
                let bat = cfg.bat_path.trim();
                if !bat.is_empty() {
                    if let Some(dir) = Path::new(bat).parent() {
                        let dir_str = dir.to_string_lossy().replace('\'', "''");
                        let ps_kill = format!(
                            r#"$targetDir = '{}'.ToLower(); Get-CimInstance Win32_Process | Where-Object {{ ($_.Name -eq 'python.exe' -or $_.Name -eq 'python3.exe' -or $_.Name -eq 'cmd.exe') -and ($_.CommandLine -and $_.CommandLine.ToLower().Contains($targetDir)) }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}"#,
                            dir_str
                        );
                        let out = Command::new("powershell")
                            .args(["-NoProfile", "-Command", &ps_kill])
                            .creation_flags(CREATE_NO_WINDOW)
                            .output();
                        if let Ok(o) = out {
                            if o.status.success() {
                                killed_any = true;
                            }
                        }
                    }
                }
            }
        }
    }

    if killed_any {
        Ok("已安全終止 WebUI 行程樹".to_string())
    } else {
        Ok("目前沒有正在執行的行程".to_string())
    }
}

// 10. 開啟 Windows 檔案總管目錄
#[tauri::command]
fn open_folder(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    if !p.exists() {
        return Err(format!("目錄不存在：{}", path));
    }
    Command::new("explorer")
        .arg(&path)
        .spawn()
        .map_err(|e| format!("無法開啟檔案總管: {}", e))?;
    Ok(())
}

// 11. 開啟系統預設瀏覽器網址
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    Command::new("cmd")
        .args(["/C", "start", "", &url])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("無法開啟網址: {}", e))?;
    Ok(())
}

// 12. 讀取本機文字檔案
#[tauri::command]
#[allow(non_snake_case)]
fn read_text_file(filePath: String) -> Result<String, String> {
    fs::read_to_string(&filePath).map_err(|e| format!("讀取檔案失敗 ({}): {}", filePath, e))
}

// 13. 讀取 webui-user.bat 中的 COMMANDLINE_ARGS
#[tauri::command]
#[allow(non_snake_case)]
fn load_commandline_args(batPath: String) -> Result<String, String> {
    let content = fs::read_to_string(&batPath).map_err(|e| format!("讀取批次檔失敗: {}", e))?;
    for line in content.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_lowercase();
        if lower.starts_with("set commandline_args=") {
            if let Some(idx) = trimmed.find('=') {
                return Ok(trimmed[idx + 1..].trim().to_string());
            }
        }
    }
    Ok(String::new())
}

// 14. 將 COMMANDLINE_ARGS 寫回 webui-user.bat
#[tauri::command]
#[allow(non_snake_case)]
fn save_commandline_args(batPath: String, args: String) -> Result<(), String> {
    let content = fs::read_to_string(&batPath).map_err(|e| format!("讀取批次檔失敗: {}", e))?;
    let mut updated = false;
    let mut new_lines: Vec<String> = Vec::new();
    for line in content.lines() {
        let lower = line.trim().to_lowercase();
        if lower.starts_with("set commandline_args=") {
            new_lines.push(format!("set COMMANDLINE_ARGS={}", args));
            updated = true;
        } else {
            new_lines.push(line.to_string());
        }
    }
    if !updated {
        new_lines.insert(0, format!("set COMMANDLINE_ARGS={}", args));
    }
    fs::write(&batPath, new_lines.join("\r\n"))
        .map_err(|e| format!("寫入 webui-user.bat 失敗: {}", e))
}

// 15. 遞迴掃描輸出圖庫資料夾內最新生成的圖片路徑
#[tauri::command]
#[allow(non_snake_case)]
async fn get_latest_output_image(outputsDir: String) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let base = Path::new(&outputsDir);
        if !base.exists() {
            return None;
        }

        fn walk_images(dir: &Path, latest: &mut Option<(SystemTime, PathBuf)>) {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        walk_images(&p, latest);
                    } else if p.is_file() {
                        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                            let lower = ext.to_lowercase();
                            if lower == "png" || lower == "jpg" || lower == "jpeg" || lower == "webp" {
                                if let Ok(meta) = entry.metadata() {
                                    if let Ok(modified) = meta.modified() {
                                        match latest {
                                            Some((prev_time, _)) if modified <= *prev_time => {}
                                            _ => *latest = Some((modified, p)),
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut latest_img: Option<(SystemTime, PathBuf)> = None;
        walk_images(base, &mut latest_img);
        latest_img.map(|(_, path)| path.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| format!("掃描最新圖片失敗: {}", e))
}

// 15-1b. 列出輸出圖庫資料夾內的所有圖片路徑
#[tauri::command]
#[allow(non_snake_case)]
async fn list_output_images(outputsDir: String) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let base = Path::new(&outputsDir);
        if !base.exists() {
            return Vec::new();
        }

        fn collect_images(dir: &Path, items: &mut Vec<(SystemTime, PathBuf)>) {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        collect_images(&p, items);
                    } else if p.is_file() {
                        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                            let lower = ext.to_lowercase();
                            if lower == "png" || lower == "jpg" || lower == "jpeg" || lower == "webp" {
                                let mod_time = entry
                                    .metadata()
                                    .ok()
                                    .and_then(|m| m.modified().ok())
                                    .unwrap_or(SystemTime::UNIX_EPOCH);
                                items.push((mod_time, p));
                            }
                        }
                    }
                }
            }
        }

        let mut list: Vec<(SystemTime, PathBuf)> = Vec::new();
        collect_images(base, &mut list);
        list.sort_by(|a, b| b.0.cmp(&a.0));
        list.truncate(240);
        list.into_iter()
            .map(|(_, p)| p.to_string_lossy().to_string())
            .collect()
    })
    .await
    .map_err(|e| format!("讀取相片清單失敗: {}", e))
}

// 15-2. 啟動 Windows 原生資料夾異動監看
#[tauri::command]
#[allow(non_snake_case)]
fn watch_output_folder(
    app: AppHandle,
    state: State<'_, OutputWatcherState>,
    outputsDir: String,
) -> Result<(), String> {
    if let Ok(mut guard) = state.stop_event.lock() {
        if let Some(old_ev) = guard.take() {
            unsafe {
                SetEvent(old_ev);
            }
        }
    }

    let trimmed = outputsDir.trim().to_string();
    if trimmed.is_empty() || !Path::new(&trimmed).exists() {
        return Ok(());
    }

    let stop_event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if stop_event == 0 {
        return Err("無法建立資料夾監看停止事件".to_string());
    }

    if let Ok(mut guard) = state.stop_event.lock() {
        *guard = Some(stop_event);
    }

    thread::spawn(move || {
        let wide_path: Vec<u16> = std::ffi::OsStr::new(&trimmed)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let change_handle = unsafe {
            FindFirstChangeNotificationW(
                wide_path.as_ptr(),
                1,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE,
            )
        };

        if change_handle == INVALID_HANDLE_VALUE || change_handle == 0 {
            unsafe {
                CloseHandle(stop_event);
            }
            return;
        }

        let handles = [stop_event, change_handle];
        loop {
            let wait_res = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            if wait_res == WAIT_OBJECT_0 {
                break;
            } else if wait_res == WAIT_OBJECT_0 + 1 {
                thread::sleep(Duration::from_millis(400));
                let _ = app.emit("output-folder-changed", ());
                let ok = unsafe { FindNextChangeNotification(change_handle) };
                if ok == 0 {
                    break;
                }
            } else {
                break;
            }
        }

        unsafe {
            FindCloseChangeNotification(change_handle);
            CloseHandle(stop_event);
        }
    });

    Ok(())
}

// 15-3. 停止輸出資料夾異動監看
#[tauri::command]
fn stop_output_watcher(state: State<'_, OutputWatcherState>) -> Result<(), String> {
    if let Ok(mut guard) = state.stop_event.lock() {
        if let Some(ev) = guard.take() {
            unsafe {
                SetEvent(ev);
            }
        }
    }
    Ok(())
}

// 16. 讀取本機圖片並轉換為 Base64 Data URL
#[tauri::command]
#[allow(non_snake_case)]
async fn read_image_base64(imagePath: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = fs::read(&imagePath).map_err(|e| format!("讀取圖片失敗: {}", e))?;
        let ext = Path::new(&imagePath)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png")
            .to_lowercase();
        let mime = match ext.as_str() {
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            _ => "image/png",
        };
        let encoded = general_purpose::STANDARD.encode(&bytes);
        Ok(format!("data:{};base64,{}", mime, encoded))
    })
    .await
    .map_err(|e| format!("圖片編碼執行失敗: {}", e))?
}

// 17. 讀取真實 NVIDIA GPU、CPU、RAM 與 Python 版本
#[tauri::command]
async fn get_system_metrics() -> Result<SystemMetrics, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let mut gpu_name = "偵測中 / 未知 GPU".to_string();
        let mut gpu_percent = 0.0_f32;
        let mut vram_used_gb = 0.0_f32;
        let mut vram_total_gb = 0.0_f32;

        if let Ok(out) = Command::new("nvidia-smi")
            .args([
                "--query-gpu=name,memory.used,memory.total,utilization.gpu",
                "--format=csv,noheader,nounits",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if out.status.success() {
                let line = String::from_utf8_lossy(&out.stdout);
                if let Some(first_line) = line.lines().next() {
                    let parts: Vec<&str> = first_line.split(',').map(|s| s.trim()).collect();
                    if parts.len() >= 3 {
                        gpu_name = parts[0].to_string();
                        vram_used_gb = parts[1].parse::<f32>().unwrap_or(0.0) / 1024.0;
                        vram_total_gb = parts[2].parse::<f32>().unwrap_or(0.0) / 1024.0;
                        if parts.len() >= 4 {
                            gpu_percent = parts[3].parse::<f32>().unwrap_or(0.0);
                        }
                    }
                }
            }
        }

        let mut ram_used_gb = 0.0_f32;
        let mut ram_total_gb = 0.0_f32;
        unsafe {
            let mut mem = MemoryStatusEx {
                dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
                dw_memory_load: 0,
                ull_total_phys: 0,
                ull_avail_phys: 0,
                ull_total_page_file: 0,
                ull_avail_page_file: 0,
                ull_total_virtual: 0,
                ull_avail_virtual: 0,
                ull_avail_extended_virtual: 0,
            };
            if GlobalMemoryStatusEx(&mut mem) != 0 {
                let gb = 1024.0 * 1024.0 * 1024.0;
                ram_total_gb = (mem.ull_total_phys as f64 / gb) as f32;
                ram_used_gb =
                    ((mem.ull_total_phys.saturating_sub(mem.ull_avail_phys)) as f64 / gb) as f32;
            }
        }

        let mut cpu_percent = 0.0_f32;
        unsafe {
            let mut idle = FileTime { low: 0, high: 0 };
            let mut kernel = FileTime { low: 0, high: 0 };
            let mut user = FileTime { low: 0, high: 0 };
            if GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 {
                let i = ((idle.high as u64) << 32) | (idle.low as u64);
                let k = ((kernel.high as u64) << 32) | (kernel.low as u64);
                let u = ((user.high as u64) << 32) | (user.low as u64);
                if let Ok(mut prev) = PREV_CPU_TIMES.lock() {
                    if prev.1 > 0 || prev.2 > 0 {
                        let idle_diff = i.saturating_sub(prev.0);
                        let kernel_diff = k.saturating_sub(prev.1);
                        let user_diff = u.saturating_sub(prev.2);
                        let total = kernel_diff.saturating_add(user_diff);
                        if total > 0 {
                            cpu_percent =
                                ((total.saturating_sub(idle_diff) as f64 / total as f64) * 100.0)
                                    as f32;
                        }
                    }
                    *prev = (i, k, u);
                }
            }
        }

        let mut cpu_speed_ghz = 0.0_f32;
        let num_cpus = thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        let mut power_info = vec![
            ProcessorPowerInformation {
                number: 0,
                max_mhz: 0,
                current_mhz: 0,
                mhz_limit: 0,
                max_idle_state: 0,
                current_idle_state: 0,
            };
            num_cpus
        ];
        let buf_size = (num_cpus * std::mem::size_of::<ProcessorPowerInformation>()) as u32;
        let status = unsafe {
            CallNtPowerInformation(
                11,
                std::ptr::null(),
                0,
                power_info.as_mut_ptr() as *mut std::ffi::c_void,
                buf_size,
            )
        };
        if status == 0 {
            let max_cur = power_info.iter().map(|p| p.current_mhz).max().unwrap_or(0);
            let mhz = if max_cur > 0 {
                max_cur
            } else {
                power_info.iter().map(|p| p.max_mhz).max().unwrap_or(0)
            };
            cpu_speed_ghz = (mhz as f32) / 1000.0;
        }

        let cpu_name = CACHED_CPU_NAME
            .get_or_init(|| {
                if let Ok(out) = Command::new("reg")
                    .args([
                        "query",
                        r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0",
                        "/v",
                        "ProcessorNameString",
                    ])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output()
                {
                    let text = String::from_utf8_lossy(&out.stdout);
                    for line in text.lines() {
                        if let Some(idx) = line.find("REG_SZ") {
                            let name = line[idx + 6..].trim();
                            if !name.is_empty() {
                                return name.split_whitespace().collect::<Vec<_>>().join(" ");
                            }
                        }
                    }
                }
                "CPU".to_string()
            })
            .clone();

        let ram_name = CACHED_RAM_NAME
            .get_or_init(|| {
                let ps_cmd = r#"$m = Get-CimInstance Win32_PhysicalMemory | Select-Object -First 1; if ($m) { $t = switch ($m.SMBIOSMemoryType) { 24 {'DDR3'} 26 {'DDR4'} 34 {'DDR5'} default {'RAM'} }; $spd = if ($m.ConfiguredClockSpeed) { $m.ConfiguredClockSpeed } else { $m.Speed }; $mfg = ($m.Manufacturer -replace 'Unknown','').Trim(); $part = ($m.PartNumber).Trim(); if ($mfg -and $spd) { "$mfg $t ${spd}MHz" } elseif ($part -and $spd) { "$part $t ${spd}MHz" } elseif ($spd) { "$t ${spd}MHz" } else { "$t 記憶體" } }"#;
                if let Ok(out) = Command::new("powershell")
                    .args(["-NoProfile", "-Command", ps_cmd])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output()
                {
                    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !cleaned.is_empty() {
                        return cleaned;
                    }
                }
                "系統記憶體 (RAM)".to_string()
            })
            .clone();

        let python_ver = CACHED_PYTHON_VER
            .get_or_init(|| {
                if let Ok(out) = Command::new("python")
                    .arg("--version")
                    .creation_flags(CREATE_NO_WINDOW)
                    .output()
                {
                    let ver_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !ver_str.is_empty() {
                        return ver_str.replace("Python ", "");
                    }
                }
                "Python 3.10".to_string()
            })
            .clone();

        SystemMetrics {
            gpu_name,
            gpu_percent,
            vram_used_gb,
            vram_total_gb,
            cpu_name,
            cpu_speed_ghz,
            cpu_percent,
            ram_name,
            ram_used_gb,
            ram_total_gb,
            python_ver,
        }
    })
    .await
    .map_err(|e| format!("取得系統硬體資訊失敗: {}", e))
}

fn decode_http_response(buf: &[u8]) -> Option<String> {
    let header_end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let header_str = String::from_utf8_lossy(&buf[..header_end]);
    if !header_str.starts_with("HTTP/1.1 200") && !header_str.starts_with("HTTP/1.0 200") {
        return None;
    }

    let body_bytes = &buf[header_end + 4..];
    let is_chunked = header_str
        .to_lowercase()
        .contains("transfer-encoding: chunked");

    let body = if is_chunked {
        let mut decoded = Vec::with_capacity(body_bytes.len());
        let mut idx = 0;
        while idx < body_bytes.len() {
            let Some(rel_crlf) = body_bytes[idx..].windows(2).position(|w| w == b"\r\n") else {
                break;
            };
            let size_str = std::str::from_utf8(&body_bytes[idx..idx + rel_crlf])
                .unwrap_or("0")
                .split(';')
                .next()
                .unwrap_or("0")
                .trim();
            let chunk_size = usize::from_str_radix(size_str, 16).unwrap_or(0);
            idx += rel_crlf + 2;
            if chunk_size == 0 {
                break;
            }
            let end = (idx + chunk_size).min(body_bytes.len());
            decoded.extend_from_slice(&body_bytes[idx..end]);
            idx = (end + 2).min(body_bytes.len());
        }
        String::from_utf8_lossy(&decoded).to_string()
    } else {
        String::from_utf8_lossy(body_bytes).to_string()
    };

    Some(body)
}

// 18. 透過標準 /sdapi/v1/progress 讀取生成進度與即時預覽圖
#[tauri::command]
async fn fetch_webui_progress(port: Option<u16>, _id_live_preview: Option<i32>) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use std::io::{Read, Write};
        use std::net::{SocketAddr, TcpStream};

        let target_port = port.unwrap_or(7860);
        let addr: SocketAddr = format!("127.0.0.1:{}", target_port).parse().ok()?;

        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(250)).ok()?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));

        let api_req = format!(
            "GET /sdapi/v1/progress?skip_current_image=false HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            target_port
        );
        stream.write_all(api_req.as_bytes()).ok()?;

        let mut buf = Vec::with_capacity(65536);
        stream.read_to_end(&mut buf).ok()?;

        let body = decode_http_response(&buf)?;
        if body.trim().starts_with('{') {
            Some(body)
        } else {
            None
        }
    })
    .await
    .map_err(|e| format!("查詢生成進度失敗: {}", e))
}

// 19. 通用 WebUI API 代理（免除 CORS 限制，支援切換模型、txt2img 生成、中斷與跳過）
#[tauri::command]
async fn webui_api_request(
    port: Option<u16>,
    method: String,
    endpoint: String,
    body: Option<String>,
    timeout_secs: Option<u64>,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use std::io::{Read, Write};
        use std::net::{SocketAddr, TcpStream};

        let target_port = port.unwrap_or(7860);
        let addr: SocketAddr = format!("127.0.0.1:{}", target_port)
            .parse()
            .map_err(|e| format!("無效的連線位址: {}", e))?;

        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(800))
            .map_err(|e| format!("無法連線至 WebUI ({}): {}", target_port, e))?;

        let read_timeout = Duration::from_secs(timeout_secs.unwrap_or(300));
        let _ = stream.set_read_timeout(Some(read_timeout));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

        let clean_method = method.trim().to_uppercase();
        let clean_ep = if endpoint.starts_with('/') {
            endpoint
        } else {
            format!("/{}", endpoint)
        };

        let raw_req = if let Some(payload) = body {
            let bytes = payload.as_bytes();
            format!(
                "{} {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                clean_method, clean_ep, target_port, bytes.len(), payload
            )
        } else {
            format!(
                "{} {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                clean_method, clean_ep, target_port
            )
        };

        stream
            .write_all(raw_req.as_bytes())
            .map_err(|e| format!("傳送 API 請求失敗: {}", e))?;

        let mut buf = Vec::with_capacity(65536);
        stream
            .read_to_end(&mut buf)
            .map_err(|e| format!("讀取 API 回應失敗: {}", e))?;

        decode_http_response(&buf).ok_or_else(|| "WebUI 回傳非 200 狀態或無效回應".to_string())
    })
    .await
    .map_err(|e| format!("執行 WebUI API 失敗: {}", e))?
}

// 20. 將選定的 Config-Preset 數值直接寫入 WebUI 的 ui-config.json（開啟或重載網頁即自動套用）
#[tauri::command]
#[allow(non_snake_case)]
fn apply_preset_to_webui_files(
    batPath: String,
    mode: String,
    presetName: String,
    presetValuesJson: String,
) -> Result<(), String> {
    let bat = Path::new(&batPath);
    let webui_dir = bat
        .parent()
        .ok_or_else(|| "無法取得 WebUI 根目錄".to_string())?;
    let ui_config_path = webui_dir.join("ui-config.json");

    let mut ui_cfg: serde_json::Value = if ui_config_path.exists() {
        let raw = fs::read_to_string(&ui_config_path)
            .map_err(|e| format!("讀取 ui-config.json 失敗: {}", e))?;
        serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };

    let preset_map: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&presetValuesJson)
            .map_err(|e| format!("解析預設集 JSON 失敗: {}", e))?;

    if let Some(obj) = ui_cfg.as_object_mut() {
        for (k, v) in preset_map {
            obj.insert(k, v);
        }
        let dropdown_key = format!("customscript/config_presets.py/{}/Preset/value", mode);
        obj.insert(dropdown_key, serde_json::Value::String(presetName));
    }

    let formatted = serde_json::to_string_pretty(&ui_cfg)
        .map_err(|e| format!("序列化 ui-config.json 失敗: {}", e))?;
    fs::write(&ui_config_path, formatted)
        .map_err(|e| format!("寫入 ui-config.json 失敗: {}", e))?;

    Ok(())
}

// 21. 讀取 WebUI 根目錄的 ui-config.json 內容（供前端自動載入 txt2img 正反向提示詞）
#[tauri::command]
#[allow(non_snake_case)]
fn read_webui_ui_config(batPath: String) -> Result<String, String> {
    let bat = Path::new(&batPath);
    let webui_dir = bat
        .parent()
        .ok_or_else(|| "無法取得 WebUI 根目錄".to_string())?;
    let ui_config_path = webui_dir.join("ui-config.json");

    if !ui_config_path.exists() {
        return Ok("{}".to_string());
    }

    fs::read_to_string(&ui_config_path)
        .map_err(|e| format!("讀取 ui-config.json 失敗: {}", e))
}


// 22. 掃描本機模型 SHA256 並向 Civitai API 下載缺失的 .civitai.info 與預覽圖（等同 Civitai Helper Scan Model）
#[derive(Serialize, Clone)]
pub struct CivitaiScanSummary {
    pub scanned: usize,
    pub updated: usize,
    pub skipped: usize,
    pub failed: usize,
}

fn sha256_file_hex(path: &Path) -> Result<String, String> {
    // 內建純 Rust 串流式 SHA-256 實作（不需額外 Cargo 依賴，支援大型模型檔案低記憶體串流計算）
    use std::io::Read;
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];

    let mut file = fs::File::open(path).map_err(|e| format!("開啟模型檔案失敗: {}", e))?;
    let mut total_bits: u64 = 0;
    let mut rem = Vec::with_capacity(64);
    let mut read_buf = vec![0u8; 1024 * 1024]; // 1MB 串流緩衝

    let compress_block = |state: &mut [u32; 8], block: &[u8]| {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(hh);
    };

    loop {
        let n = file.read(&mut read_buf).map_err(|e| format!("讀取模型串流失敗: {}", e))?;
        if n == 0 {
            break;
        }
        total_bits = total_bits.wrapping_add((n as u64) * 8);
        let mut slice = &read_buf[..n];
        if !rem.is_empty() {
            let need = 64 - rem.len();
            if slice.len() >= need {
                rem.extend_from_slice(&slice[..need]);
                compress_block(&mut h, &rem);
                rem.clear();
                slice = &slice[need..];
            } else {
                rem.extend_from_slice(slice);
                continue;
            }
        }
        while slice.len() >= 64 {
            compress_block(&mut h, &slice[..64]);
            slice = &slice[64..];
        }
        if !slice.is_empty() {
            rem.extend_from_slice(slice);
        }
    }

    rem.push(0x80);
    while (rem.len() % 64) != 56 {
        rem.push(0x00);
    }
    rem.extend_from_slice(&total_bits.to_be_bytes());
    for chunk in rem.chunks_exact(64) {
        compress_block(&mut h, chunk);
    }

    Ok(format!(
        "{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
        h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]
    ))
}

#[tauri::command]
#[allow(non_snake_case)]
async fn scan_civitai_models(
    app: AppHandle,
    modelsDir: String,
    filterType: Option<String>,
    subFolder: Option<String>,
) -> Result<CivitaiScanSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let base = Path::new(&modelsDir);
        if !base.exists() {
            return Err(format!("找不到模型目錄: {}", modelsDir));
        }

        let _ = (filterType, subFolder);
        let target_dir = base.to_path_buf();

        let valid_exts = ["safetensors", "ckpt", "pt", "pth", "bin", "gguf"];
        let img_exts = ["png", "jpg", "jpeg", "webp"];
        let mut files: Vec<PathBuf> = Vec::new();

        fn collect_model_files(dir: &Path, valid_exts: &[&str], out: &mut Vec<PathBuf>) {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        collect_model_files(&p, valid_exts, out);
                    } else if p.is_file() {
                        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                            if valid_exts.contains(&ext.to_lowercase().as_str()) {
                                out.push(p);
                            }
                        }
                    }
                }
            }
        }

        collect_model_files(&target_dir, &valid_exts, &mut files);
        files.sort();

        let total = files.len();
        let _ = app.emit(
            "webui-log",
            format!("[Civitai Helper] 開始掃描模型資訊與縮圖，目標數量：{} 個檔案...", total),
        );

        let mut summary = CivitaiScanSummary {
            scanned: 0,
            updated: 0,
            skipped: 0,
            failed: 0,
        };

        for (idx, model_path) in files.iter().enumerate() {
            let parent = model_path.parent().unwrap_or(base);
            let stem = model_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("model");
            let file_name = model_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("model");

            let info_path = parent.join(format!("{}.civitai.info", stem));
            let has_info = info_path.exists();
            let mut has_preview = false;
            for ext in img_exts {
                if parent.join(format!("{}.{}", stem, ext)).exists()
                    || parent.join(format!("{}.preview.{}", stem, ext)).exists()
                {
                    has_preview = true;
                    break;
                }
            }

            if has_info && has_preview {
                summary.skipped += 1;
                continue;
            }

            summary.scanned += 1;
            let _ = app.emit(
                "webui-log",
                format!(
                    "[Civitai Helper] ({}/{}) 正在計算 SHA256：{}",
                    idx + 1,
                    total,
                    file_name
                ),
            );

            let hash = match sha256_file_hex(model_path) {
                Ok(h) => h,
                Err(e) => {
                    summary.failed += 1;
                    let _ = app.emit(
                        "webui-log",
                        format!("[Civitai Helper] 計算雜湊失敗 ({}): {}", file_name, e),
                    );
                    continue;
                }
            };

            let _ = app.emit(
                "webui-log",
                format!(
                    "[Civitai Helper] 查詢 Civitai API (SHA256: {}...) -> {}",
                    &hash[..12],
                    file_name
                ),
            );

            // 透過 PowerShell TLS 1.2 呼叫 Civitai API 並下載首張預覽圖
            let info_str = info_path.to_string_lossy().replace('\'', "''");
            let parent_str = parent.to_string_lossy().replace('\'', "''");
            let stem_str = stem.replace('\'', "''");
            let ps_script = format!(
                r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$headers = @{{ 'User-Agent' = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) SD-WebUI-Civitai-Helper' }}
$url = 'https://civitai.com/api/v1/model-versions/by-hash/{}'

function Fetch-CivitaiJson([string]$targetUrl) {{
    try {{
        return Invoke-RestMethod -Uri $targetUrl -Headers $headers -TimeoutSec 25
    }} catch {{
        $exMsg = $_.Exception.Message
        if ($exMsg -match '404') {{ throw 'HTTP_404' }}
        # 備援方案 1：改用 .NET HttpClient（支援系統代理伺服器與較佳 TLS 協商）
        try {{
            $handler = New-Object System.Net.Http.HttpClientHandler
            $handler.UseProxy = $true
            $handler.Proxy = [System.Net.WebRequest]::GetSystemWebProxy()
            $handler.Proxy.Credentials = [System.Net.CredentialCache]::DefaultCredentials
            $client = New-Object System.Net.Http.HttpClient($handler)
            $client.Timeout = [TimeSpan]::FromSeconds(25)
            $client.DefaultRequestHeaders.UserAgent.ParseAdd('SD-WebUI-Civitai-Helper')
            $rawText = $client.GetStringAsync($targetUrl).GetAwaiter().GetResult()
            if ($rawText) {{ return ($rawText | ConvertFrom-Json) }}
        }} catch {{}}
        # 備援方案 2：呼叫 Windows 內建 curl.exe
        try {{
            $curlRaw = & curl.exe -sL --max-time 25 -A 'SD-WebUI-Civitai-Helper' $targetUrl
            if ($curlRaw -and $curlRaw.Trim().StartsWith('{{')) {{
                return ($curlRaw | ConvertFrom-Json)
            }}
        }} catch {{}}
        throw $exMsg
    }}
}}

function Download-CivitaiPreview([string]$imgUrl, [string]$outImg) {{
    try {{
        Invoke-WebRequest -Uri $imgUrl -Headers $headers -OutFile $outImg -TimeoutSec 30
        return $true
    }} catch {{
        try {{
            & curl.exe -sL --max-time 30 -A 'SD-WebUI-Civitai-Helper' -o $outImg $imgUrl
            if ((Test-Path $outImg) -and ((Get-Item $outImg).Length -gt 0)) {{ return $true }}
        }} catch {{}}
        return $false
    }}
}}

try {{
    $resp = Fetch-CivitaiJson -targetUrl $url
    if (-not $resp) {{ Write-Output 'NOT_FOUND'; exit 0 }}
    $trained = ''
    if ($resp.trainedWords) {{ $trained = ($resp.trainedWords -join ', ') }}
    $resp | Add-Member -NotePropertyName 'activation text' -NotePropertyValue $trained -Force
    $jsonOut = $resp | ConvertTo-Json -Depth 12
    [System.IO.File]::WriteAllText('{}', $jsonOut, [System.Text.UTF8Encoding]::new($false))
    $imgUrl = $null
    if ($resp.images -and $resp.images.Count -gt 0) {{
        foreach ($im in $resp.images) {{
            if ($im.url -and ($im.type -eq 'image' -or $im.url -notmatch '\.(mp4|webm)(\?|$)')) {{
                $imgUrl = $im.url
                break
            }}
        }}
        if (-not $imgUrl) {{ $imgUrl = $resp.images[0].url }}
    }}
    if ($imgUrl) {{
        $ext = 'png'
        if ($imgUrl -match '\.(jpg|jpeg|webp|png)(\?|$)') {{ $ext = $Matches[1].ToLower() }}
        $outImg = Join-Path '{}' ('{}.preview.' + $ext)
        if (Download-CivitaiPreview -imgUrl $imgUrl -outImg $outImg) {{
            Write-Output ('OK|' + $outImg)
        }} else {{
            Write-Output 'OK_INFO_ONLY_IMG_ERR'
        }}
    }} else {{
        Write-Output 'OK_NO_IMG'
    }}
}} catch {{
    $msg = $_.Exception.Message
    if (-not $msg) {{ $msg = [string]$_ }}
    if ($msg -match 'HTTP_404' -or $msg -match '404') {{
        Write-Output 'NOT_FOUND'
    }} else {{
        $dnsOk = $false
        try {{
            $null = [System.Net.Dns]::GetHostAddresses('civitai.com')
            $dnsOk = $true
        }} catch {{}}
        if (-not $dnsOk) {{
            Write-Output ('ERR|DNS 無法解析 civitai.com（請檢查網路連線、VPN／Proxy 或改用 Cloudflare DNS 1.1.1.1 / Google DNS 8.8.8.8）：' + $msg)
        }} else {{
            Write-Output ('ERR|' + $msg)
        }}
    }}
}}
"#,
                hash, info_str, parent_str, stem_str
            );

            let out = Command::new("powershell")
                .args(["-NoProfile", "-Command", &ps_script])
                .creation_flags(CREATE_NO_WINDOW)
                .output();

            match out {
                Ok(o) => {
                    let stdout = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    if stdout.starts_with("OK|") {
                        summary.updated += 1;
                        let saved_img = stdout.trim_start_matches("OK|");
                        let _ = app.emit(
                            "webui-log",
                            format!(
                                "[Civitai Helper] 已下載中繼資料與縮圖：{} -> {}",
                                file_name, saved_img
                            ),
                        );
                    } else if stdout == "OK_NO_IMG" {
                        summary.updated += 1;
                        let _ = app.emit(
                            "webui-log",
                            format!(
                                "[Civitai Helper] 已寫入 .civitai.info（Civitai 無預覽圖）：{}",
                                file_name
                            ),
                        );
                    } else if stdout == "NOT_FOUND" {
                        summary.failed += 1;
                        let _ = app.emit(
                            "webui-log",
                            format!(
                                "[Civitai Helper] Civitai 找不到此雜湊值（可能是自融或私有模型）：{}",
                                file_name
                            ),
                        );
                    } else {
                        summary.failed += 1;
                        let _ = app.emit(
                            "webui-log",
                            format!("[Civitai Helper] 查詢異常 ({}): {}", file_name, stdout),
                        );
                    }
                }
                Err(e) => {
                    summary.failed += 1;
                    let _ = app.emit(
                        "webui-log",
                        format!("[Civitai Helper] 執行查詢程序失敗 ({}): {}", file_name, e),
                    );
                }
            }

            // 適度間隔避免觸發 Civitai API 連線限流
            thread::sleep(Duration::from_millis(350));
        }

        let _ = app.emit(
            "webui-log",
            format!(
                "[Civitai Helper] 掃描完成！更新 {} 個、略過 {} 個（已有資訊與縮圖）、未匹配/失敗 {} 個。",
                summary.updated, summary.skipped, summary.failed
            ),
        );

        Ok(summary)
    })
    .await
    .map_err(|e| format!("Civitai 掃描執行失敗: {}", e))?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(WebUiProcessState {
            child: Mutex::new(None),
        })
        .manage(OutputWatcherState {
            stop_event: Mutex::new(None),
        })
        .invoke_handler(tauri::generate_handler![
            load_launcher_config,
            save_launcher_config,
            resolve_webui_paths,
            pick_root_folder,
            pick_folder_path,
            pick_file_path,
            scan_local_models,
            scan_wildcards,
            save_wildcard_file,
            scan_extensions,
            git_pull_dir,
            start_webui,
            stop_webui,
            open_folder,
            open_url,
            read_text_file,
            load_commandline_args,
            save_commandline_args,
            get_latest_output_image,
            list_output_images,
            watch_output_folder,
            stop_output_watcher,
            read_image_base64,
            get_system_metrics,
            fetch_webui_progress,
            webui_api_request,
            apply_preset_to_webui_files,
            read_webui_ui_config,
            scan_civitai_models
        ])
        .on_window_event(|window, event| {
            if matches!(event, tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed) {
                let app_handle = window.app_handle().clone();
                let state = window.state::<WebUiProcessState>();
                let _ = stop_webui(app_handle, state);
                let watcher_state = window.state::<OutputWatcherState>();
                let _ = stop_output_watcher(watcher_state);

                let app = window.app_handle();
                if let Ok(cfg_path) = get_config_file_path(&app) {
                    if let Ok(raw) = fs::read_to_string(&cfg_path) {
                        if let Ok(cfg) = serde_json::from_str::<LauncherConfig>(&raw) {
                            let bat = cfg.bat_path.trim();
                            if !bat.is_empty() {
                                if let Some(dir) = Path::new(bat).parent() {
                                    let dir_str = dir.to_string_lossy().replace('\'', "''");
                                    let ps_kill = format!(
                                        r#"$targetDir = '{}'.ToLower(); Get-CimInstance Win32_Process | Where-Object {{ ($_.Name -eq 'python.exe' -or $_.Name -eq 'python3.exe' -or $_.Name -eq 'cmd.exe') -and ($_.CommandLine -and $_.CommandLine.ToLower().Contains($targetDir)) }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}"#,
                                        dir_str
                                    );
                                    let _ = Command::new("powershell")
                                        .args(["-NoProfile", "-Command", &ps_kill])
                                        .creation_flags(CREATE_NO_WINDOW)
                                        .output();
                                }
                            }
                        }
                    }
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}