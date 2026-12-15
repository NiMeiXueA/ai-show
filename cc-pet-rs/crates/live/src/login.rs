use crate::quota::{
    fetch_claude_oauth_quota, fetch_json_with_timeout, fetch_zhipu_quota, sync_agy_quota_via_cli,
    LiveState,
};
use base64::Engine;
use cc_pet_sources::{
    provider_db_path, detect_live_quota_kind, extract_provider_api_info,
    get_agy_executable_candidates, open_read_only_db, read_agy_statusline_quota,
    read_claude_credentials, read_codex_auth_token,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

const HOUR_MS: i64 = 3600 * 1000;

fn status_label(status: &str) -> &'static str {
    match status {
        "ok" => "正常",
        "warn" => "需注意",
        "error" => "失效",
        "missing" => "未登录",
        "unknown" => "无法校验",
        _ => "无法校验",
    }
}

fn status_order(status: &str) -> i32 {
    match status {
        "error" => 0,
        "missing" => 1,
        "warn" => 2,
        "ok" => 3,
        _ => 4,
    }
}

fn age_text(ms: i64) -> String {
    let abs = ms.abs();
    let m = ((abs as f64) / 60000.0).round() as i64;
    if m < 60 {
        format!("{m} 分钟")
    } else if m < 1440 {
        format!("{:.1} 小时", abs as f64 / 3_600_000.0)
    } else {
        format!("{:.1} 天", abs as f64 / 86_400_000.0)
    }
}

fn decode_jwt_payload(token: &str) -> Option<Value> {
    let part = token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(part.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice(&decoded).ok()
}

#[derive(Clone)]
struct ProvInfo {
    id: String,
    app_type: String,
    name: String,
    is_current: bool,
    host: String,
    has_key: bool,
    kind: Option<String>,
    api_key: String,
    base_url: String,
}

struct ProvidersSnapshot {
    by_app: HashMap<String, ProvInfo>,
    all: Vec<ProvInfo>,
}

fn read_current_providers() -> ProvidersSnapshot {
    let mut snap = ProvidersSnapshot {
        by_app: HashMap::new(),
        all: Vec::new(),
    };
    let db_path = provider_db_path();
    if !db_path.exists() {
        return snap;
    }
    let Ok(conn) = open_read_only_db(&db_path) else {
        return snap;
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, app_type, name, category, is_current, settings_config FROM providers",
    ) else {
        return snap;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<i64>>(4)?.unwrap_or(0) != 0,
            r.get::<_, Option<String>>(5)?,
        ))
    }) else {
        return snap;
    };

    for (id, app_type, name, category, is_current, settings_config) in rows.flatten() {
        let (base_url, api_key) = extract_provider_api_info(settings_config.as_deref());
        let host = if !base_url.is_empty() {
            url::Url::parse(&base_url)
                .ok()
                .and_then(|u| u.host_str().map(|h| {
                    if let Some(p) = u.port() {
                        format!("{h}:{p}")
                    } else {
                        h.to_string()
                    }
                }))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let kind = detect_live_quota_kind(&id, &app_type, &name, category.as_deref(), settings_config.as_deref());
        let info = ProvInfo {
            id,
            app_type: app_type.clone(),
            name,
            is_current,
            host,
            has_key: !api_key.is_empty(),
            kind,
            api_key,
            base_url,
        };
        if info.is_current {
            snap.by_app.insert(app_type, info.clone());
        }
        snap.all.push(info);
    }
    snap
}

fn make_result(
    id: &str,
    name: &str,
    app_type: &str,
    in_use: bool,
    status: &str,
    status_text: String,
    details: Vec<String>,
    hint: &str,
    verified_online: bool,
) -> Value {
    json!({
        "id": id,
        "name": name,
        "appType": app_type,
        "inUse": in_use,
        "status": status,
        "statusLabel": status_label(status),
        "statusText": status_text,
        "details": details,
        "hint": hint,
        "verifiedOnline": verified_online,
    })
}

