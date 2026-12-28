//! Independent-oracle tests for Efficiency Insights Phase 4:
//! Agent telemetry schema, opt-in adapters (`claude-code` & `canonical`),
//! SQLite v1->v2 migration, reconciliation checks, efficiency deltas,
//! privacy/redaction, bounded reads, CSV/JSON exports, and purge isolation.

use chrono::{TimeZone, Utc};
use engram::insights::{
    AgentEventEvidence, AgentEventType, AgentTelemetryEvent, EvidenceLevel, InsightsStore,
    MAX_AGENT_EVENT_BYTES, ProviderKind, SpanRecord, parse_decimal_usd_to_micros,
    set_insights_enabled,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use uuid::Uuid;

struct TempRepo(PathBuf);

impl TempRepo {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("engram_insights_p4_{tag}_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn engram_bin() -> &'static str {
    env!("CARGO_BIN_EXE_engram")
}

fn run_cli(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(engram_bin())
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn run_cli_env(root: &Path, args: &[&str], env_k: &str, env_v: &str) -> std::process::Output {
    Command::new(engram_bin())
        .arg("-C")
        .arg(root)
        .args(args)
        .env(env_k, env_v)
        .output()
        .unwrap()
}

fn ts_s(sec: u32) -> String {
    Utc.with_ymd_and_hms(2026, 12, 28, 10, 0, sec)
        .unwrap()
        .to_rfc3339()
}

fn parse_csv_rfc4180(input: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' => in_quotes = true,
                ',' => row.push(std::mem::take(&mut field)),
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                other => field.push(other),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    assert!(!in_quotes, "unterminated CSV quote");
    rows
}

fn write_jsonl(path: &Path, lines: &[String]) {
    fs::write(path, format!("{}\n", lines.join("\n"))).unwrap();
}

#[test]
fn test_p4_opt_in_default_off_kill_switch_and_adapter_guards() {
    let repo = TempRepo::new("opt_in");
    // Missing DB: read-only commands succeed and never create `.engram/`.
    for args in [
        vec!["insights", "adapters"],
        vec!["insights", "adapters", "--format", "json"],
        vec!["insights", "adapter", "status"],
        vec!["stats", "agent", "--format", "json"],
        vec!["stats", "efficiency", "--format", "json"],
    ] {
        let out = run_cli(repo.path(), &args);
        assert!(
            out.status.success(),
            "args={args:?} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(!repo.path().join(".engram").exists());

    // Unsupported/unverifiable adapters cannot be enabled.
    for unimpl in [
        "cursor",
        "github-copilot",
        "openai-codex",
        "windsurf",
        "factory-droid",
        "unknown",
    ] {
        let out = run_cli(repo.path(), &["insights", "adapter", "enable", unimpl]);
        assert!(
            !out.status.success(),
            "unimplemented adapter '{unimpl}' unexpectedly enabled"
        );
    }

    // Ingest fails closed when global insights disabled or adapter disabled.
    let f = repo.path().join("ev.jsonl");
    write_jsonl(&f, &[json!({"type":"progress"}).to_string()]);
    assert!(
        !run_cli(
            repo.path(),
            &[
                "insights",
                "adapter",
                "ingest",
                "claude-code",
                "--input",
                &f.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    assert!(
        run_cli(repo.path(), &["insights", "enable"])
            .status
            .success()
    );
    assert!(
        !run_cli(
            repo.path(),
            &[
                "insights",
                "adapter",
                "ingest",
                "claude-code",
                "--input",
                &f.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    assert!(
        run_cli(
            repo.path(),
            &["insights", "adapter", "enable", "claude-code"]
        )
        .status
        .success()
    );
    // Kill switch overrides both global and adapter opt-in.
    assert!(
        !run_cli_env(
            repo.path(),
            &[
                "insights",
                "adapter",
                "ingest",
                "claude-code",
                "--input",
                &f.to_string_lossy()
            ],
            "ENGRAM_INSIGHTS",
            "0"
        )
        .status
        .success()
    );
    assert!(!repo.path().join(".engram").join("insights.db").exists());

    // Toggling global insights disable/enable preserves `insights.adapters`.
    assert!(
        run_cli(repo.path(), &["insights", "disable"])
            .status
            .success()
    );
    assert!(
        run_cli(repo.path(), &["insights", "enable"])
            .status
            .success()
    );
    let st_out = run_cli(
        repo.path(),
        &["insights", "adapter", "status", "claude-code", "--json"],
    );
    assert!(st_out.status.success());
    let st_j: Value = serde_json::from_slice(&st_out.stdout).unwrap();
    assert_eq!(st_j["adapters"][0]["adapter_opted_in"], true);
    assert_eq!(st_j["adapters"][0]["effective_enabled"], true);
}

#[test]
fn test_p4_claude_code_adapter_privacy_idempotency_and_reconciliation() {
    let repo = TempRepo::new("claude_adapter");
    assert!(
        run_cli(repo.path(), &["insights", "enable"])
            .status
            .success()
    );
    assert!(
        run_cli(
            repo.path(),
            &["insights", "adapter", "enable", "claude-code"]
        )
        .status
        .success()
    );

    let secret_tok = "sk-ant-secret-999999999999999";
    let prompt_canary = "TOP_SECRET_USER_PROMPT_CANARY";
    let code_canary = "SECRET_SOURCE_CODE_CANARY_FN";
    let tool_out_canary = "SECRET_TOOL_OUTPUT_CANARY";

    // Deterministic Claude Code stream-json style session:
    // - 1 init (SESSION_START)
    // - 1 user prompt (ignored, canary dropped)
    // - 1 assistant response (PROVIDER_VERIFIED usage: in=1000, cache_read=400, cache_write=100, out=250)
    //   with 3 tool_use blocks: mcp__engram__engram_get_context, mcp__other__search, Bash
    // - 1 user with 3 tool_result blocks (1 error)
    // - 1 api_retry (unmatched because no explicit MODEL_REQUEST in stream-json)
    // - 1 error
    // - 1 result (total_cost_usd = 0.012345 -> exact 12345 micros, RUNTIME_MEASURED estimate!)
    // - 1 unknown progress line (ignored)
    let lines = vec![
        json!({
            "type": "system",
            "subtype": "init",
            "session_id": "cc_ses_1",
            "model": "claude-3-7-sonnet-20250219",
            "timestamp": ts_s(1)
        })
        .to_string(),
        json!({
            "type": "user",
            "session_id": "cc_ses_1",
            "timestamp": ts_s(2),
            "message": { "role": "user", "content": prompt_canary }
        })
        .to_string(),
        json!({
            "type": "assistant",
            "session_id": "cc_ses_1",
            "timestamp": ts_s(3),
            "duration_ms": 120.5,
            "message": {
                "id": "msg_cc_1",
                "model": "claude-3-7-sonnet-20250219",
                "usage": {
                    "input_tokens": 1000,
                    "cache_read_input_tokens": 400,
                    "cache_creation_input_tokens": 100,
                    "output_tokens": 250
                },
                "content": [
                    { "type": "text", "text": code_canary },
                    { "type": "tool_use", "id": "tu_1", "name": "mcp__engram__engram_get_context", "input": { "task": prompt_canary, "key": secret_tok } },
                    { "type": "tool_use", "id": "tu_2", "name": "mcp__other__lookup", "input": { "code": code_canary } },
                    { "type": "tool_use", "id": "tu_3", "name": "Bash", "input": { "cmd": secret_tok } }
                ]
            }
        })
        .to_string(),
        json!({
            "type": "user",
            "session_id": "cc_ses_1",
            "timestamp": ts_s(4),
            "message": {
                "content": [
                    { "type": "tool_result", "tool_use_id": "tu_1", "is_error": false, "content": tool_out_canary },
                    { "type": "tool_result", "tool_use_id": "tu_2", "is_error": false, "content": tool_out_canary },
                    { "type": "tool_result", "tool_use_id": "tu_3", "is_error": true, "content": secret_tok }
                ]
            }
        })
        .to_string(),
        json!({
            "type": "system",
            "subtype": "api_retry",
            "session_id": "cc_ses_1",
            "request_id": "msg_cc_1",
            "retry_number": 1,
            "error_code": format!("429 auth={secret_tok}"),
            "timestamp": ts_s(5)
        })
        .to_string(),
        json!({
            "type": "error",
            "session_id": "cc_ses_1",
            "request_id": "msg_cc_err",
            "error_code": format!("overloaded {}", repo.path().display()),
            "timestamp": ts_s(6)
        })
        .to_string(),
        json!({
            "type": "result",
            "subtype": "success",
            "session_id": "cc_ses_1",
            "duration_ms": 5000.0,
            "total_cost_usd": "0.012345",
            "is_error": false,
            "timestamp": ts_s(7)
        })
        .to_string(),
        json!({ "type": "progress", "detail": prompt_canary }).to_string(),
    ];
    let f = repo.path().join("cc.jsonl");
    write_jsonl(&f, &lines);

    // First ingest.
    let i1 = run_cli(
        repo.path(),
        &[
            "insights",
            "adapter",
            "ingest",
            "claude-code",
            "--input",
            &f.to_string_lossy(),
            "--json",
        ],
    );
    assert!(
        i1.status.success(),
        "{}",
        String::from_utf8_lossy(&i1.stderr)
    );
    let j1: Value = serde_json::from_slice(&i1.stdout).unwrap();
    // 1 init + 1 resp + 3 tool_call + 3 tool_result + 1 retry + 1 error + 1 result = 11 events; 2 ignored lines.
    assert_eq!(j1["accepted_events"], 11);
    assert_eq!(j1["duplicate_events"], 0);
    assert_eq!(j1["ignored_lines"], 2);
    assert_eq!(j1["rejected_lines"], 0);

    // Re-ingest exact same file -> 0 accepted, 11 duplicates (idempotent!).
    let i2 = run_cli(
        repo.path(),
        &[
            "insights",
            "adapter",
            "ingest",
            "claude-code",
            "--input",
            &f.to_string_lossy(),
            "--json",
        ],
    );
    assert!(i2.status.success());
    let j2: Value = serde_json::from_slice(&i2.stdout).unwrap();
    assert_eq!(j2["accepted_events"], 0);
    assert_eq!(j2["duplicate_events"], 11);

    // Verify independent oracle numbers on `stats agent --json`.
    let a_out = run_cli(repo.path(), &["stats", "agent", "--json"]);
    assert!(
        a_out.status.success(),
        "{}",
        String::from_utf8_lossy(&a_out.stderr)
    );
    let a: Value = serde_json::from_slice(&a_out.stdout).unwrap();
    assert_eq!(a["events_total"], 11);
    assert_eq!(a["sessions_observed"], 1);
    assert_eq!(a["sessions_completed"], 1);
    assert_eq!(a["model_requests"], 0); // No explicit MODEL_REQUEST in stream-json
    assert_eq!(a["successful_model_requests"], 1);
    assert_eq!(a["failed_model_requests"], 1);
    assert_eq!(a["model_retries"], 1);
    assert!(a["model_round_trips"].is_null());
    assert_eq!(a["total_agent_tool_calls"], 3);
    assert_eq!(a["engram_mcp_calls"], 1);
    assert_eq!(a["other_mcp_calls"], 1);
    assert_eq!(a["non_mcp_tool_calls"], 1);
    assert_eq!(a["failed_tool_calls"], 1);
    // Disjoint token sums: uncached=1000, cache_read=400, cache_write=100, total_in=1500, out=250, cached_out=null.
    assert_eq!(a["provider_verified_tokens"]["uncached_input_tokens"], 1000);
    assert_eq!(
        a["provider_verified_tokens"]["cache_read_input_tokens"],
        400
    );
    assert_eq!(
        a["provider_verified_tokens"]["cache_write_input_tokens"],
        100
    );
    assert_eq!(a["provider_verified_tokens"]["total_input_tokens"], 1500);
    assert_eq!(a["provider_verified_tokens"]["output_tokens"], 250);
    assert!(a["provider_verified_tokens"]["cached_output_tokens"].is_null());
    // Cost MUST be in `session_summary_costs_by_currency` (from `result`), NEVER mixed into
    // per-response, provider_reported, or externally_asserted buckets!
    assert_eq!(
        a["session_summary_costs_by_currency"]["USD"]["total_micros"],
        12345
    );
    assert_eq!(
        a["session_summary_costs_by_currency"]["USD"]["is_estimate"],
        true
    );
    assert!(
        a["estimated_costs_by_currency"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(
        a["provider_reported_costs_by_currency"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(
        a["externally_asserted_costs_by_currency"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    // Reconciliation: 1 unmatched retry (no MODEL_REQUEST), 11 duplicates logged; NOT complete telemetry!
    assert_eq!(a["reconciliation"]["unmatched_retries"], 1);
    assert_eq!(a["reconciliation"]["duplicate_events_logged"], 11);
    assert_eq!(a["telemetry_coverage"]["is_complete_telemetry"], false);

    // Privacy check: JSON export + CSV export contain ZERO canaries, secrets, or temp path.
    let exp_j = repo.path().join("agent.json");
    let exp_c = repo.path().join("agent.csv");
    assert!(
        run_cli(
            repo.path(),
            &[
                "stats",
                "export",
                "--format",
                "json",
                "-o",
                &exp_j.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    assert!(
        run_cli(
            repo.path(),
            &[
                "stats",
                "export",
                "--format",
                "csv",
                "--agent",
                "-o",
                &exp_c.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    let json_txt = fs::read_to_string(&exp_j).unwrap();
    let csv_txt = fs::read_to_string(&exp_c).unwrap();
    let dir_name = repo.path().file_name().unwrap().to_string_lossy();
    for needle in [
        secret_tok,
        prompt_canary,
        code_canary,
        tool_out_canary,
        dir_name.as_ref(),
    ] {
        assert!(!json_txt.contains(needle), "leak in JSON export: {needle}");
        assert!(!csv_txt.contains(needle), "leak in CSV export: {needle}");
    }
    let rows = parse_csv_rfc4180(&csv_txt);
    assert_eq!(rows.len(), 12, "header + 11 events");
    for r in &rows {
        assert_eq!(r.len(), 28);
    }
    // Check raw JSON export includes agent_events array of 11 events.
    let ej: Value = serde_json::from_str(&json_txt).unwrap();
    assert_eq!(ej["agent_events"].as_array().unwrap().len(), 11);
}

#[test]
fn test_p4_canonical_all_reconciliation_checks_multi_provider_and_deltas() {
    let repo = TempRepo::new("canonical_full");
    assert!(
        run_cli(repo.path(), &["insights", "enable"])
            .status
            .success()
    );
    assert!(
        run_cli(repo.path(), &["insights", "adapter", "enable", "canonical"])
            .status
            .success()
    );

    // Baseline session (b1): complete, provider=anthropic, model=m1, in=1000, cached_in=200, out=200, 1 req, 1 tool.
    // Treatment session (t1): complete, negative savings! in=1400, cached_in=0, out=300, 2 reqs, 2 tools (1 engram_mcp, 1 non_mcp), 1 ENGRAM_OPERATION (15ms).
    // Zero-denom session (z1): complete, in=0, out=50.
    // Different-model session (dm1): complete, model=m2.
    // Anomaly session (bad1): partial (no SESSION_END), missing_response, orphaned_event, unmatched_retry,
    //                         inconsistent_timestamp, invalid_token_accounting (conflicting dup response), cycle!
    // Locally tokenized session (lt1): LOCALLY_TOKENIZED tokens kept strictly separate from PROVIDER_VERIFIED.
    // OpenAI session (oa1): canonical ProviderKind::OpenAi serde tag is `"open_ai"`.
    // Missing token usage stays None!
    let mk = |ev: Value| ev.to_string();
    let lines = vec![
        // b1
        mk(
            json!({"schema_version":"1.0.0","event_id":"b_s","session_id":"b1","event_type":"SESSION_START","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"b_r1","session_id":"b1","request_id":"br1","provider":"anthropic","model":"m1","event_type":"MODEL_REQUEST","timestamp":ts_s(2),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"b_p1","session_id":"b1","request_id":"br1","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(3),"input_tokens":1000,"cached_input_tokens":200,"output_tokens":200,"cached_output_tokens":20,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"b_t1","session_id":"b1","parent_event_id":"b_p1","event_type":"AGENT_TOOL_CALL","timestamp":ts_s(4),"tool_name":"Read","tool_origin":"non_mcp","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"b_e","session_id":"b1","event_type":"SESSION_END","timestamp":ts_s(5),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        // t1 (negative savings: total_in = 1400 vs b1's 1200 -> saved = -200, pct = -16.6667%)
        mk(
            json!({"schema_version":"1.0.0","event_id":"t_s","session_id":"t1","event_type":"SESSION_START","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"t_r1","session_id":"t1","request_id":"tr1","provider":"anthropic","model":"m1","event_type":"MODEL_REQUEST","timestamp":ts_s(2),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"t_p1","session_id":"t1","request_id":"tr1","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(3),"input_tokens":900,"output_tokens":150,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"t_r2","session_id":"t1","request_id":"tr2","provider":"anthropic","model":"m1","event_type":"MODEL_REQUEST","timestamp":ts_s(4),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"t_p2","session_id":"t1","request_id":"tr2","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(5),"input_tokens":500,"output_tokens":150,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"t_tc1","session_id":"t1","event_type":"AGENT_TOOL_CALL","timestamp":ts_s(4),"tool_name":"engram_get_context","tool_origin":"engram_mcp","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"t_op","session_id":"t1","parent_event_id":"t_tc1","event_type":"ENGRAM_OPERATION","timestamp":ts_s(4),"tool_name":"context_build","tool_origin":"engram_mcp","duration_ms":15.0,"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"t_tc2","session_id":"t1","event_type":"AGENT_TOOL_CALL","timestamp":ts_s(5),"tool_name":"Edit","tool_origin":"non_mcp","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"t_e","session_id":"t1","event_type":"SESSION_END","timestamp":ts_s(6),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        // z1 (zero input denominator)
        mk(
            json!({"schema_version":"1.0.0","event_id":"z_s","session_id":"z1","event_type":"SESSION_START","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"z_r1","session_id":"z1","request_id":"zr1","provider":"anthropic","model":"m1","event_type":"MODEL_REQUEST","timestamp":ts_s(2),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"z_p1","session_id":"z1","request_id":"zr1","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(3),"input_tokens":0,"output_tokens":50,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"z_e","session_id":"z1","event_type":"SESSION_END","timestamp":ts_s(4),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        // dm1 (different model)
        mk(
            json!({"schema_version":"1.0.0","event_id":"d_s","session_id":"dm1","event_type":"SESSION_START","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"d_p1","session_id":"dm1","request_id":"dr1","provider":"anthropic","model":"m2","event_type":"MODEL_RESPONSE","timestamp":ts_s(2),"input_tokens":100,"output_tokens":10,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"d_e","session_id":"dm1","event_type":"SESSION_END","timestamp":ts_s(3),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        // lt1 (LOCALLY_TOKENIZED stays isolated)
        mk(
            json!({"schema_version":"1.0.0","event_id":"l_p1","session_id":"lt1","request_id":"lr1","event_type":"MODEL_RESPONSE","timestamp":ts_s(2),"input_tokens":777,"output_tokens":33,"evidence_level":"LOCALLY_TOKENIZED","source_adapter":"canonical"}),
        ),
        // oa1 (OpenAI, missing token usage stays None)
        mk(
            json!({"schema_version":"1.0.0","event_id":"o_p1","session_id":"oa1","request_id":"or1","provider":"open_ai","model":"gpt-4o","event_type":"MODEL_RESPONSE","timestamp":ts_s(2),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        // bad1 (exercises every reconciliation check!)
        mk(
            json!({"schema_version":"1.0.0","event_id":"x_req_miss","session_id":"bad1","request_id":"xm","event_type":"MODEL_REQUEST","timestamp":ts_s(5),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"x_orphan","session_id":"bad1","parent_event_id":"does_not_exist","event_type":"AGENT_TOOL_CALL","tool_name":"Read","tool_origin":"non_mcp","timestamp":ts_s(5),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"x_retry","session_id":"bad1","request_id":"no_such_req","retry_number":1,"event_type":"MODEL_RETRY","timestamp":ts_s(5),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"x_req_ts","session_id":"bad1","request_id":"xts","event_type":"MODEL_REQUEST","timestamp":ts_s(10),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"x_resp_early","session_id":"bad1","request_id":"xts","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(8),"input_tokens":10,"output_tokens":5,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"x_resp_conflict","session_id":"bad1","request_id":"xts","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(11),"input_tokens":99,"output_tokens":5,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"x_cyc1","session_id":"bad1","parent_event_id":"x_cyc2","event_type":"AGENT_TOOL_CALL","tool_name":"A","tool_origin":"non_mcp","timestamp":ts_s(5),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"x_cyc2","session_id":"bad1","parent_event_id":"x_cyc1","event_type":"AGENT_TOOL_CALL","tool_name":"B","tool_origin":"non_mcp","timestamp":ts_s(5),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
    ];
    let f = repo.path().join("canon.jsonl");
    write_jsonl(&f, &lines);
    let ing = run_cli(
        repo.path(),
        &[
            "insights",
            "adapter",
            "ingest",
            "canonical",
            "--input",
            &f.to_string_lossy(),
            "--json",
        ],
    );
    assert!(
        ing.status.success(),
        "{}",
        String::from_utf8_lossy(&ing.stderr)
    );

    // Add a server-side Engram MCP span into t1 so host vs server reconciliation shows side-by-side!
    let mut store = InsightsStore::open(repo.path()).unwrap();
    store
        .record_span(&SpanRecord {
            span_id: "srv_m1".into(),
            session_id: "t1".into(),
            parent_span_id: None,
            span_kind: "mcp_call".into(),
            logical_request_id: None,
            attempt_number: None,
            tool_name: Some("engram_get_context".into()),
            origin: "engram_mcp".into(),
            status: "ok".into(),
            error_code: None,
            started_at: Utc.with_ymd_and_hms(2026, 12, 28, 10, 0, 4).unwrap(),
            ended_at: Some(Utc.with_ymd_and_hms(2026, 12, 28, 10, 0, 4).unwrap()),
            duration_ms: Some(12.5),
            is_engram_overhead: true,
            payload_bytes: None,
            evidence_level: EvidenceLevel::RuntimeMeasured,
            source_kind: "engram_runtime".into(),
            idempotency_key: None,
            metadata: None,
        })
        .unwrap();
    drop(store);

    // Negative savings check: t1 (1400) vs b1 (1200) -> -200 saved!
    let neg_out = run_cli(
        repo.path(),
        &[
            "stats",
            "efficiency",
            "--session",
            "t1",
            "--baseline-session",
            "b1",
            "--json",
        ],
    );
    assert!(
        neg_out.status.success(),
        "{}",
        String::from_utf8_lossy(&neg_out.stderr)
    );
    let neg_j: Value = serde_json::from_slice(&neg_out.stdout).unwrap();
    assert_eq!(neg_j["observed"]["engram_mcp_calls"], 1);
    assert_eq!(neg_j["observed"]["engram_mcp_server_recorded_calls"], 1);
    assert_eq!(neg_j["observed"]["engram_context_overhead_ms"], 12.5);
    assert_eq!(neg_j["observed"]["engram_operation_overhead_ms"], 15.0);
    assert_eq!(neg_j["agent_comparison"]["comparable"], true);
    assert_eq!(
        neg_j["agent_comparison"]["provider_verified_delta"]["net_input_tokens_saved"]["value"],
        -200
    );
    assert_eq!(
        neg_j["agent_comparison"]["provider_verified_delta"]["input_token_savings_percent"]["denominator"],
        1200
    );
    assert_eq!(
        neg_j["agent_comparison"]["provider_verified_delta"]["input_token_savings_percent"]["numerator"],
        -200
    );
    let pct_val = neg_j["agent_comparison"]["provider_verified_delta"]["input_token_savings_percent"]["percent"]["value"]
        .as_f64()
        .expect("input_token_savings_percent.percent.value must be available");
    assert!(
        (pct_val - (-200.0 / 1200.0 * 100.0)).abs() < 1e-6,
        "expected ~-16.6667%, got {pct_val}"
    );
    assert_eq!(neg_j["agent_comparison"]["model_request_delta"], 1);
    assert_eq!(neg_j["agent_comparison"]["tool_call_delta"], 1);
    assert!(neg_j["agent_comparison"]["locally_tokenized_delta"].is_null());

    // Zero denominator check: t1 vs z1 -> ZERO_DENOMINATOR.
    let z_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &[
                "stats",
                "efficiency",
                "--session",
                "t1",
                "--baseline-session",
                "z1",
                "--json",
            ],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(
        z_j["agent_comparison"]["provider_verified_delta"]["input_token_savings_percent"]["percent"]
            ["reason"],
        "ZERO_DENOMINATOR"
    );

    // Model mismatch rejected as incompatible.
    let dm_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &[
                "stats",
                "efficiency",
                "--session",
                "dm1",
                "--baseline-session",
                "b1",
                "--json",
            ],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(dm_j["agent_comparison"]["comparable"], false);
    assert!(
        dm_j["agent_comparison"]["incompatible_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "MODEL_MISMATCH")
    );

    // Missing token usage on oa1 stays null (never 0).
    let oa_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &["stats", "agent", "--session", "oa1", "--json"],
        )
        .stdout,
    )
    .unwrap();
    assert!(oa_j["provider_verified_tokens"]["total_input_tokens"].is_null());
    assert!(oa_j["locally_tokenized_tokens"]["total_input_tokens"].is_null());

    // Local tokens on lt1 stay strictly separate from provider tokens.
    let lt_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &["stats", "agent", "--session", "lt1", "--json"],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(lt_j["locally_tokenized_tokens"]["total_input_tokens"], 777);
    assert!(lt_j["provider_verified_tokens"]["total_input_tokens"].is_null());

    // All reconciliation checks fire on bad1!
    let bad_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &["stats", "agent", "--session", "bad1", "--json"],
        )
        .stdout,
    )
    .unwrap();
    let rec = &bad_j["reconciliation"];
    assert_eq!(rec["partial_sessions"], 1);
    assert_eq!(rec["missing_responses"], 1);
    assert_eq!(rec["orphaned_events"], 1);
    assert_eq!(rec["unmatched_retries"], 1);
    assert_eq!(rec["inconsistent_timestamps"], 1);
    assert_eq!(rec["invalid_token_accounting"], 1);
    assert_eq!(rec["inconsistent_parent_child"], 1);
    assert_eq!(bad_j["telemetry_coverage"]["is_complete_telemetry"], false);

    // Add a duplicate MODEL_RESPONSE with same request_id + cost -> MUST NOT double-count!
    let dup_lines = vec![
        mk(
            json!({"schema_version":"1.0.0","event_id":"c_s","session_id":"cdup","event_type":"SESSION_START","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"c_p1","session_id":"cdup","request_id":"cr1","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(2),"input_tokens":100,"output_tokens":10,"currency":"USD","cost_micros":500,"cost_is_estimate":false,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"c_p1_dup","session_id":"cdup","request_id":"cr1","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(3),"input_tokens":100,"output_tokens":10,"currency":"USD","cost_micros":500,"cost_is_estimate":false,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"c_e","session_id":"cdup","event_type":"SESSION_END","timestamp":ts_s(4),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        // Partial tokens across 2 responses must fail closed (None total, never treating missing response as 0).
        mk(
            json!({"schema_version":"1.0.0","event_id":"pt_s","session_id":"pt1","event_type":"SESSION_START","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"pt_p1","session_id":"pt1","request_id":"pr1","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(2),"input_tokens":100,"output_tokens":10,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"pt_p2","session_id":"pt1","request_id":"pr2","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(3),"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"pt_e","session_id":"pt1","event_type":"SESSION_END","timestamp":ts_s(4),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
    ];
    let df = repo.path().join("dup_pt.jsonl");
    write_jsonl(&df, &dup_lines);
    assert!(
        run_cli(
            repo.path(),
            &[
                "insights",
                "adapter",
                "ingest",
                "canonical",
                "--input",
                &df.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    let cd_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &["stats", "agent", "--session", "cdup", "--json"],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(
        cd_j["provider_reported_costs_by_currency"]["USD"]["total_micros"],
        500
    );
    assert_eq!(cd_j["provider_verified_tokens"]["total_input_tokens"], 100);
    assert_eq!(cd_j["reconciliation"]["inconsistent_parent_child"], 1);
    let pt_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &["stats", "agent", "--session", "pt1", "--json"],
        )
        .stdout,
    )
    .unwrap();
    assert!(pt_j["provider_verified_tokens"]["total_input_tokens"].is_null());
    assert!(pt_j["provider_verified_tokens"]["output_tokens"].is_null());
    // Mid-session --since MUST include full session lifecycle (no false partial_sessions).
    let since_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &[
                "stats",
                "agent",
                "--session",
                "t1",
                "--since",
                &ts_s(5),
                "--json",
            ],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(since_j["sessions_completed"], 1);
    assert_eq!(since_j["reconciliation"]["partial_sessions"], 0);
    assert_eq!(since_j["reconciliation"]["orphaned_events"], 0);

    // Partial cache bucket across 2 responses MUST set total_input_tokens = None and reject efficiency comparison.
    let pc_lines = vec![
        mk(
            json!({"schema_version":"1.0.0","event_id":"pc_s","session_id":"pc1","event_type":"SESSION_START","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"pc_p1","session_id":"pc1","request_id":"pcr1","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(2),"input_tokens":100,"cached_input_tokens":50,"output_tokens":10,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"pc_p2","session_id":"pc1","request_id":"pcr2","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts_s(3),"input_tokens":100,"output_tokens":10,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"pc_e","session_id":"pc1","event_type":"SESSION_END","timestamp":ts_s(4),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
    ];
    let pcf = repo.path().join("pc.jsonl");
    write_jsonl(&pcf, &pc_lines);
    assert!(
        run_cli(
            repo.path(),
            &[
                "insights",
                "adapter",
                "ingest",
                "canonical",
                "--input",
                &pcf.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    let pc_j: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &["stats", "agent", "--session", "pc1", "--json"],
        )
        .stdout,
    )
    .unwrap();
    assert!(pc_j["provider_verified_tokens"]["total_input_tokens"].is_null());
    assert!(pc_j["provider_verified_tokens"]["cache_read_input_tokens"].is_null());
    assert!(
        pc_j["provider_verified_tokens"]["incomplete_token_responses"]
            .as_u64()
            .unwrap()
            >= 1
    );
    let pc_eff: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &[
                "stats",
                "efficiency",
                "--session",
                "pc1",
                "--baseline-session",
                "b1",
                "--json",
            ],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(pc_eff["agent_comparison"]["comparable"], false);
    assert!(
        pc_eff["agent_comparison"]["incompatible_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "INCOMPLETE_TOKEN_BUCKETS")
    );
    // Reconciliation-dirty session rejected by efficiency comparison.
    let bad_eff: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &[
                "stats",
                "efficiency",
                "--session",
                "bad1",
                "--baseline-session",
                "b1",
                "--json",
            ],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(bad_eff["agent_comparison"]["comparable"], false);
    assert!(
        bad_eff["agent_comparison"]["incompatible_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "RECONCILIATION_ISSUES")
    );

    // Agent purge deletes ONLY agent telemetry, keeping core `srv_m1` span intact!
    assert!(
        !run_cli(repo.path(), &["insights", "adapter", "purge"])
            .status
            .success()
    );
    let p_out = run_cli(
        repo.path(),
        &["insights", "adapter", "purge", "--confirm", "--json"],
    );
    assert!(p_out.status.success());
    let p_j: Value = serde_json::from_slice(&p_out.stdout).unwrap();
    assert!(p_j["deleted_events"].as_u64().unwrap() > 0);
    let ses_t1: Value =
        serde_json::from_slice(&run_cli(repo.path(), &["stats", "session", "t1", "--json"]).stdout)
            .unwrap();
    assert_eq!(ses_t1["mcp_call_count"], 1);
}

#[test]
fn test_p4_malformed_oversized_unknown_schema_and_validation_rejections() {
    let repo = TempRepo::new("rejections");
    assert!(
        run_cli(repo.path(), &["insights", "enable"])
            .status
            .success()
    );
    assert!(
        run_cli(repo.path(), &["insights", "adapter", "enable", "canonical"])
            .status
            .success()
    );

    let pad = "a".repeat(MAX_AGENT_EVENT_BYTES + 200);
    let bad_lines = vec![
        "{not json".to_string(),
        json!({"schema_version":"2.0.0","event_id":"e1","session_id":"s1","event_type":"MODEL_REQUEST","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}).to_string(),
        json!({"schema_version":"1.0.0","event_id":"e2","session_id":"s1","event_type":"MODEL_REQUEST","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical","prompt":"leak!"}).to_string(),
        json!({"schema_version":"1.0.0","event_id":"e3","session_id":"s1","event_type":"MODEL_REQUEST","timestamp":"not-a-timestamp","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}).to_string(),
        json!({"schema_version":"1.0.0","event_id":"e4","session_id":"s1","event_type":"MODEL_RESPONSE","timestamp":ts_s(1),"provider":"anthropic","model":"m1","input_tokens":10,"output_tokens":5,"cached_output_tokens":99,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}).to_string(),
        json!({"schema_version":"1.0.0","event_id":"e5","session_id":"s1","event_type":"MODEL_RESPONSE","timestamp":ts_s(1),"provider":"anthropic","model":"m1","currency":"USD","cost_micros":500,"cost_is_estimate":true,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}).to_string(),
        json!({"schema_version":"1.0.0","event_id":"e6","session_id":"s1","event_type":"SESSION_END","timestamp":ts_s(1),"provider":"anthropic","currency":"USD","cost_micros":500,"cost_is_estimate":false,"evidence_level":"EXTERNALLY_ASSERTED_STRUCTURALLY_VALIDATED_OFFLINE","source_adapter":"canonical"}).to_string(),
        json!({"schema_version":"1.0.0","event_id":"e7","session_id":"s1","event_type":"MODEL_RETRY","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}).to_string(),
        json!({"schema_version":"1.0.0","event_id":"e8","session_id":"s1","event_type":"MODEL_REQUEST","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"claude-code"}).to_string(),
        json!({"schema_version":"1.0.0","event_id":"e9","session_id":"s1","event_type":"MODEL_REQUEST","timestamp":ts_s(1),"duration_ms":-1.0,"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}).to_string(),
        json!({"schema_version":"1.0.0","event_id":"e10","session_id":"s1","event_type":"MODEL_REQUEST","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical","pad":pad}).to_string(),
    ];
    let f = repo.path().join("bad.jsonl");
    write_jsonl(&f, &bad_lines);
    let out = run_cli(
        repo.path(),
        &[
            "insights",
            "adapter",
            "ingest",
            "canonical",
            "--input",
            &f.to_string_lossy(),
            "--json",
        ],
    );
    // Must exit non-zero and reject ALL 11 invalid lines with 0 accepted!
    assert!(!out.status.success());
    let rep: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rep["accepted_events"], 0);
    assert_eq!(rep["rejected_lines"], bad_lines.len());

    // Direct decimal parser checks.
    assert_eq!(parse_decimal_usd_to_micros(&json!("0.000001")).unwrap(), 1);
    assert_eq!(
        parse_decimal_usd_to_micros(&json!(1.25)).unwrap(),
        1_250_000
    );
    assert!(parse_decimal_usd_to_micros(&json!("-0.01")).is_err());
    assert!(parse_decimal_usd_to_micros(&json!("1e-5")).is_err());
    assert!(parse_decimal_usd_to_micros(&json!("0.0000001")).is_err());

    // Raw JSON token precision check via ClaudeCodeAdapter (prevents IEEE-754 f64 coercion bypass).
    let cc_sci = json!({"type":"result","subtype":"success","session_id":"s_sci","total_cost_usd":0,"timestamp":ts_s(1)})
        .to_string()
        .replace(":0,", ":1e-5,");
    let cc_excess = json!({"type":"result","subtype":"success","session_id":"s_exc","total_cost_usd":0,"timestamp":ts_s(1)})
        .to_string()
        .replace(":0,", ":0.12345600000000001,");
    let cc_big_exact = json!({"type":"result","subtype":"success","session_id":"s_big","total_cost_usd":0,"timestamp":ts_s(1)})
        .to_string()
        .replace(":0,", ":1000000000.000001,");
    let cc_dup_cost = r#"{"type":"result","subtype":"success","session_id":"s_dup","total_cost_usd":0.01,"total_cost_usd":9.99,"timestamp":"2026-12-28T10:00:01+00:00"}"#;
    let cc_adapter = engram::insights::ClaudeCodeAdapter;
    assert!(engram::insights::AgentAdapter::parse_line(&cc_adapter, cc_dup_cost).is_err());
    assert!(engram::insights::AgentAdapter::parse_line(&cc_adapter, &cc_sci).is_err());
    assert!(engram::insights::AgentAdapter::parse_line(&cc_adapter, &cc_excess).is_err());
    match engram::insights::AgentAdapter::parse_line(&cc_adapter, &cc_big_exact).unwrap() {
        engram::insights::ParseLineOutcome::Events(evs) => {
            assert_eq!(evs[0].cost_micros, Some(1_000_000_000_000_001));
        }
        _ => panic!("expected SessionEnd event"),
    }

    // Spaced Windows path redaction check.
    let scrubbed = engram::insights::redact_diagnostic(
        r"failed at C:\Users\Amal P S\OneDrive\Projects\Engram\secret.txt",
    );
    assert!(
        !scrubbed.contains("Amal P S"),
        "spaced path leaked: {scrubbed}"
    );
    assert!(
        !scrubbed.contains("OneDrive"),
        "spaced path leaked: {scrubbed}"
    );
    // Formula injection in canonical CSV export.
    let inj_path = repo.path().join("inj.jsonl");
    write_jsonl(
        &inj_path,
        &[json!({"schema_version":"1.0.0","event_id":"inj1","session_id":"s_inj","event_type":"MODEL_ERROR","error_code":"=SUM(A1)","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}).to_string()],
    );
    assert!(
        run_cli(
            repo.path(),
            &[
                "insights",
                "adapter",
                "ingest",
                "canonical",
                "--input",
                &inj_path.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    let inj_csv = repo.path().join("inj.csv");
    assert!(
        run_cli(
            repo.path(),
            &[
                "stats",
                "export",
                "--format",
                "csv",
                "--agent",
                "-o",
                &inj_csv.to_string_lossy()
            ]
        )
        .status
        .success()
    );
    let inj_rows = parse_csv_rfc4180(&fs::read_to_string(&inj_csv).unwrap());
    assert_eq!(inj_rows[1][26], "'=SUM(A1)");
}

#[test]
fn test_p4_v1_to_v2_migration_preserves_data_and_degrades_readonly() {
    let repo = TempRepo::new("v1_to_v2");
    fs::create_dir_all(repo.path().join(".engram")).unwrap();
    let db = repo.path().join(".engram").join("insights.db");
    // Build a genuine schema v1 DB (no insights_agent_events table).
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE insights_schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL, description TEXT NOT NULL);
         CREATE TABLE insights_metadata (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE insights_sessions (
             session_id TEXT PRIMARY KEY, repo_id TEXT NOT NULL, revision TEXT, runtime_id TEXT NOT NULL,
             arm TEXT NOT NULL, pair_id TEXT, status TEXT NOT NULL, incomplete_reason TEXT,
             started_at TEXT NOT NULL, ended_at TEXT, e2e_duration_ms REAL, dropped_events_count INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE insights_spans (
             span_id TEXT PRIMARY KEY, session_id TEXT NOT NULL, parent_span_id TEXT, span_kind TEXT NOT NULL,
             logical_request_id TEXT, attempt_number INTEGER, tool_name TEXT, origin TEXT NOT NULL,
             status TEXT NOT NULL, error_code TEXT, started_at TEXT NOT NULL, ended_at TEXT, duration_ms REAL,
             is_engram_overhead INTEGER NOT NULL DEFAULT 0, payload_bytes INTEGER, evidence_level TEXT NOT NULL,
             source_kind TEXT NOT NULL, idempotency_key TEXT UNIQUE, metadata_json TEXT,
             FOREIGN KEY(session_id) REFERENCES insights_sessions(session_id) ON DELETE CASCADE
         );
         INSERT INTO insights_schema_migrations VALUES (1, '2026-12-28T00:00:00Z', 'v1');
         INSERT INTO insights_metadata VALUES ('schema_version', '1');
         INSERT INTO insights_sessions VALUES ('old_s1', 'repo1', 'r1', 'cli', 'standalone', NULL, 'completed', NULL, '2026-12-28T00:00:00Z', '2026-12-28T00:01:00Z', 60000.0, 0);",
    )
    .unwrap();
    drop(conn);

    // Read-only `stats agent` and `adapter purge --confirm` succeed on v1 DB without upgrading it.
    let ro = run_cli(repo.path(), &["stats", "agent", "--json"]);
    assert!(
        ro.status.success(),
        "{}",
        String::from_utf8_lossy(&ro.stderr)
    );
    let roj: Value = serde_json::from_slice(&ro.stdout).unwrap();
    assert_eq!(roj["database_available"], true);
    assert_eq!(roj["agent_schema_available"], false);
    assert!(
        run_cli(repo.path(), &["insights", "adapter", "purge", "--confirm"])
            .status
            .success()
    );
    let v_still_1: u32 = Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT MAX(version) FROM insights_schema_migrations",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(v_still_1, 1);

    // Opening read-write migrates v1 -> v2 and preserves `old_s1`.
    let mut store = InsightsStore::open(repo.path()).unwrap();
    assert_eq!(store.schema_version().unwrap(), 2);
    assert!(store.load_session("old_s1").unwrap().is_some());
    store
        .record_agent_event(
            repo.path(),
            &AgentTelemetryEvent {
                schema_version: "1.0.0".into(),
                event_id: "ev_migrated".into(),
                session_id: "old_s1".into(),
                parent_event_id: None,
                request_id: None,
                provider: Some(ProviderKind::Anthropic),
                model: None,
                event_type: AgentEventType::SessionStart,
                timestamp: Utc.with_ymd_and_hms(2026, 12, 28, 10, 0, 1).unwrap(),
                input_tokens: None,
                output_tokens: None,
                cached_input_tokens: None,
                cache_write_input_tokens: None,
                cached_output_tokens: None,
                tool_name: None,
                tool_origin: None,
                tool_success: None,
                retry_number: None,
                duration_ms: None,
                currency: None,
                cost_micros: None,
                cost_is_estimate: None,
                cost_trust_boundary: None,
                error_code: None,
                evidence_level: AgentEventEvidence::RuntimeMeasured,
                source_adapter: "canonical".into(),
                idempotency_key: None,
                session_status: None,
            },
        )
        .unwrap();
    drop(store);

    // Ensure v1-created `old_s1` stayed completed and agent query reports 1 event.
    set_insights_enabled(repo.path(), true, Some(90)).unwrap();
    let check_conn = Connection::open(&db).unwrap();
    let st: String = check_conn
        .query_row(
            "SELECT status FROM insights_sessions WHERE session_id = 'old_s1'",
            params![],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(st, "completed");
    let post_mig: Value = serde_json::from_slice(
        &run_cli(
            repo.path(),
            &["stats", "agent", "--session", "old_s1", "--json"],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(post_mig["events_total"], 1);
}
