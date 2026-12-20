use crate::agy_logs::read_agy_session_requests;
use crate::claude_logs::read_claude_session_requests;
use crate::codex_logs::{read_codex_local_rate_limits, read_codex_session_requests};
use crate::{
    default_db_path, detect_live_quota_kind, get_app_display_name, open_read_only_db,
    read_agy_statusline_quota, read_model_pricing, safe_parse_json, DashboardData,
    DashboardSummary, LatestAppQuota, LogRow, ModelItem, ProviderRow, RecentLogItem, RollupRow,
    SourcesState, SubscriptionItem,
};
use cc_pet_core::{
    calc_new_input_tokens, calc_tok_per_sec, calc_total_tokens, js_round, percentile_95, round_4,
};
use chrono::{Duration, Local, NaiveDate, TimeZone};
use rusqlite::{params, params_from_iter, Connection};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

const NOT_LOCAL_APP_SQL: &str = "app_type NOT IN ('claude', 'claude-desktop', 'codex', 'agy')";

fn format_local_date(ts_sec: i64) -> String {
    Local
        .timestamp_opt(ts_sec, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "1970-01-01".to_string())
}

fn parse_custom_range(range: &str) -> Option<(i64, i64, String, String)> {
    let rest = range.trim().strip_prefix("custom:")?;
    let (s1, s2) = match rest.split_once(':') {
        Some((a, b)) => (a, b),
        None => (rest, rest),
    };
    let d1 = NaiveDate::parse_from_str(s1, "%Y-%m-%d").ok()?;
    let d2 = NaiveDate::parse_from_str(s2, "%Y-%m-%d").ok()?;
    let (start_d, end_d) = if d1 <= d2 { (d1, d2) } else { (d2, d1) };
    let start_ndt = start_d.and_hms_opt(0, 0, 0)?;
    let end_excl_ndt = (end_d + Duration::days(1)).and_hms_opt(0, 0, 0)?;
    let min_sec = Local
        .from_local_datetime(&start_ndt)
        .earliest()
        .or_else(|| Local.from_local_datetime(&start_ndt).latest())?
        .timestamp();
    let max_sec = Local
        .from_local_datetime(&end_excl_ndt)
        .earliest()
        .or_else(|| Local.from_local_datetime(&end_excl_ndt).latest())?
        .timestamp();
    Some((
        min_sec,
        max_sec,
        start_d.format("%Y-%m-%d").to_string(),
        end_d.format("%Y-%m-%d").to_string(),
    ))
}

fn get_time_range_bounds(range: &str) -> (i64, Option<i64>, String, Option<String>, i64) {
    let now = Local::now();
    let now_sec = now.timestamp();
    let start_of_today = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|ndt| Local.from_local_datetime(&ndt).single())
        .map(|dt| dt.timestamp())
        .unwrap_or(now_sec);

    let mut min_sec = 0i64;
    let mut max_sec = None;
    let mut min_date_str = "1970-01-01".to_string();
    let mut max_date_str = None;

    if let Some((c_min, c_max, c_min_str, c_max_str)) = parse_custom_range(range) {
        min_sec = c_min;
        max_sec = Some(c_max);
        min_date_str = c_min_str;
        max_date_str = Some(c_max_str);
    } else if range == "today" {
        min_sec = start_of_today;
        min_date_str = now.format("%Y-%m-%d").to_string();
    } else if range == "7d" {
        min_sec = now_sec - 7 * 86400;
        min_date_str = format_local_date(min_sec);
    } else if range == "30d" {
        min_sec = now_sec - 30 * 86400;
        min_date_str = format_local_date(min_sec);
    }

    (min_sec, max_sec, min_date_str, max_date_str, now_sec)
}

fn read_providers(db: Option<&Connection>) -> Vec<ProviderRow> {
    let Some(conn) = db else {
        return Vec::new();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT p.id, p.app_type, p.name, p.website_url, p.category,
                p.is_current, p.provider_type, p.settings_config, p.meta,
                h.is_healthy, h.last_error
         FROM providers p
         LEFT JOIN provider_health h ON p.id = h.provider_id AND p.app_type = h.app_type
         ORDER BY p.is_current DESC, p.sort_index ASC, p.name ASC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |row| {
        let is_cur: Option<i64> = row.get(5)?;
        let is_h: Option<i64> = row.get(9)?;
        Ok(ProviderRow {
            id: row.get(0)?,
            app_type: row.get(1)?,
            name: row.get(2)?,
            website_url: row.get(3)?,
            category: row.get(4)?,
            is_current: is_cur.unwrap_or(0) != 0,
            provider_type: row.get(6)?,
            settings_config: row.get(7)?,
            meta: row.get(8)?,
            is_healthy: is_h.map(|v| v != 0),
            last_error: row.get(10)?,
        })
    }) else {
        return Vec::new();
    };
    rows.filter_map(|r| r.ok()).collect()
}

