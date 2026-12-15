use crate::types::{DeleteMode, RiskLevel, RuleDescriptor};
use std::path::{Path, PathBuf};
use windows::Win32::UI::Shell::{
    FOLDERID_Downloads, SHGetKnownFolderPath, SHQueryRecycleBinW, KF_FLAG_DEFAULT, SHQUERYRBINFO,
};

pub fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub fn user_profile() -> PathBuf {
    env_path("USERPROFILE")
        .or_else(|| env_path("HOME"))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn local_appdata() -> PathBuf {
    env_path("LOCALAPPDATA").unwrap_or_else(|| user_profile().join("AppData").join("Local"))
}

pub fn appdata() -> PathBuf {
    env_path("APPDATA").unwrap_or_else(|| user_profile().join("AppData").join("Roaming"))
}

pub fn downloads_dir() -> PathBuf {
    unsafe {
        if let Ok(pwstr) = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None) {
            let s = pwstr.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.as_ptr() as *const _));
            if !s.is_empty() {
                return PathBuf::from(s);
            }
        }
    }
    user_profile().join("Downloads")
}

pub fn query_recycle_bin() -> (u64, usize) {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    unsafe {
        if SHQueryRecycleBinW(None, &mut info).is_ok() {
            (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as usize)
        } else {
            (0, 0)
        }
    }
}

#[derive(Debug, Clone)]
pub enum RuleMatcher {
    AllFiles,
    OlderThanHours(i64),
    FileNameGlob { prefix: &'static str, suffix: &'static str },
    CondaArchivesOnly,
    InstallersOlderThanDays(i64),
    RecycleBin,
}

#[derive(Debug, Clone)]
pub struct RuleDef {
    pub id: &'static str,
    pub category: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub delete_mode: DeleteMode,
    pub risk: RiskLevel,
    pub default_checked: bool,
    pub roots: Vec<PathBuf>,
    pub matcher: RuleMatcher,
    pub top_level_only: bool,
    pub check_admin: bool,
}

fn browser_profile_cache_roots(user_data_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(user_data_dir) else {
        return out;
    };
    for ent in entries.flatten() {
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        if name == "Default" || name.starts_with("Profile ") || name == "Guest Profile" {
            for sub in ["Cache", "Code Cache", "GPUCache"] {
                let p = ent.path().join(sub);
                if p.exists() {
                    out.push(p);
                }
            }
        }
    }
    out
}