async fn check_claude(live: &LiveState, deep: bool, providers: &ProvidersSnapshot) -> Value {
    let current = providers.by_app.get("claude");
    let uses_relay = current.is_some_and(|p| p.has_key);
    let in_use = !uses_relay;
    let relay_note = current
        .filter(|p| p.has_key)
        .map(|p| format!("CC Pet 当前让 Claude Code 走「{}」，这个登录暂时用不到", p.name));

    let cred = read_claude_credentials();
    let has_tok = cred
        .as_ref()
        .is_some_and(|c| c.access_token.is_some() || c.refresh_token.is_some());
    if !has_tok {
        let mut details = Vec::new();
        if let Some(rn) = relay_note {
            details.push(rn);
        }
        details.push("本机没有找到 Claude 的登录记录（~/.claude/.credentials.json）".to_string());
        return make_result(
            "claude-code",
            "Claude Code · Anthropic 订阅",
            "claude",
            in_use,
            if uses_relay { "unknown" } else { "missing" },
            "未找到 Anthropic 订阅登录".to_string(),
            details,
            "运行 claude，输入 /login，用 Pro/Max 账号登录",
            false,
        );
    }

    let cred = cred.unwrap();
    let mut details = Vec::new();
    if let Some(rn) = relay_note {
        details.push(rn);
    }
    if let Some(st) = &cred.subscription_type {
        details.push(format!("套餐: {st}"));
    }

    let now = chrono::Utc::now().timestamp_millis();
    let token_fresh = cred.expires_at.is_none_or(|e| e == 0 || e > now);
    if deep && token_fresh {
        match fetch_claude_oauth_quota(live).await {
            Ok(usage) => {
                let plan = usage
                    .get("planLevel")
                    .and_then(|v| v.as_str())
                    .map(|p| format!(" · {p}"))
                    .unwrap_or_default();
                return make_result(
                    "claude-code",
                    "Claude Code · Anthropic 订阅",
                    "claude",
                    in_use,
                    "ok",
                    format!("已登录 · 在线校验通过{plan}"),
                    details,
                    "",
                    true,
                );
            }
            Err(e) => {
                details.push(e);
                return make_result(
                    "claude-code",
                    "Claude Code · Anthropic 订阅",
                    "claude",
                    in_use,
                    "ok",
                    "已登录（暂未能在线校验）".to_string(),
                    details,
                    "",
                    true,
                );
            }
        }
    }

    make_result(
        "claude-code",
        "Claude Code · Anthropic 订阅",
        "claude",
        in_use,
        "ok",
        "已登录".to_string(),
        details,
        "",
        false,
    )
}