fn read_earliest_log_date(db: Option<&Connection>) -> String {
    let Some(conn) = db else {
        return "9999-12-31".to_string();
    };
    let sql = format!("SELECT MIN(created_at) FROM proxy_request_logs WHERE {NOT_LOCAL_APP_SQL}");
    let min_ts: Option<i64> = conn
        .query_row(&sql, [], |row| row.get(0))
        .ok()
        .flatten();
    match min_ts {
        Some(ts) if ts > 0 => format_local_date(ts),
        _ => "9999-12-31".to_string(),
    }
}

fn read_proxy_request_logs(db: Option<&Connection>, min_sec: i64, max_sec: Option<i64>) -> Vec<LogRow> {
    let Some(conn) = db else {
        return Vec::new();
    };
    let upper_sql = if max_sec.is_some() {
        " AND created_at < ?2"
    } else {
        ""
    };
    let sql = format!(
        "SELECT request_id, provider_id, app_type, model, request_model,
                input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                input_token_semantics,
                CAST(total_cost_usd AS REAL) AS cost_usd,
                latency_ms, first_token_ms, status_code,
                created_at, data_source
         FROM proxy_request_logs
         WHERE created_at >= ?1{upper_sql} AND {NOT_LOCAL_APP_SQL}
         ORDER BY created_at DESC"
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let map_row = |row: &rusqlite::Row<'_>| {
        Ok(LogRow {
            request_id: row.get(0)?,
            provider_id: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            app_type: row.get(2)?,
            model: row.get::<_, Option<String>>(3)?.unwrap_or_else(|| "unknown".to_string()),
            request_model: row.get::<_, Option<String>>(4)?.unwrap_or_else(|| "unknown".to_string()),
            input_tokens: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
            output_tokens: row.get::<_, Option<i64>>(6)?.unwrap_or(0),
            cache_read_tokens: row.get::<_, Option<i64>>(7)?.unwrap_or(0),
            cache_creation_tokens: row.get::<_, Option<i64>>(8)?.unwrap_or(0),
            input_token_semantics: row.get(9)?,
            cost_usd: row.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
            latency_ms: row.get(11)?,
            first_token_ms: row.get(12)?,
            status_code: row.get::<_, Option<i64>>(13)?.unwrap_or(0),
            created_at: row.get::<_, Option<i64>>(14)?.unwrap_or(0),
            data_source: row
                .get::<_, Option<String>>(15)?
                .unwrap_or_else(|| "proxy".to_string()),
        })
    };
    let rows = match max_sec {
        Some(hi) => stmt.query_map(params![min_sec, hi], map_row),
        None => stmt.query_map(params![min_sec], map_row),
    };
    let Ok(rows) = rows else {
        return Vec::new();
    };
    rows.filter_map(|r| r.ok()).collect()
}

fn read_usage_daily_rollups(
    db: Option<&Connection>,
    min_date_str: &str,
    max_date_str: Option<&str>,
    earliest_log_date: &str,
) -> Vec<RollupRow> {
    let Some(conn) = db else {
        return Vec::new();
    };
    let upper_sql = if max_date_str.is_some() {
        " AND date <= ?3"
    } else {
        ""
    };
    let sql = format!(
        "SELECT app_type, provider_id, model, request_count, success_count,
                input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                CAST(total_cost_usd AS REAL) AS cost_usd, avg_latency_ms
         FROM usage_daily_rollups
         WHERE date >= ?1 AND date < ?2{upper_sql} AND {NOT_LOCAL_APP_SQL}"
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let map_row = |row: &rusqlite::Row<'_>| {
        Ok(RollupRow {
            app_type: row.get(0)?,
            provider_id: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            model: row.get::<_, Option<String>>(2)?.unwrap_or_else(|| "unknown".to_string()),
            request_count: row.get::<_, Option<i64>>(3)?.unwrap_or(0),
            success_count: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
            input_tokens: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
            output_tokens: row.get::<_, Option<i64>>(6)?.unwrap_or(0),
            cache_read_tokens: row.get::<_, Option<i64>>(7)?.unwrap_or(0),
            cache_creation_tokens: row.get::<_, Option<i64>>(8)?.unwrap_or(0),
            cost_usd: row.get::<_, Option<f64>>(9)?.unwrap_or(0.0),
            avg_latency_ms: row.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
        })
    };
    let rows = match max_date_str {
        Some(hi) => stmt.query_map(params![min_date_str, earliest_log_date, hi], map_row),
        None => stmt.query_map(params![min_date_str, earliest_log_date], map_row),
    };
    let Ok(rows) = rows else {
        return Vec::new();
    };
    rows.filter_map(|r| r.ok()).collect()
}