pub fn build_rules() -> Vec<RuleDef> {
    let local = local_appdata();
    let home = user_profile();
    let temp_user = env_path("TEMP").unwrap_or_else(|| local.join("Temp"));
    let sys_root = env_path("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows"));

    let pip_dir = env_path("PIP_CACHE_DIR").unwrap_or_else(|| local.join("pip").join("Cache"));
    let uv_dir = env_path("UV_CACHE_DIR").unwrap_or_else(|| local.join("uv").join("cache"));
    let conda_dirs: Vec<PathBuf> = if let Some(v) = std::env::var_os("CONDA_PKGS_DIRS") {
        std::env::split_paths(&v).collect()
    } else {
        vec![home.join(".conda").join("pkgs"), local.join("conda").join("conda").join("pkgs")]
    };
    let npm_dir = env_path("npm_config_cache")
        .map(|p| p.join("_cacache"))
        .unwrap_or_else(|| local.join("npm-cache").join("_cacache"));
    let pnpm_dir = env_path("PNPM_HOME")
        .map(|p| p.join("store"))
        .unwrap_or_else(|| local.join("pnpm").join("store"));
    let yarn_dir = env_path("YARN_CACHE_FOLDER").unwrap_or_else(|| local.join("Yarn").join("Cache"));
    let gradle_dir = env_path("GRADLE_USER_HOME")
        .map(|p| p.join("caches"))
        .unwrap_or_else(|| home.join(".gradle").join("caches"));
    let maven_dir = home.join(".m2").join("repository");
    let nuget_http_dir = local.join("NuGet").join("v3-cache");
    let nuget_pkg_dir = env_path("NUGET_PACKAGES").unwrap_or_else(|| home.join(".nuget").join("packages"));
    let cargo_home = env_path("CARGO_HOME").unwrap_or_else(|| home.join(".cargo"));
    let go_dir = env_path("GOCACHE").unwrap_or_else(|| local.join("go-build"));

    let chrome_ud = local.join("Google").join("Chrome").join("User Data");
    let edge_ud = local.join("Microsoft").join("Edge").join("User Data");

    vec![
        RuleDef {
            id: "temp.user",
            category: "temp",
            title: "用户临时文件",
            description: "系统和软件运行产生的临时文件（仅清理 24 小时前的文件）",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![temp_user],
            matcher: RuleMatcher::OlderThanHours(24),
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "temp.windows",
            category: "temp",
            title: "Windows 临时文件",
            description: "系统级临时目录（仅清理 24 小时前的文件，部分目录需要管理员权限）",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![sys_root.join("Temp")],
            matcher: RuleMatcher::OlderThanHours(24),
            top_level_only: false,
            check_admin: true,
        },
        RuleDef {
            id: "temp.thumbcache",
            category: "temp",
            title: "缩略图与图标缓存",
            description: "资源管理器缩略图缓存，删除后浏览文件夹时会自动重建",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![local.join("Microsoft").join("Windows").join("Explorer")],
            matcher: RuleMatcher::FileNameGlob { prefix: "thumbcache_", suffix: ".db" },
            top_level_only: true,
            check_admin: false,
        },
        RuleDef {
            id: "temp.crashdumps",
            category: "temp",
            title: "程序崩溃转储",
            description: "软件崩溃时留下的内存转储文件，通常用于排错，可直接清理",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![local.join("CrashDumps")],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "temp.wer",
            category: "temp",
            title: "Windows 错误报告",
            description: "系统收集的应用错误报告归档，不影响软件运行",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![
                local.join("Microsoft").join("Windows").join("WER").join("ReportArchive"),
                local.join("Microsoft").join("Windows").join("WER").join("ReportQueue"),
            ],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "dev.pip",
            category: "dev",
            title: "pip 下载缓存",
            description: "pip 装包时留下的安装包副本，删了以后再装同一个包会重新下载",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![pip_dir],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "dev.uv",
            category: "dev",
            title: "uv 缓存",
            description: "uv 包管理器的下载与构建缓存，删后下次需要时会重新下载",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![uv_dir],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "dev.conda",
            category: "dev",
            title: "Conda 安装包压缩缓存",
            description: "仅清理 .tar.bz2 / .conda 压缩包，不碰已解压的包目录",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: conda_dirs,
            matcher: RuleMatcher::CondaArchivesOnly,
            top_level_only: true,
            check_admin: false,
        },
        RuleDef {
            id: "dev.npm",
            category: "dev",
            title: "npm 缓存",
            description: "npm 安装依赖时保存的 tarball 缓存，删后下次安装会重新拉取",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![npm_dir],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "dev.pnpm",
            category: "dev",
            title: "pnpm 全局存储",
            description: "pnpm 的内容寻址包仓库，删了之后所有项目下次 install 都要重新下载",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: false,
            roots: vec![pnpm_dir],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "dev.yarn",
            category: "dev",
            title: "Yarn 缓存",
            description: "Yarn 离线镜像与压缩包缓存，可安全清理",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![yarn_dir],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "dev.gradle",
            category: "dev",
            title: "Gradle 缓存",
            description: "Gradle 下载的依赖与构建缓存，删后下次构建会重新拉取",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![gradle_dir],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "dev.maven",
            category: "dev",
            title: "Maven 本地仓库",
            description: "本地 .m2 仓库，可能包含手动 install 的私有包，请确认后再清理",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: false,
            roots: vec![maven_dir],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "dev.nuget-http",
            category: "dev",
            title: "NuGet HTTP 缓存",
            description: "NuGet 请求元数据的 HTTP 缓存，可安全清理",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![nuget_http_dir],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "dev.nuget-packages",
            category: "dev",
            title: "NuGet 全局包目录",
            description: "已下载的 NuGet 包缓存，删后 .NET 项目还原需重新下载",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: false,
            roots: vec![nuget_pkg_dir],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "dev.cargo",
            category: "dev",
            title: "Cargo 注册表与 Git 检出缓存",
            description: "Rust crate 压缩包、解压源码和 git 检出缓存，可安全清理",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![
                cargo_home.join("registry").join("cache"),
                cargo_home.join("registry").join("src"),
                cargo_home.join("git").join("checkouts"),
            ],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "dev.go",
            category: "dev",
            title: "Go 构建缓存",
            description: "Go 编译中间结果缓存，删后下次 go build 会重新编译",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: vec![go_dir],
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "browser.chrome",
            category: "browser",
            title: "Chrome 缓存",
            description: "网页图片与脚本缓存（绝不碰 Cookie、历史记录与密码）",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: browser_profile_cache_roots(&chrome_ud),
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "browser.edge",
            category: "browser",
            title: "Edge 缓存",
            description: "网页图片与脚本缓存（绝不碰 Cookie、历史记录与密码）",
            delete_mode: DeleteMode::Permanent,
            risk: RiskLevel::Safe,
            default_checked: true,
            roots: browser_profile_cache_roots(&edge_ud),
            matcher: RuleMatcher::AllFiles,
            top_level_only: false,
            check_admin: false,
        },
        RuleDef {
            id: "recycle.bin",
            category: "confirm",
            title: "回收站",
            description: "清空后文件将永久丢失，无法再从回收站恢复",
            delete_mode: DeleteMode::EmptyRecycle,
            risk: RiskLevel::Confirm,
            default_checked: false,
            roots: Vec::new(),
            matcher: RuleMatcher::RecycleBin,
            top_level_only: true,
            check_admin: false,
        },
        RuleDef {
            id: "downloads.installers",
            category: "confirm",
            title: "下载里的旧安装包",
            description: "下载目录中超过 30 天未动过的 .exe/.msi/.zip/.7z/.rar/.iso 文件（移入回收站）",
            delete_mode: DeleteMode::Recycle,
            risk: RiskLevel::Confirm,
            default_checked: false,
            roots: vec![downloads_dir()],
            matcher: RuleMatcher::InstallersOlderThanDays(30),
            top_level_only: false,
            check_admin: false,
        },
    ]
}

pub fn describe_rules() -> Vec<RuleDescriptor> {
    build_rules()
        .into_iter()
        .map(|r| {
            let (requires_admin, available) = if matches!(r.matcher, RuleMatcher::RecycleBin) {
                (false, true)
            } else if r.roots.is_empty() {
                (false, false)
            } else if r.check_admin {
                let any_readable = r.roots.iter().any(|p| p.exists() && std::fs::read_dir(p).is_ok());
                (!any_readable && r.roots.iter().any(|p| p.exists()), any_readable)
            } else {
                (false, r.roots.iter().any(|p| p.exists()))
            };
            RuleDescriptor {
                id: r.id.to_string(),
                category: r.category.to_string(),
                title: r.title.to_string(),
                description: r.description.to_string(),
                delete_mode: r.delete_mode,
                risk: r.risk,
                default_checked: r.default_checked,
                requires_admin,
                available,
            }
        })
        .collect()
}