async fn check_codex(live: &LiveState, deep: bool, providers: &ProvidersSnapshot) -> Value {
    let current = providers.by_app.get("codex");
    let uses_relay = current.is_some_and(|p| p.has_key);
    let in_use = !uses_relay;
    let relay_note = current
        .filter(|p| p.has_key)
        .map(|p| format!("CC Pet 当前让 Codex 走「{}」，这个登录暂时用不到", p.name));

    let auth = read_codex_auth_token();
    let Some(auth) = auth else {
        let mut details = Vec::new();
        if let Some(rn) = relay_note {
            details.push(rn);
        }
        details.push("本机没有找到 Codex 的登录记录（~/.codex/auth.json）".to_string());
        return make_result(
            "codex",
            "Codex · ChatGPT 订阅",
            "codex",
            in_use,
            if uses_relay { "unknown" } else { "missing" },
            "未找到 ChatGPT 登录".to_string(),
            details,
            "运行 codex login 登录 Codex",
            false,
        );
    };

    let mut details = Vec::new();
    if let Some(rn) = relay_note {
        details.push(rn);
    }
    let claims = decode_jwt_payload(&auth.token);
    let plan = claims
        .as_ref()
        .and_then(|c| c.get("https://api.openai.com/auth"))
        .and_then(|a| a.get("chatgpt_plan_type"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    if let Some(ref p) = plan {
        details.push(format!("套餐: {p}"));
    }

    if deep {
        let mut req = live
            .http
            .get("https://chatgpt.com/backend-api/wham/usage")
            .header("Authorization", format!("Bearer {}", auth.token))
            .header("Accept", "application/json")
            .header("User-Agent", "codex-cli");
        if let Some(aid) = &auth.account_id {
            req = req.header("ChatGPT-Account-Id", aid);
        }
        match fetch_json_with_timeout(&live.http, req, 10_000).await {
            Ok(res) if res.ok => {
                let live_plan = res
                    .json
                    .as_ref()
                    .and_then(|j| j.get("plan_type"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .or(plan);
                let suffix = live_plan.map(|p| format!(" · {p}")).unwrap_or_default();
                return make_result(
                    "codex",
                    "Codex · ChatGPT 订阅",
                    "codex",
                    in_use,
                    "ok",
                    format!("已登录 · 在线校验通过{suffix}"),
                    details,
                    "",
                    true,
                );
            }
            Ok(res) => {
                details.push(format!("HTTP {}", res.status));
                return make_result(
                    "codex",
                    "Codex · ChatGPT 订阅",
                    "codex",
                    in_use,
                    "ok",
                    "已登录（暂未能在线校验）".to_string(),
                    details,
                    "",
                    true,
                );
            }
            Err(e) => {
                details.push(e);
                return make_result(
                    "codex",
                    "Codex · ChatGPT 订阅",
                    "codex",
                    in_use,
                    "ok",
                    "已登录（暂未能在线校验）".to_string(),
                    details,
                    "",
                    true,
                );
            }
        }
    }

    make_result(
        "codex",
        "Codex · ChatGPT 订阅",
        "codex",
        in_use,
        "ok",
        "已登录".to_string(),
        details,
        "",
        false,
    )
}

fn find_agy_cli() -> Option<String> {
    let candidates: Vec<String> = get_agy_executable_candidates()
        .into_iter()
        .filter(|c| c != "agy")
        .collect();
    if let Some(first) = candidates.into_iter().next() {
        return Some(first);
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for ext in ["agy.exe", "agy.cmd", "agy.bat", "agy"] {
            let full = dir.join(ext);
            if full.is_file() {
                return Some(full.to_string_lossy().to_string());
            }
        }
    }
    None
}

async fn check_antigravity(live: &LiveState, deep: bool) -> Value {
    let Some(cli) = find_agy_cli() else {
        return make_result(
            "agy",
            "Antigravity CLI",
            "agy",
            true,
            "missing",
            "未找到 agy 命令".to_string(),
            vec!["PATH 和默认安装目录里都没有 agy".to_string()],
            "安装 Antigravity CLI 并确认 agy 在 PATH 中",
            false,
        );
    };
    let mut details = vec![format!("agy: {cli}")];
    let snapshot = read_agy_statusline_quota();
    let now = chrono::Utc::now().timestamp_millis();
    if let Some(ref snap) = snapshot {
        if let Some(u_at) = snap.updated_at {
            details.push(format!("最近一次额度快照: {}前", age_text(now - u_at)));
        }
    }

    if deep {
        match sync_agy_quota_via_cli(live).await {
            Ok(usage) => {
                if let Some(st) = usage.get("summaryText").and_then(|v| v.as_str()) {
                    if !st.is_empty() {
                        details.push(st.to_string());
                    }
                }
                return make_result(
                    "agy",
                    "Antigravity CLI",
                    "agy",
                    true,
                    "ok",
                    "在线校验通过".to_string(),
                    details,
                    "",
                    true,
                );
            }
            Err(msg) => {
                let lower = msg.to_ascii_lowercase();
                let not_logged_in = msg.contains("登录")
                    || lower.contains("login")
                    || lower.contains("auth")
                    || msg.contains("未返回有效额度");
                details.push(msg);
                return make_result(
                    "agy",
                    "Antigravity CLI",
                    "agy",
                    true,
                    if not_logged_in { "error" } else { "warn" },
                    if not_logged_in { "可能未登录" } else { "在线校验失败" }.to_string(),
                    details,
                    if not_logged_in {
                        "在终端运行 agy 完成登录"
                    } else {
                        "稍后重试，或手动运行 agy -p /usage 看输出"
                    },
                    true,
                );
            }
        }
    }

    let fresh = snapshot
        .as_ref()
        .and_then(|s| s.updated_at)
        .is_some_and(|u| now - u < 24 * HOUR_MS);
    make_result(
        "agy",
        "Antigravity CLI",
        "agy",
        true,
        if fresh { "ok" } else { "unknown" },
        if fresh {
            "近期成功获取过额度"
        } else {
            "本地无法判断，点「在线校验」确认"
        }
        .to_string(),
        details,
        "",
        false,
    )
}

async fn check_key_providers(
    live: &LiveState,
    deep: bool,
    providers: &ProvidersSnapshot,
) -> Vec<Value> {
    let mut results = Vec::new();
    for p in &providers.all {
        if !p.has_key || (!p.is_current && p.kind.as_deref() != Some("zhipu")) {
            continue;
        }
        let id = format!("provider:{}:{}", p.app_type, p.id);
        let mut details = vec![format!(
            "CC Pet · {}{}",
            p.app_type,
            if p.is_current { "（当前使用）" } else { "" }
        )];
        if !p.host.is_empty() {
            details.push(format!("接口: {}", p.host));
        }

        if p.kind.as_deref() != Some("zhipu") {
            results.push(make_result(
                &id,
                &p.name,
                &p.app_type,
                p.is_current,
                "unknown",
                "已配置 API Key（第三方接口，无法在线校验）".to_string(),
                details,
                "",
                false,
            ));
            continue;
        }

        if !deep {
            results.push(make_result(
                &id,
                &p.name,
                &p.app_type,
                p.is_current,
                "unknown",
                "已配置 API Key，点「在线校验」确认是否有效".to_string(),
                details,
                "",
                false,
            ));
            continue;
        }

        match fetch_zhipu_quota(&live.http, &p.api_key, &p.base_url).await {
            Ok(usage) => {
                let plan = usage
                    .get("planLevel")
                    .and_then(|v| v.as_str())
                    .map(|s| format!(" · {s}"))
                    .unwrap_or_default();
                if let Some(st) = usage.get("summaryText").and_then(|v| v.as_str()) {
                    if !st.is_empty() {
                        details.push(st.to_string());
                    }
                }
                results.push(make_result(
                    &id,
                    &p.name,
                    &p.app_type,
                    p.is_current,
                    "ok",
                    format!("在线校验通过{plan}"),
                    details,
                    "",
                    true,
                ));
            }
            Err(msg) => {
                let invalid = msg.contains("无效")
                    || msg.contains("无权")
                    || msg.contains("401")
                    || msg.contains("403");
                details.push(msg);
                results.push(make_result(
                    &id,
                    &p.name,
                    &p.app_type,
                    p.is_current,
                    if invalid { "error" } else { "warn" },
                    if invalid {
                        "API Key 无效或没有编码套餐"
                    } else {
                        "在线校验失败"
                    }
                    .to_string(),
                    details,
                    if invalid {
                        "在智谱开放平台检查 Key 和 GLM Coding 套餐，然后在 CC Pet 中更新"
                    } else {
                        "检查网络后重试"
                    },
                    true,
                ));
            }
        }
    }
    results
}

pub async fn check_all_logins(live: &Arc<LiveState>, deep: bool) -> Value {
    let providers = read_current_providers();
    let (claude, codex, agy, key_providers) = tokio::join!(
        check_claude(live, deep, &providers),
        check_codex(live, deep, &providers),
        check_antigravity(live, deep),
        check_key_providers(live, deep, &providers),
    );

    let mut items = vec![claude, codex, agy];
    items.extend(key_providers);

    items.sort_by(|a, b| {
        let a_use = a.get("inUse").and_then(|v| v.as_bool()).unwrap_or(false) as i32;
        let b_use = b.get("inUse").and_then(|v| v.as_bool()).unwrap_or(false) as i32;
        let a_st = status_order(a.get("status").and_then(|v| v.as_str()).unwrap_or("unknown"));
        let b_st = status_order(b.get("status").and_then(|v| v.as_str()).unwrap_or("unknown"));
        b_use.cmp(&a_use).then_with(|| a_st.cmp(&b_st))
    });

    let problems = items
        .iter()
        .filter(|i| {
            i.get("inUse").and_then(|v| v.as_bool()).unwrap_or(false)
                && matches!(
                    i.get("status").and_then(|v| v.as_str()),
                    Some("error" | "missing" | "warn")
                )
        })
        .count();

    json!({
        "ok": true,
        "deep": deep,
        "checkedAt": chrono::Utc::now().timestamp_millis(),
        "problems": problems,
        "items": items,
    })
}
