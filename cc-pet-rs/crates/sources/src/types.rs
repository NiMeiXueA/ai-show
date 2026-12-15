use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct ProviderRow {
    pub id: String,
    pub app_type: String,
    pub name: String,
    pub website_url: Option<String>,
    pub category: Option<String>,
    pub is_current: bool,
    pub provider_type: Option<String>,
    pub settings_config: Option<String>,
    pub meta: Option<String>,
    pub is_healthy: Option<bool>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LogRow {
    pub request_id: String,
    pub provider_id: String,
    pub app_type: String,
    pub model: String,
    pub request_model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub input_token_semantics: Option<i64>,
    pub cost_usd: f64,
    pub latency_ms: Option<i64>,
    pub first_token_ms: Option<i64>,
    pub status_code: i64,
    pub created_at: i64,
    pub data_source: String,
}

#[derive(Debug, Clone)]
pub struct RollupRow {
    pub app_type: String,
    pub provider_id: String,
    pub model: String,
    pub request_count: i64,
    pub success_count: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cost_usd: f64,
    pub avg_latency_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSummary {
    pub total_cost_usd: f64,
    pub total_requests: i64,
    pub total_tokens: i64,
    pub subscription_count: usize,
    pub active_subscription_count: usize,
    pub model_count: usize,
    pub avg_ttft_ms: Option<i64>,
    pub p95_ttft_ms: Option<i64>,
    pub ttft_samples: usize,
    pub avg_latency_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionItem {
    pub key: String,
    pub id: String,
    pub app_type: String,
    pub name: String,
    pub category: String,
    pub website_url: Option<String>,
    pub is_current: bool,
    pub is_healthy: bool,
    pub last_error: Option<String>,
    pub has_usage_script: bool,
    pub live_quota_kind: Option<String>,
    pub api_format: Option<String>,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub total_tokens: i64,
    pub cost_usd: f64,
    pub avg_ttft_ms: Option<i64>,
    pub p95_ttft_ms: Option<i64>,
    pub ttft_samples: usize,
    pub avg_latency_ms: Option<i64>,
    pub models: Vec<String>,
    pub last_used_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelItem {
    pub model: String,
    pub app_type: String,
    pub app_label: String,
    pub requests: i64,
    pub success_rate: i64,
    pub new_input_tokens: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub total_tokens: i64,
    pub cost_usd: f64,
    pub avg_tok_per_sec: Option<i64>,
    pub avg_ttft_ms: Option<i64>,
    pub p95_ttft_ms: Option<i64>,
    pub ttft_samples: usize,
    pub avg_latency_ms: Option<i64>,
    pub last_used_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentLogItem {
    pub request_id: String,
    pub app_type: String,
    pub app_label: String,
    pub provider_label: String,
    pub model: String,
    pub first_token_ms: Option<i64>,
    pub latency_ms: Option<i64>,
    pub tok_per_sec: Option<i64>,
    pub new_input_tokens: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cost_usd: f64,
    pub status_code: i64,
    pub created_at: i64,
    pub data_source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_percent: Option<f64>,
    pub resets_at: Option<i64>,
    pub window_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expired: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_in_seconds: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexRateLimits {
    pub primary: Option<QuotaWindow>,
    pub secondary: Option<QuotaWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgyStatusLineQuota {
    pub kind: String,
    pub updated_at: Option<i64>,
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
    pub five_hour: Option<QuotaWindow>,
    pub weekly: Option<QuotaWindow>,
    pub windows: Vec<QuotaWindow>,
    pub summary_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestAppQuota {
    pub app_type: String,
    pub app_label: String,
    pub latest_model: Option<String>,
    pub latest_context_tokens: i64,
    pub latest_ttft_ms: Option<i64>,
    pub cost5h: f64,
    pub req5h: i64,
    pub cost7d: f64,
    pub req7d: i64,
    pub codex_rate_limits: Option<CodexRateLimits>,
    pub agy_quota: Option<AgyStatusLineQuota>,
    pub active_provider_id: Option<String>,
    pub active_provider_app_type: String,
    pub active_provider_supports_live: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardData {
    pub ok: bool,
    pub db_path: String,
    pub range: String,
    pub updated_at: i64,
    pub summary: DashboardSummary,
    pub subscriptions: Vec<SubscriptionItem>,
    pub models: Vec<ModelItem>,
    pub recent_logs: Vec<RecentLogItem>,
    pub latest_app_quota: Option<LatestAppQuota>,
}

#[derive(Debug, Clone)]
pub struct ClaudeCredentials {
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub expires_at: Option<i64>,
    pub refresh_token_expires_at: Option<i64>,
    pub subscription_type: Option<String>,
    pub scopes: Vec<String>,
    pub raw: Value,
}

#[derive(Debug, Clone)]
pub struct CodexAuthToken {
    pub token: String,
    pub account_id: Option<String>,
    pub source: String,
}