#[derive(Default)]
struct ProviderAgg {
    requests: i64,
    input_tokens: i64,
    new_input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_creation_tokens: i64,
    cost_usd: f64,
    ttft_values: Vec<f64>,
    latency_values: Vec<f64>,
    models: BTreeSet<String>,
    last_used_at: i64,
}

#[derive(Default)]
struct ModelAgg {
    model: String,
    app_type: String,
    requests: i64,
    success_count: i64,
    input_tokens: i64,
    new_input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_creation_tokens: i64,
    cost_usd: f64,
    tps_values: Vec<f64>,
    ttft_values: Vec<f64>,
    latency_values: Vec<f64>,
    last_used_at: i64,
}

fn avg_rounded(vals: &[f64]) -> Option<i64> {
    if vals.is_empty() {
        return None;
    }
    let sum: f64 = vals.iter().sum();
    Some(js_round(sum / vals.len() as f64) as i64)
}

fn match_apps(app: &str) -> Vec<&'static str> {
    if app == "claude" || app == "claude-desktop" {
        vec!["claude", "claude-desktop"]
    } else {
        match app {
            "codex" => vec!["codex"],
            "agy" => vec!["agy"],
            "gemini" => vec!["gemini"],
            "opencode" => vec!["opencode"],
            "openclaw" => vec!["openclaw"],
            "zcode" => vec!["zcode"],
            "grokbuild" => vec!["grokbuild"],
            _ => Vec::new(),
        }
    }
}

