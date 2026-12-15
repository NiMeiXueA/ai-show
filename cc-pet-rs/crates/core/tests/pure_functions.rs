use cc_pet_core::{
    compute_window_pace, find_price, format_reset_brief, parse_agy_usage_output, ModelPrice,
    WindowInput, WindowPace,
};
use chrono::{Local, NaiveDateTime, TimeZone};
use serde_json::Value;

fn parse_time_val(v: &Value) -> Option<i64> {
    if v.is_null() {
        return None;
    }
    if let Some(n) = v.as_i64() {
        return Some(n);
    }
    if let Some(s) = v.as_str() {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
            return Some(dt.timestamp_millis());
        }
        if let Ok(ndt) = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S") {
            return Local
                .from_local_datetime(&ndt)
                .single()
                .map(|dt| dt.timestamp_millis());
        }
    }
    None
}

#[test]
fn pure_function_cases() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let json_path = manifest_dir.join("../../../tests/contract/cases/pure-functions.json");
    let raw = std::fs::read_to_string(&json_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", json_path.display()));
    let cases: Value = serde_json::from_str(&raw).unwrap();

    for c in cases["computeWindowPace"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        let win = WindowInput {
            used_percent: c["in"]["usedPercent"].as_f64().unwrap(),
            resets_at: parse_time_val(&c["in"]["resetsAt"]),
            window_ms: c["in"]["windowMs"].as_i64(),
        };
        let now = parse_time_val(&c["now"]).unwrap();
        let expected: WindowPace = serde_json::from_value(c["out"].clone()).unwrap();
        let got = compute_window_pace(&win, now);
        assert_eq!(got, expected, "computeWindowPace case: {name}");
    }

    for c in cases["formatResetBrief"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        let resets_at = parse_time_val(&c["resetsAt"]);
        let used_percent = c["usedPercent"].as_f64().unwrap();
        let now = parse_time_val(&c["now"]).unwrap();
        let expected = c["out"].as_str().unwrap();
        let got = format_reset_brief(resets_at, used_percent, now);
        assert_eq!(got, expected, "formatResetBrief case: {name}");
    }

    let pricing: Vec<ModelPrice> = cases["findPrice"]["_pricing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| ModelPrice {
            id: id.as_str().unwrap().to_string(),
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_creation: 0.0,
        })
        .collect();

    for c in cases["findPrice"]["cases"].as_array().unwrap() {
        let model = c["model"].as_str();
        let expected = c["out"].as_str();
        let got = find_price(&pricing, model).map(|p| p.id.as_str());
        assert_eq!(got, expected, "findPrice case: {model:?}");
    }

    let now_ms = chrono::Utc::now().timestamp_millis();
    for c in cases["parseAgyUsageOutput"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        let stdout = c["stdout"].as_str().unwrap();
        let got = parse_agy_usage_output(stdout, now_ms);
        if c["out"].is_null() {
            assert!(got.is_none(), "parseAgyUsageOutput case {name}: expected None, got {got:?}");
        } else {
            let got = got.unwrap_or_else(|| panic!("parseAgyUsageOutput case {name}: expected Some"));
            let out_obj = c["out"].as_object().unwrap();
            assert_eq!(got.len(), out_obj.len(), "parseAgyUsageOutput case {name}: key count");
            for (k, v) in out_obj {
                let bucket = &got[k];
                assert!(
                    (bucket.remaining_fraction - v["remaining_fraction"].as_f64().unwrap()).abs()
                        < 1e-9,
                    "parseAgyUsageOutput case {name} key {k}: remaining_fraction"
                );
                assert_eq!(
                    bucket.reset_time.as_deref(),
                    v["reset_time"].as_str(),
                    "parseAgyUsageOutput case {name} key {k}: reset_time"
                );
                if bucket.reset_time.is_some() {
                    assert!(bucket.reset_in_seconds.is_some_and(|s| s >= 0));
                } else {
                    assert!(bucket.reset_in_seconds.is_none());
                }
            }
        }
    }
}