pub fn read_dashboard_data(
    sources: &SourcesState,
    db_path_override: Option<&Path>,
    range: &str,
    preferred_app: Option<&str>,
) -> anyhow::Result<DashboardData> {
    let db_path = db_path_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(default_db_path);
    let db = if db_path.exists() {
        Some(open_read_only_db(&db_path)?)
    } else {
        None
    };

    let (min_sec, max_sec, min_date_str, max_date_str, now_sec) = get_time_range_bounds(range);
    let providers_path = crate::provider_db_path();
    let providers = if providers_path.exists() {
        Some(open_read_only_db(&providers_path)?)
    } else {
        None
    };
    let raw_providers = read_providers(providers.as_ref());
    let earliest_log_date = read_earliest_log_date(db.as_ref());
    let db_logs = read_proxy_request_logs(db.as_ref(), min_sec, max_sec);

    let jsonl_since = min_sec.min(now_sec - 7 * 86400);
    let pricing = read_model_pricing(db.as_ref());

    let mut local_jsonl_logs = Vec::new();
    {
        let mut c = sources.claude_cache.lock().unwrap();
        local_jsonl_logs.extend(read_claude_session_requests(&mut c, jsonl_since, &pricing));
    }
    {
        let mut c = sources.codex_cache.lock().unwrap();
        local_jsonl_logs.extend(read_codex_session_requests(&mut c, jsonl_since, &pricing));
    }
    {
        let mut c = sources.agy_cache.lock().unwrap();
        local_jsonl_logs.extend(read_agy_session_requests(&mut c, jsonl_since, &pricing));
    }
    local_jsonl_logs.sort_by(|a, b| b.created_at.cmp(&a.created_at));

    let mut logs = db_logs;
    logs.extend(
        local_jsonl_logs
            .iter()
            .filter(|l| l.created_at >= min_sec && max_sec.map_or(true, |hi| l.created_at < hi))
            .cloned(),
    );
    logs.sort_by(|a, b| b.created_at.cmp(&a.created_at));

    let rollups = read_usage_daily_rollups(
        db.as_ref(),
        &min_date_str,
        max_date_str.as_deref(),
        &earliest_log_date,
    );

    let mut active_by_app: HashMap<String, &ProviderRow> = HashMap::new();
    for p in &raw_providers {
        if p.is_current {
            active_by_app.insert(p.app_type.clone(), p);
        }
    }

    let resolve_provider_key = |app_type: &str, provider_id: &str| -> String {
        if let Some(direct) = raw_providers
            .iter()
            .find(|p| p.id == provider_id && p.app_type == app_type)
        {
            return format!("{}::{}", direct.app_type, direct.id);
        }
        if provider_id.starts_with('_') {
            if let Some(active) = active_by_app.get(app_type) {
                return format!("{}::{}", active.app_type, active.id);
            }
        }
        let pid = if provider_id.is_empty() {
            "unknown"
        } else {
            provider_id
        };
        format!("{app_type}::{pid}")
    };

    let mut provider_usage_map: HashMap<String, ProviderAgg> = HashMap::new();
    let mut model_map: HashMap<String, ModelAgg> = HashMap::new();

    for log in &logs {
        let p_key = resolve_provider_key(&log.app_type, &log.provider_id);
        let p_agg = provider_usage_map.entry(p_key).or_default();
        p_agg.requests += 1;
        let new_inp = calc_new_input_tokens(
            log.input_tokens,
            log.cache_read_tokens,
            log.input_token_semantics,
            Some(&log.data_source),
            log.cache_creation_tokens,
        );
        p_agg.new_input_tokens += new_inp;
        p_agg.input_tokens += log.input_tokens;
        p_agg.output_tokens += log.output_tokens;
        p_agg.cache_read_tokens += log.cache_read_tokens;
        p_agg.cache_creation_tokens += log.cache_creation_tokens;
        p_agg.cost_usd += log.cost_usd;
        if !log.model.is_empty() {
            p_agg.models.insert(log.model.clone());
        }
        if log.created_at > p_agg.last_used_at {
            p_agg.last_used_at = log.created_at;
        }
        if let Some(ft) = log.first_token_ms.filter(|&v| v > 0) {
            p_agg.ttft_values.push(ft as f64);
        }
        if let Some(lat) = log.latency_ms.filter(|&v| v > 0) {
            p_agg.latency_values.push(lat as f64);
        }

        let m_name = if log.model.is_empty() {
            "unknown".to_string()
        } else {
            log.model.clone()
        };
        let m_key = format!("{}::{}", log.app_type, m_name);
        let m_agg = model_map.entry(m_key).or_insert_with(|| ModelAgg {
            model: m_name,
            app_type: log.app_type.clone(),
            ..Default::default()
        });
        m_agg.requests += 1;
        if (200..400).contains(&log.status_code) {
            m_agg.success_count += 1;
        }
        m_agg.new_input_tokens += new_inp;
        m_agg.input_tokens += log.input_tokens;
        m_agg.output_tokens += log.output_tokens;
        m_agg.cache_read_tokens += log.cache_read_tokens;
        m_agg.cache_creation_tokens += log.cache_creation_tokens;
        m_agg.cost_usd += log.cost_usd;
        if let Some(lat) = log.latency_ms {
            if let Some(tps) = calc_tok_per_sec(log.output_tokens, lat) {
                m_agg.tps_values.push(tps as f64);
            }
        }
        if log.created_at > m_agg.last_used_at {
            m_agg.last_used_at = log.created_at;
        }
        if let Some(ft) = log.first_token_ms.filter(|&v| v > 0) {
            m_agg.ttft_values.push(ft as f64);
        }
        if let Some(lat) = log.latency_ms.filter(|&v| v > 0) {
            m_agg.latency_values.push(lat as f64);
        }
    }

    for r in &rollups {
        let p_key = resolve_provider_key(&r.app_type, &r.provider_id);
        let p_agg = provider_usage_map.entry(p_key).or_default();
        p_agg.requests += r.request_count;
        let r_new_inp = calc_new_input_tokens(
            r.input_tokens,
            r.cache_read_tokens,
            None,
            None,
            r.cache_creation_tokens,
        );
        p_agg.new_input_tokens += r_new_inp;
        p_agg.input_tokens += r.input_tokens;
        p_agg.output_tokens += r.output_tokens;
        p_agg.cache_read_tokens += r.cache_read_tokens;
        p_agg.cache_creation_tokens += r.cache_creation_tokens;
        p_agg.cost_usd += r.cost_usd;
        if !r.model.is_empty() {
            p_agg.models.insert(r.model.clone());
        }
        if r.avg_latency_ms > 0.0 {
            p_agg.latency_values.push(r.avg_latency_ms);
        }

        let m_name = if r.model.is_empty() {
            "unknown".to_string()
        } else {
            r.model.clone()
        };
        let m_key = format!("{}::{}", r.app_type, m_name);
        let m_agg = model_map.entry(m_key).or_insert_with(|| ModelAgg {
            model: m_name,
            app_type: r.app_type.clone(),
            ..Default::default()
        });
        m_agg.requests += r.request_count;
        m_agg.success_count += r.success_count;
        m_agg.new_input_tokens += r_new_inp;
        m_agg.input_tokens += r.input_tokens;
        m_agg.output_tokens += r.output_tokens;
        m_agg.cache_read_tokens += r.cache_read_tokens;
        m_agg.cache_creation_tokens += r.cache_creation_tokens;
        m_agg.cost_usd += r.cost_usd;
        if r.avg_latency_ms > 0.0 {
            m_agg.latency_values.push(r.avg_latency_ms);
        }
    }

    let mut subscriptions: Vec<SubscriptionItem> = raw_providers
        .iter()
        .filter(|p| p.app_type != "claude-desktop")
        .map(|p| {
            let key = format!("{}::{}", p.app_type, p.id);
            let meta = safe_parse_json(p.meta.as_deref());
            let agg = provider_usage_map.get(&key);

            let mut sorted_ttft = agg.map(|a| a.ttft_values.clone()).unwrap_or_default();
            sorted_ttft.sort_by(|a, b| a.total_cmp(b));
            let mut sorted_lat = agg.map(|a| a.latency_values.clone()).unwrap_or_default();
            sorted_lat.sort_by(|a, b| a.total_cmp(b));

            let live_quota_kind = detect_live_quota_kind(
                &p.id,
                &p.app_type,
                &p.name,
                p.category.as_deref(),
                p.settings_config.as_deref(),
            );
            let display_name = if p.app_type == "agy"
                && live_quota_kind.as_deref() == Some("gemini_oauth")
            {
                "Antigravity".to_string()
            } else {
                p.name.clone()
            };

            let reqs = agg.map(|a| a.requests).unwrap_or(0);
            let inp = agg.map(|a| a.input_tokens).unwrap_or(0);
            let new_inp = agg.map(|a| a.new_input_tokens).unwrap_or(0);
            let out = agg.map(|a| a.output_tokens).unwrap_or(0);
            let cache_r = agg.map(|a| a.cache_read_tokens).unwrap_or(0);
            let cost = agg.map(|a| a.cost_usd).unwrap_or(0.0);
            let last_used = agg.map(|a| a.last_used_at).filter(|&t| t > 0);
            let models: Vec<String> = agg
                .map(|a| a.models.iter().cloned().collect())
                .unwrap_or_default();

            SubscriptionItem {
                key,
                id: p.id.clone(),
                app_type: p.app_type.clone(),
                name: display_name,
                category: p
                    .category
                    .clone()
                    .or_else(|| p.provider_type.clone())
                    .unwrap_or_else(|| "custom".to_string()),
                website_url: p.website_url.clone(),
                is_current: p.is_current,
                is_healthy: p.is_healthy.unwrap_or(true),
                last_error: p.last_error.clone(),
                has_usage_script: live_quota_kind.is_some(),
                live_quota_kind,
                api_format: meta
                    .get("apiFormat")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                requests: reqs,
                input_tokens: inp,
                output_tokens: out,
                cache_read_tokens: cache_r,
                total_tokens: calc_total_tokens(new_inp, out, cache_r),
                cost_usd: round_4(cost),
                avg_ttft_ms: avg_rounded(&sorted_ttft),
                p95_ttft_ms: percentile_95(&sorted_ttft).map(|v| v as i64),
                ttft_samples: sorted_ttft.len(),
                avg_latency_ms: avg_rounded(&sorted_lat),
                models,
                last_used_at: last_used,
            }
        })
        .collect();

    let mut extra_keys: Vec<&String> = provider_usage_map
        .keys()
        .filter(|k| !subscriptions.iter().any(|s| &s.key == *k))
        .collect();
    extra_keys.sort();

    for p_key in extra_keys {
        let agg = &provider_usage_map[p_key];
        if agg.requests <= 0 {
            continue;
        }
        let Some((app_type, raw_id)) = p_key.split_once("::") else {
            continue;
        };
        if app_type == "claude-desktop" {
            continue;
        }
        let is_session = raw_id.starts_with('_');
        if is_session && raw_providers.iter().any(|p| p.app_type == app_type) {
            continue;
        }
        let mut sorted_ttft = agg.ttft_values.clone();
        sorted_ttft.sort_by(|a, b| a.total_cmp(b));
        let mut sorted_lat = agg.latency_values.clone();
        sorted_lat.sort_by(|a, b| a.total_cmp(b));
        let is_agy = app_type == "agy";
        let local_kind = if !is_session {
            None
        } else if is_agy {
            Some("gemini_oauth".to_string())
        } else if app_type == "codex" {
            Some("codex_oauth".to_string())
        } else if app_type == "claude" || app_type == "claude-desktop" {
            Some("claude_oauth".to_string())
        } else {
            None
        };

        subscriptions.push(SubscriptionItem {
            key: p_key.clone(),
            id: raw_id.to_string(),
            app_type: app_type.to_string(),
            name: if !is_session {
                format!("{raw_id} (历史用量)")
            } else if is_agy {
                "Antigravity (Local)".to_string()
            } else {
                format!("{} (Local)", app_type.to_ascii_uppercase())
            },
            category: if is_session { "session" } else { "history" }.to_string(),
            website_url: None,
            is_current: is_session,
            is_healthy: true,
            last_error: None,
            has_usage_script: local_kind.is_some(),
            live_quota_kind: local_kind,
            api_format: None,
            requests: agg.requests,
            input_tokens: agg.input_tokens,
            output_tokens: agg.output_tokens,
            cache_read_tokens: agg.cache_read_tokens,
            total_tokens: calc_total_tokens(agg.new_input_tokens, agg.output_tokens, agg.cache_read_tokens),
            cost_usd: round_4(agg.cost_usd),
            avg_ttft_ms: avg_rounded(&sorted_ttft),
            p95_ttft_ms: percentile_95(&sorted_ttft).map(|v| v as i64),
            ttft_samples: sorted_ttft.len(),
            avg_latency_ms: avg_rounded(&sorted_lat),
            models: agg.models.iter().cloned().collect(),
            last_used_at: if agg.last_used_at > 0 {
                Some(agg.last_used_at)
            } else {
                None
            },
        });
    }

    let mut models: Vec<ModelItem> = model_map
        .into_values()
        .map(|m| {
            let mut sorted_ttft = m.ttft_values.clone();
            sorted_ttft.sort_by(|a, b| a.total_cmp(b));
            let mut sorted_lat = m.latency_values.clone();
            sorted_lat.sort_by(|a, b| a.total_cmp(b));
            let success_rate = if m.requests > 0 {
                js_round((m.success_count as f64 / m.requests as f64) * 100.0) as i64
            } else {
                100
            };
            ModelItem {
                model: m.model,
                app_type: m.app_type.clone(),
                app_label: get_app_display_name(&m.app_type),
                requests: m.requests,
                success_rate,
                new_input_tokens: m.new_input_tokens,
                input_tokens: m.input_tokens,
                output_tokens: m.output_tokens,
                cache_read_tokens: m.cache_read_tokens,
                total_tokens: calc_total_tokens(m.new_input_tokens, m.output_tokens, m.cache_read_tokens),
                cost_usd: round_4(m.cost_usd),
                avg_tok_per_sec: avg_rounded(&m.tps_values),
                avg_ttft_ms: avg_rounded(&sorted_ttft),
                p95_ttft_ms: percentile_95(&sorted_ttft).map(|v| v as i64),
                ttft_samples: sorted_ttft.len(),
                avg_latency_ms: avg_rounded(&sorted_lat),
                last_used_at: if m.last_used_at > 0 {
                    Some(m.last_used_at)
                } else {
                    None
                },
            }
        })
        .collect();
    models.sort_by(|a, b| {
        b.requests
            .cmp(&a.requests)
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
    });

    let mut all_ttft: Vec<f64> = logs
        .iter()
        .filter_map(|l| l.first_token_ms.filter(|&v| v > 0).map(|v| v as f64))
        .collect();
    all_ttft.sort_by(|a, b| a.total_cmp(b));

    let mut all_lat: Vec<f64> = logs
        .iter()
        .filter_map(|l| l.latency_ms.filter(|&v| v > 0).map(|v| v as f64))
        .collect();
    all_lat.sort_by(|a, b| a.total_cmp(b));

    let total_cost_usd: f64 = subscriptions.iter().map(|s| s.cost_usd).sum();
    let total_requests: i64 = models.iter().map(|m| m.requests).sum();
    let total_tokens: i64 = models.iter().map(|m| m.total_tokens).sum();

    let provider_name_map: HashMap<String, &str> = raw_providers
        .iter()
        .map(|p| (format!("{}::{}", p.app_type, p.id), p.name.as_str()))
        .collect();

    // Keep the newest 200 per app (not 200 overall), so filtering the panel to a less-busy app
    // (e.g. Codex while Claude is very active) still shows its recent requests. Order is preserved.
    const RECENT_LOGS_PER_APP: usize = 200;
    let mut per_app_count: HashMap<&str, usize> = HashMap::new();
    let recent_logs: Vec<RecentLogItem> = logs
        .iter()
        .filter(|l| {
            let n = per_app_count.entry(l.app_type.as_str()).or_insert(0);
            *n += 1;
            *n <= RECENT_LOGS_PER_APP
        })
        .map(|l| {
            let new_input = calc_new_input_tokens(
                l.input_tokens,
                l.cache_read_tokens,
                l.input_token_semantics,
                Some(&l.data_source),
                l.cache_creation_tokens,
            );
            let tok_per_sec = l.latency_ms.and_then(|lat| calc_tok_per_sec(l.output_tokens, lat));
            let is_session = l.provider_id.starts_with('_');
            let provider_label = if matches!(
                l.data_source.as_str(),
                "claude_jsonl" | "codex_jsonl" | "agy_jsonl"
            ) {
                "本地会话".to_string()
            } else if is_session {
                "会话日志".to_string()
            } else {
                provider_name_map
                    .get(&format!("{}::{}", l.app_type, l.provider_id))
                    .map(|s| (*s).to_string())
                    .unwrap_or_else(|| {
                        if l.provider_id.is_empty() {
                            "未知".to_string()
                        } else {
                            l.provider_id.clone()
                        }
                    })
            };
            RecentLogItem {
                request_id: l.request_id.clone(),
                app_type: l.app_type.clone(),
                app_label: get_app_display_name(&l.app_type),
                provider_label,
                model: l.model.clone(),
                first_token_ms: l.first_token_ms,
                latency_ms: l.latency_ms.filter(|&v| v != 0),
                tok_per_sec,
                new_input_tokens: new_input,
                input_tokens: l.input_tokens,
                output_tokens: l.output_tokens,
                cache_read_tokens: l.cache_read_tokens,
                cost_usd: round_4(l.cost_usd),
                status_code: l.status_code,
                created_at: l.created_at,
                data_source: if l.data_source.is_empty() {
                    "proxy".to_string()
                } else {
                    l.data_source.clone()
                },
            }
        })
        .collect();

    let target_app = preferred_app.filter(|&a| !a.is_empty() && a != "all");
    let target_apps = target_app.map(match_apps);

    let latest_global_row = if let Some(conn) = db.as_ref() {
        if let Some(ref apps) = target_apps {
            if apps.is_empty() {
                None
            } else {
                let ph = vec!["?"; apps.len()].join(", ");
                let sql = format!(
                    "SELECT app_type, provider_id, model, first_token_ms, created_at,
                            input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                            input_token_semantics, data_source
                     FROM proxy_request_logs
                     WHERE app_type IN ({ph}) AND {NOT_LOCAL_APP_SQL}
                     ORDER BY created_at DESC LIMIT 1"
                );
                conn.query_row(&sql, params_from_iter(apps.iter()), |row| {
                    Ok(LogRow {
                        request_id: String::new(),
                        app_type: row.get(0)?,
                        provider_id: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        model: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        request_model: String::new(),
                        first_token_ms: row.get(3)?,
                        created_at: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                        input_tokens: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                        output_tokens: row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                        cache_read_tokens: row.get::<_, Option<i64>>(7)?.unwrap_or(0),
                        cache_creation_tokens: row.get::<_, Option<i64>>(8)?.unwrap_or(0),
                        input_token_semantics: row.get(9)?,
                        data_source: row.get::<_, Option<String>>(10)?.unwrap_or_default(),
                        cost_usd: 0.0,
                        latency_ms: None,
                        status_code: 200,
                    })
                })
                .ok()
            }
        } else {
            let sql = format!(
                "SELECT app_type, provider_id, model, first_token_ms, created_at,
                        input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                        input_token_semantics, data_source
                 FROM proxy_request_logs
                 WHERE {NOT_LOCAL_APP_SQL}
                 ORDER BY created_at DESC LIMIT 1"
            );
            conn.query_row(&sql, [], |row| {
                Ok(LogRow {
                    request_id: String::new(),
                    app_type: row.get(0)?,
                    provider_id: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    model: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    request_model: String::new(),
                    first_token_ms: row.get(3)?,
                    created_at: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    input_tokens: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    output_tokens: row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    cache_read_tokens: row.get::<_, Option<i64>>(7)?.unwrap_or(0),
                    cache_creation_tokens: row.get::<_, Option<i64>>(8)?.unwrap_or(0),
                    input_token_semantics: row.get(9)?,
                    data_source: row.get::<_, Option<String>>(10)?.unwrap_or_default(),
                    cost_usd: 0.0,
                    latency_ms: None,
                    status_code: 200,
                })
            })
            .ok()
        }
    } else {
        None
    };

    let latest_jsonl_row = local_jsonl_logs.iter().find(|l| {
        target_apps
            .as_ref()
            .is_none_or(|apps| apps.contains(&l.app_type.as_str()))
    });

    let latest_row: Option<&LogRow> = match (latest_jsonl_row, latest_global_row.as_ref()) {
        (Some(jl), Some(gl)) => {
            if jl.created_at > gl.created_at {
                Some(jl)
            } else {
                Some(gl)
            }
        }
        (Some(jl), None) => Some(jl),
        (None, Some(gl)) => Some(gl),
        (None, None) => None,
    };

    let raw_app_t = target_app.or_else(|| latest_row.map(|r| r.app_type.as_str()));
    let app_t = raw_app_t.map(|a| if a == "claude-desktop" { "claude" } else { a });

    let latest_app_quota = if let Some(app_t) = app_t {
        let mut latest_context_tokens = 0i64;
        if let Some(lr) = latest_row {
            let latest_new_input = calc_new_input_tokens(
                lr.input_tokens,
                lr.cache_read_tokens,
                lr.input_token_semantics,
                Some(&lr.data_source),
                lr.cache_creation_tokens,
            );
            latest_context_tokens = latest_new_input + lr.cache_read_tokens + lr.output_tokens;
        }

        let apps_for_q = match_apps(app_t);
        let query_win = |since: i64| -> (i64, f64) {
            let (mut reqs, mut cost) = if let Some(conn) = db.as_ref() {
                if apps_for_q.is_empty() {
                    (0, 0.0)
                } else {
                    let ph = vec!["?"; apps_for_q.len()].join(", ");
                    let sql = format!(
                        "SELECT COUNT(*) AS reqs, COALESCE(SUM(CAST(total_cost_usd AS REAL)), 0) AS cost
                         FROM proxy_request_logs
                         WHERE app_type IN ({ph}) AND created_at >= ? AND {NOT_LOCAL_APP_SQL}"
                    );
                    let mut p_vec: Vec<rusqlite::types::Value> = apps_for_q
                        .iter()
                        .map(|s| rusqlite::types::Value::Text((*s).to_string()))
                        .collect();
                    p_vec.push(rusqlite::types::Value::Integer(since));
                    conn.query_row(&sql, params_from_iter(p_vec), |row| {
                        Ok((
                            row.get::<_, Option<i64>>(0)?.unwrap_or(0),
                            row.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
                        ))
                    })
                    .unwrap_or((0, 0.0))
                }
            } else {
                (0, 0.0)
            };

            for l in &local_jsonl_logs {
                if apps_for_q.contains(&l.app_type.as_str()) && l.created_at >= since {
                    reqs += 1;
                    cost += l.cost_usd;
                }
            }
            (reqs, cost)
        };

        let (req5h, cost5h) = query_win(now_sec - 5 * 3600);
        let (req7d, cost7d) = query_win(now_sec - 7 * 86400);

        let active_prov = active_by_app.get(app_t).copied();
        let is_agy = app_t == "agy";
        let is_local_oauth = matches!(app_t, "codex" | "claude" | "claude-desktop");

        let live_kind = active_prov.and_then(|ap| {
            detect_live_quota_kind(
                &ap.id, &ap.app_type, &ap.name, ap.category.as_deref(), ap.settings_config.as_deref(),
            )
        });
        let active_provider_supports_live = if active_prov.is_some() {
            live_kind.is_some()
        } else {
            is_agy || is_local_oauth
        };
        let codex_rate_limits = if app_t == "codex"
            && (active_prov.is_none() || live_kind.as_deref() == Some("codex_oauth"))
        {
            let mut c = sources.codex_cache.lock().unwrap();
            read_codex_local_rate_limits(&mut c)
        } else {
            None
        };
        let agy_quota = if is_agy && active_provider_supports_live {
            read_agy_statusline_quota()
        } else {
            None
        };

        let active_provider_id = if is_agy {
            Some(
                active_prov
                    .map(|p| p.id.clone())
                    .unwrap_or_else(|| "agy-official".to_string()),
            )
        } else if let Some(ap) = active_prov {
            Some(ap.id.clone())
        } else if is_local_oauth {
            Some(format!("local-{app_t}"))
        } else {
            None
        };

        Some(LatestAppQuota {
            app_type: app_t.to_string(),
            app_label: get_app_display_name(app_t),
            latest_model: latest_row
                .map(|r| r.model.clone())
                .filter(|m| !m.is_empty()),
            latest_context_tokens,
            latest_ttft_ms: latest_row.and_then(|r| r.first_token_ms),
            cost5h: js_round(cost5h * 100.0) / 100.0,
            req5h,
            cost7d: js_round(cost7d * 100.0) / 100.0,
            req7d,
            codex_rate_limits,
            agy_quota,
            active_provider_id,
            active_provider_app_type: app_t.to_string(),
            active_provider_supports_live,
        })
    } else {
        None
    };

    Ok(DashboardData {
        ok: true,
        db_path: db_path.to_string_lossy().to_string(),
        range: range.to_string(),
        updated_at: chrono::Utc::now().timestamp_millis(),
        summary: DashboardSummary {
            total_cost_usd: round_4(total_cost_usd),
            total_requests,
            total_tokens,
            subscription_count: subscriptions.len(),
            active_subscription_count: subscriptions.iter().filter(|s| s.is_current).count(),
            model_count: models.len(),
            avg_ttft_ms: avg_rounded(&all_ttft),
            p95_ttft_ms: percentile_95(&all_ttft).map(|v| v as i64),
            ttft_samples: all_ttft.len(),
            avg_latency_ms: avg_rounded(&all_lat),
        },
        subscriptions,
        models,
        recent_logs,
        latest_app_quota,
    })
}
