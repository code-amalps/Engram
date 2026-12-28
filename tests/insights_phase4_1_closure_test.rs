//! Independent-oracle closure tests for Efficiency Insights Phase 4.1:
//! - Duplicate and conflicting `SESSION_END` cost accounting & same-ID tamper rejection
//! - Consistent JSON / CSV export filtering (`--session`, `--status`, `--since`, `--offset`, `--limit`)
//! - Synthetic Claude Code `stream-json` compatibility smoke test ($0, zero live inference)
//! - Evidence-level & `PROVIDER_VERIFIED` cost-boundary audit regression tests

use chrono::{TimeZone, Utc};
use engram::insights::{
    AgentEventEvidence, AgentEventType, AgentTelemetryEvent, EvidenceLevel, InsightsStore,
    MeasurementSource, ProviderKind, SessionStatus, build_agent_stats_report,
    export_agent_events_csv, export_stats, report::OFFLINE_INVOICE_TRUST_BOUNDARY,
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
        let dir =
            std::env::temp_dir().join(format!("engram_insights_p4_1_{tag}_{}", Uuid::new_v4()));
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

fn ts_s(sec: u32) -> String {
    Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, sec)
        .unwrap()
        .to_rfc3339()
}

fn enable_adapters(root: &Path, adapters: &[&str]) {
    let r = run_cli(root, &["insights", "enable"]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    for a in adapters {
        let ra = run_cli(root, &["insights", "adapter", "enable", a]);
        assert!(
            ra.status.success(),
            "{}",
            String::from_utf8_lossy(&ra.stderr)
        );
    }
}

fn write_jsonl(path: &Path, lines: &[String]) {
    fs::write(path, format!("{}\n", lines.join("\n"))).unwrap();
}

fn ingest_canonical(root: &Path, path: &Path) -> Value {
    let out = run_cli(
        root,
        &[
            "insights",
            "adapter",
            "ingest",
            "canonical",
            "--input",
            &path.to_string_lossy(),
            "--json",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn ingest_canonical_expect_reject(root: &Path, path: &Path) -> Value {
    let out = run_cli(
        root,
        &[
            "insights",
            "adapter",
            "ingest",
            "canonical",
            "--input",
            &path.to_string_lossy(),
            "--json",
        ],
    );
    assert!(
        !out.status.success(),
        "expected non-zero exit when lines are rejected"
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn ingest_claude_expect_reject(root: &Path, path: &Path) -> Value {
    let out = run_cli(
        root,
        &[
            "insights",
            "adapter",
            "ingest",
            "claude-code",
            "--input",
            &path.to_string_lossy(),
            "--json",
        ],
    );
    assert!(
        !out.status.success(),
        "expected non-zero exit when lines are rejected"
    );
    serde_json::from_slice(&out.stdout).unwrap()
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

fn mk(v: Value) -> String {
    serde_json::to_string(&v).unwrap()
}

#[test]
fn test_p4_1_duplicate_and_conflicting_session_end_accounting() {
    let repo = TempRepo::new("session_end_dedup");
    enable_adapters(repo.path(), &["canonical"]);

    // Case A & B & C & D:
    // - s_same_id: identical duplicate SESSION_END (same event_id) across repeated runs
    //   plus a later tampered replay (same event_id, different cost_micros & currency).
    let s1 = repo.path().join("s1.jsonl");
    write_jsonl(
        &s1,
        &[
            mk(json!({
                "schema_version":"1.0.0","event_id":"s1_start","session_id":"s_same_id",
                "event_type":"SESSION_START","timestamp":ts_s(1),
                "evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"s1_end","session_id":"s_same_id",
                "event_type":"SESSION_END","timestamp":ts_s(10),"duration_ms":9000.0,
                "currency":"USD","cost_micros":1_250_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            // Identical duplicate in same ingest run (same event_id + identical content).
            mk(json!({
                "schema_version":"1.0.0","event_id":"s1_end","session_id":"s_same_id",
                "event_type":"SESSION_END","timestamp":ts_s(10),"duration_ms":9000.0,
                "currency":"USD","cost_micros":1_250_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
        ],
    );
    let r1 = ingest_canonical(repo.path(), &s1);
    assert_eq!(r1["accepted_events"], 2);
    assert_eq!(r1["duplicate_events"], 1);
    assert_eq!(r1["rejected_lines"], 0);

    // Repeated ingest run (full replay): zero new accepts, zero cost inflation.
    let r2 = ingest_canonical(repo.path(), &s1);
    assert_eq!(r2["accepted_events"], 0);
    assert_eq!(r2["duplicate_events"], 3);
    assert_eq!(r2["rejected_lines"], 0);

    // Same event_id with DIFFERENT cost_micros & currency -> MUST reject and preserve original!
    let s1_tamper = repo.path().join("s1_tamper.jsonl");
    write_jsonl(
        &s1_tamper,
        &[
            mk(json!({
                "schema_version":"1.0.0","event_id":"s1_end","session_id":"s_same_id",
                "event_type":"SESSION_END","timestamp":ts_s(10),"duration_ms":9000.0,
                "currency":"USD","cost_micros":9_999_999,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"s1_end","session_id":"s_same_id",
                "event_type":"SESSION_END","timestamp":ts_s(10),"duration_ms":9000.0,
                "currency":"EUR","cost_micros":1_250_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
        ],
    );
    let r3 = ingest_canonical_expect_reject(repo.path(), &s1_tamper);
    assert_eq!(r3["accepted_events"], 0);
    assert_eq!(r3["duplicate_events"], 0);
    assert_eq!(r3["rejected_lines"], 2);
    let j_s1 = build_agent_stats_report(repo.path(), Some("s_same_id"), None).unwrap();
    // Independent oracle: s_same_id summary cost MUST equal exactly 1_250_000 USD (count = 1).
    assert_eq!(
        j_s1.session_summary_costs_by_currency["USD"].total_micros,
        1_250_000
    );
    assert_eq!(
        j_s1.session_summary_costs_by_currency["USD"].record_count,
        1
    );
    assert!(!j_s1.session_summary_costs_by_currency.contains_key("EUR"));
    assert_eq!(j_s1.sessions_completed, 1);
    assert_eq!(j_s1.reconciliation.rejected_lines_logged, 2);

    // Case C: Different event_ids with IDENTICAL session summary content -> idempotent (counted once).
    let s_diff_id = repo.path().join("s_diff_id.jsonl");
    write_jsonl(
        &s_diff_id,
        &[
            mk(json!({
                "schema_version":"1.0.0","event_id":"d_start","session_id":"s_diff_same",
                "event_type":"SESSION_START","timestamp":ts_s(1),
                "evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"d_end_a","session_id":"s_diff_same",
                "event_type":"SESSION_END","timestamp":ts_s(12),"duration_ms":11000.0,
                "currency":"USD","cost_micros":2_000_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"d_end_b","session_id":"s_diff_same",
                "event_type":"SESSION_END","timestamp":ts_s(12),"duration_ms":11000.0,
                "currency":"USD","cost_micros":2_000_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
        ],
    );
    let rd = ingest_canonical(repo.path(), &s_diff_id);
    assert_eq!(rd["accepted_events"], 3);
    let j_diff = build_agent_stats_report(repo.path(), Some("s_diff_same"), None).unwrap();
    // Independent oracle: 2_000_000 USD counted ONCE, NOT 4_000_000.
    assert_eq!(
        j_diff.session_summary_costs_by_currency["USD"].total_micros,
        2_000_000
    );
    assert_eq!(
        j_diff.session_summary_costs_by_currency["USD"].record_count,
        1
    );
    assert_eq!(j_diff.sessions_completed, 1);
    assert_eq!(j_diff.sessions_partial_or_incomplete, 0);
    assert_eq!(j_diff.reconciliation.total_issues, 0);

    // Case E: Conflicting currencies (USD then EUR, different event_ids).
    let s_cur = repo.path().join("s_cur.jsonl");
    write_jsonl(
        &s_cur,
        &[
            mk(json!({
                "schema_version":"1.0.0","event_id":"c_start","session_id":"s_cur_conflict",
                "event_type":"SESSION_START","timestamp":ts_s(1),
                "evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"c_end_1","session_id":"s_cur_conflict",
                "event_type":"SESSION_END","timestamp":ts_s(10),
                "currency":"USD","cost_micros":500_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"c_end_2","session_id":"s_cur_conflict",
                "event_type":"SESSION_END","timestamp":ts_s(10),
                "currency":"EUR","cost_micros":450_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
        ],
    );
    ingest_canonical(repo.path(), &s_cur);
    let j_cur = build_agent_stats_report(repo.path(), Some("s_cur_conflict"), None).unwrap();
    assert_eq!(
        j_cur.session_summary_costs_by_currency["USD"].total_micros,
        500_000
    );
    assert!(!j_cur.session_summary_costs_by_currency.contains_key("EUR"));
    assert_eq!(j_cur.sessions_completed, 0);
    assert_eq!(j_cur.sessions_partial_or_incomplete, 1);
    assert_eq!(j_cur.reconciliation.invalid_token_accounting, 1);
    assert_eq!(j_cur.reconciliation.partial_sessions, 1);
    assert!(j_cur.reconciliation.total_issues >= 2);

    // Case F: Conflicting cost amounts (same currency USD, different event_ids).
    let s_amt = repo.path().join("s_amt.jsonl");
    write_jsonl(
        &s_amt,
        &[
            mk(json!({
                "schema_version":"1.0.0","event_id":"a_start","session_id":"s_amt_conflict",
                "event_type":"SESSION_START","timestamp":ts_s(1),
                "evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"a_end_1","session_id":"s_amt_conflict",
                "event_type":"SESSION_END","timestamp":ts_s(10),
                "currency":"USD","cost_micros":700_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"a_end_2","session_id":"s_amt_conflict",
                "event_type":"SESSION_END","timestamp":ts_s(11),
                "currency":"USD","cost_micros":999_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
        ],
    );
    ingest_canonical(repo.path(), &s_amt);
    let j_amt = build_agent_stats_report(repo.path(), Some("s_amt_conflict"), None).unwrap();
    // Original anchor retained (700_000), NEVER summed (1_699_000) or overwritten (999_000).
    assert_eq!(
        j_amt.session_summary_costs_by_currency["USD"].total_micros,
        700_000
    );
    assert_eq!(
        j_amt.session_summary_costs_by_currency["USD"].record_count,
        1
    );
    assert_eq!(j_amt.sessions_completed, 0);
    assert_eq!(j_amt.sessions_partial_or_incomplete, 1);
    assert_eq!(j_amt.reconciliation.invalid_token_accounting, 1);
    assert_eq!(j_amt.reconciliation.inconsistent_timestamps, 1);
    assert_eq!(j_amt.reconciliation.inconsistent_parent_child, 0);

    // Case G: Partial session followed by a valid `completed` SESSION_END (different event_ids).
    let s_part = repo.path().join("s_part.jsonl");
    write_jsonl(
        &s_part,
        &[
            mk(json!({
                "schema_version":"1.0.0","event_id":"p_start","session_id":"s_part_then_ok",
                "event_type":"SESSION_START","timestamp":ts_s(1),
                "evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"p_end_partial","session_id":"s_part_then_ok",
                "event_type":"SESSION_END","timestamp":ts_s(5),
                "session_status":"partial","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"p_end_completed","session_id":"s_part_then_ok",
                "event_type":"SESSION_END","timestamp":ts_s(10),"duration_ms":9000.0,
                "currency":"USD","cost_micros":300_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
        ],
    );
    ingest_canonical(repo.path(), &s_part);
    let j_part = build_agent_stats_report(repo.path(), Some("s_part_then_ok"), None).unwrap();
    assert_eq!(j_part.sessions_completed, 0);
    assert_eq!(j_part.sessions_partial_or_incomplete, 1);
    assert_eq!(j_part.reconciliation.partial_sessions, 1);
    assert_eq!(j_part.reconciliation.inconsistent_parent_child, 1);
    assert_eq!(j_part.reconciliation.inconsistent_timestamps, 1);
    assert_eq!(j_part.reconciliation.invalid_token_accounting, 1);
    // Second conflicting end MUST NOT inject its cost over the partial anchor.
    assert!(j_part.session_summary_costs_by_currency.is_empty());

    // Case G2: Reverse ingestion order (`completed` t=10 ingested before `partial` t=5)
    // AND reverse timestamp order (`completed` t=5 with cost + `partial` t=10 without cost).
    let s_rev = repo.path().join("s_rev.jsonl");
    write_jsonl(
        &s_rev,
        &[
            mk(json!({
                "schema_version":"1.0.0","event_id":"ri_start","session_id":"s_rev_ingest",
                "event_type":"SESSION_START","timestamp":ts_s(1),
                "evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"ri_end_ok","session_id":"s_rev_ingest",
                "event_type":"SESSION_END","timestamp":ts_s(10),
                "currency":"USD","cost_micros":300_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"ri_end_part","session_id":"s_rev_ingest",
                "event_type":"SESSION_END","timestamp":ts_s(5),
                "session_status":"partial","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"rt_start","session_id":"s_rev_ts",
                "event_type":"SESSION_START","timestamp":ts_s(1),
                "evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"rt_end_ok","session_id":"s_rev_ts",
                "event_type":"SESSION_END","timestamp":ts_s(5),
                "currency":"USD","cost_micros":400_000,"cost_is_estimate":true,
                "session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"rt_end_part","session_id":"s_rev_ts",
                "event_type":"SESSION_END","timestamp":ts_s(10),
                "session_status":"partial","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"
            })),
        ],
    );
    ingest_canonical(repo.path(), &s_rev);
    for rev_sid in ["s_rev_ingest", "s_rev_ts"] {
        let jr = build_agent_stats_report(repo.path(), Some(rev_sid), None).unwrap();
        assert_eq!(jr.sessions_completed, 0, "{rev_sid} must not be completed");
        assert_eq!(jr.sessions_partial_or_incomplete, 1);
        assert_eq!(jr.reconciliation.partial_sessions, 1);
        assert_eq!(jr.reconciliation.inconsistent_parent_child, 1);
        assert_eq!(jr.reconciliation.inconsistent_timestamps, 1);
        assert_eq!(jr.reconciliation.invalid_token_accounting, 1);
        assert!(
            jr.session_summary_costs_by_currency.is_empty(),
            "{rev_sid} must not absorb conflicting completed cost"
        );
    }

    // Verify DB downgraded conflicted `completed` sessions to `partial` while keeping `s_diff_same` `completed`
    // and preserving ALL conflicting rows for auditability.
    let conn = Connection::open(repo.path().join(".engram/insights.db")).unwrap();
    for (sid, exp_status) in [
        ("s_same_id", "completed"),
        ("s_diff_same", "completed"),
        ("s_cur_conflict", "partial"),
        ("s_amt_conflict", "partial"),
        ("s_part_then_ok", "partial"),
        ("s_rev_ingest", "partial"),
        ("s_rev_ts", "partial"),
    ] {
        let st: String = conn
            .query_row(
                "SELECT status FROM insights_sessions WHERE session_id = ?1",
                params![sid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(st, exp_status, "unexpected DB status for {sid}");
    }
    let raw_end_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM insights_agent_events WHERE session_id = 's_part_then_ok' AND event_type = 'SESSION_END'",
            params![],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(raw_end_cnt, 2);

    // Case H: duration_ms normalization (-0.0 vs +0.0 idempotent) and conflicting duration_ms.
    let s_dur = repo.path().join("s_dur.jsonl");
    write_jsonl(
        &s_dur,
        &[
            mk(
                json!({"schema_version":"1.0.0","event_id":"dz_s","session_id":"s_dur_zero","event_type":"SESSION_START","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"dz_e1","session_id":"s_dur_zero","event_type":"SESSION_END","timestamp":ts_s(2),"duration_ms":0.0,"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"dz_e2","session_id":"s_dur_zero","event_type":"SESSION_END","timestamp":ts_s(2),"duration_ms":-0.0,"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"dc_s","session_id":"s_dur_conf","event_type":"SESSION_START","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"dc_e1","session_id":"s_dur_conf","event_type":"SESSION_END","timestamp":ts_s(2),"duration_ms":100.0,"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"dc_e2","session_id":"s_dur_conf","event_type":"SESSION_END","timestamp":ts_s(2),"duration_ms":200.0,"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
        ],
    );
    ingest_canonical(repo.path(), &s_dur);
    let j_dz = build_agent_stats_report(repo.path(), Some("s_dur_zero"), None).unwrap();
    assert_eq!(j_dz.sessions_completed, 1);
    assert_eq!(j_dz.reconciliation.total_issues, 0);
    let j_dc = build_agent_stats_report(repo.path(), Some("s_dur_conf"), None).unwrap();
    assert_eq!(j_dc.sessions_completed, 0);
    assert_eq!(j_dc.reconciliation.inconsistent_timestamps, 1);

    // Same event_id conflict on a non-SESSION_END event (`MODEL_RESPONSE` token tamper).
    let mr = repo.path().join("mr_conflict.jsonl");
    write_jsonl(
        &mr,
        &[
            mk(json!({
                "schema_version":"1.0.0","event_id":"m_r1","session_id":"s_same_id",
                "request_id":"req_m","provider":"anthropic","model":"m1",
                "event_type":"MODEL_RESPONSE","timestamp":ts_s(5),
                "input_tokens":100,"output_tokens":20,
                "evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"
            })),
            mk(json!({
                "schema_version":"1.0.0","event_id":"m_r1","session_id":"s_same_id",
                "request_id":"req_m","provider":"anthropic","model":"m1",
                "event_type":"MODEL_RESPONSE","timestamp":ts_s(5),
                "input_tokens":999,"output_tokens":20,
                "evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"
            })),
        ],
    );
    let rm = ingest_canonical_expect_reject(repo.path(), &mr);
    assert_eq!(rm["accepted_events"], 1);
    assert_eq!(rm["rejected_lines"], 1);
    let stored_in_tok: i64 = conn
        .query_row(
            "SELECT input_tokens FROM insights_agent_events WHERE event_id = 'm_r1'",
            params![],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored_in_tok, 100);

    // Case I: SESSION_END `session_status: "active"` rejected fail-closed;
    // `session_status: None` vs `Some("completed")` normalized identically in DB & report.
    let s_norm = repo.path().join("s_norm.jsonl");
    write_jsonl(
        &s_norm,
        &[
            mk(
                json!({"schema_version":"1.0.0","event_id":"ac_s","session_id":"s_active_end","event_type":"SESSION_START","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"ac_e1","session_id":"s_active_end","event_type":"SESSION_END","timestamp":ts_s(2),"session_status":"active","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"nc_s","session_id":"s_none_vs_ok","event_type":"SESSION_START","timestamp":ts_s(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"nc_e1","session_id":"s_none_vs_ok","event_type":"SESSION_END","timestamp":ts_s(5),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"nc_e2","session_id":"s_none_vs_ok","event_type":"SESSION_END","timestamp":ts_s(5),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
        ],
    );
    let r_norm = ingest_canonical_expect_reject(repo.path(), &s_norm);
    assert_eq!(r_norm["rejected_lines"], 1);
    assert_eq!(r_norm["accepted_events"], 4);
    let j_none_ok = build_agent_stats_report(repo.path(), Some("s_none_vs_ok"), None).unwrap();
    assert_eq!(j_none_ok.sessions_completed, 1);
    assert_eq!(j_none_ok.reconciliation.total_issues, 0);
    let db_none_ok: String = conn
        .query_row(
            "SELECT status FROM insights_sessions WHERE session_id = 's_none_vs_ok'",
            params![],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(db_none_ok, "completed");

    // Verify human-readable report prints `rej_logged=` and `scope=`.
    let txt_rep = engram::insights::format_agent_stats_report(&j_none_ok);
    assert!(txt_rep.contains("rej_logged="));
    assert!(txt_rep.contains("scope="));

    // Independent global oracle across all 10 sessions (only 4 sessions carry USD summary cost):
    // s_same_id: 1_250_000 | s_diff_same: 2_000_000 | s_cur_conflict: 500_000 |
    // s_amt_conflict: 700_000 | remaining 6 sessions: 0 => EXACT total = 4_450_000 USD, count = 4.
    let global = build_agent_stats_report(repo.path(), None, None).unwrap();
    assert_eq!(
        global.session_summary_costs_by_currency["USD"].total_micros,
        4_450_000
    );
    assert_eq!(
        global.session_summary_costs_by_currency["USD"].record_count,
        4
    );
    assert!(!global.session_summary_costs_by_currency.contains_key("EUR"));
}

#[test]
fn test_p4_1_export_filtering_consistency_json_and_csv() {
    let repo = TempRepo::new("export_filters");
    enable_adapters(repo.path(), &["canonical"]);

    // 5 ordered sessions:
    // ses_1: started t=10, status=completed (late event at t=35 to prove started_at filter!)
    // ses_2: started t=20, status=partial
    // ses_3: started t=30, status=completed
    // ses_4: started t=40, status=incomplete
    // ses_5: started t=50, status=completed
    let fx = repo.path().join("sessions.jsonl");
    write_jsonl(
        &fx,
        &[
            mk(
                json!({"schema_version":"1.0.0","event_id":"e1_s","session_id":"ses_1","event_type":"SESSION_START","timestamp":ts_s(10),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"e1_e","session_id":"ses_1","event_type":"SESSION_END","timestamp":ts_s(35),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"e2_s","session_id":"ses_2","event_type":"SESSION_START","timestamp":ts_s(20),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"e2_e","session_id":"ses_2","event_type":"SESSION_END","timestamp":ts_s(25),"session_status":"partial","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"e3_s","session_id":"ses_3","event_type":"SESSION_START","timestamp":ts_s(30),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"e3_e","session_id":"ses_3","event_type":"SESSION_END","timestamp":ts_s(36),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"e4_s","session_id":"ses_4","event_type":"SESSION_START","timestamp":ts_s(40),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"e4_e","session_id":"ses_4","event_type":"SESSION_END","timestamp":ts_s(45),"session_status":"incomplete","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"e5_s","session_id":"ses_5","event_type":"SESSION_START","timestamp":ts_s(50),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
            mk(
                json!({"schema_version":"1.0.0","event_id":"e5_e","session_id":"ses_5","event_type":"SESSION_END","timestamp":ts_s(55),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
            ),
        ],
    );
    let ir = ingest_canonical(repo.path(), &fx);
    assert_eq!(ir["accepted_events"], 10);

    let export_json = |name: &str, extra: &[&str]| -> Value {
        let out_p = repo.path().join(name);
        let mut args = vec!["--format", "json", "stats", "export", "-o"];
        let out_s = out_p.to_string_lossy().to_string();
        args.push(&out_s);
        args.push("--force");
        args.extend_from_slice(extra);
        let r = run_cli(repo.path(), &args);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        serde_json::from_str(&fs::read_to_string(&out_p).unwrap()).unwrap()
    };

    let export_agent_csv = |name: &str, extra: &[&str]| -> Vec<Vec<String>> {
        let out_p = repo.path().join(name);
        let mut args = vec!["--format", "csv", "stats", "export", "--agent", "-o"];
        let out_s = out_p.to_string_lossy().to_string();
        args.push(&out_s);
        args.push("--force");
        args.extend_from_slice(extra);
        let r = run_cli(repo.path(), &args);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        parse_csv_rfc4180(&fs::read_to_string(&out_p).unwrap())
    };

    let json_sids = |v: &Value| -> Vec<String> {
        v["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["session"]["session_id"].as_str().unwrap().to_string())
            .collect()
    };
    let json_ev_sids = |v: &Value| -> Vec<String> {
        match v.get("agent_events").and_then(|x| x.as_array()) {
            None => Vec::new(),
            Some(arr) => arr
                .iter()
                .map(|e| e["session_id"].as_str().unwrap().to_string())
                .collect(),
        }
    };
    let csv_ev_sids = |rows: &[Vec<String>]| -> Vec<String> {
        let hdr = &rows[0];
        let sid_col = hdr.iter().position(|c| c == "session_id").unwrap();
        rows.iter().skip(1).map(|r| r[sid_col].clone()).collect()
    };

    // 1. `--since` (ses_1 started at t=10 even though it ended at t=35; MUST NOT leak!).
    let j_since = export_json("since.json", &["--since", &ts_s(25)]);
    assert_eq!(j_since["total_matching_sessions"], 3);
    assert_eq!(json_sids(&j_since), vec!["ses_3", "ses_4", "ses_5"]);
    let je_since = json_ev_sids(&j_since);
    assert_eq!(je_since.len(), 6);
    assert!(
        je_since
            .iter()
            .all(|s| matches!(s.as_str(), "ses_3" | "ses_4" | "ses_5"))
    );
    let c_since = export_agent_csv("since.csv", &["--since", &ts_s(25)]);
    assert_eq!(csv_ev_sids(&c_since), je_since);

    // 2. `--status completed`
    let j_comp = export_json("comp.json", &["--status", "completed"]);
    assert_eq!(j_comp["total_matching_sessions"], 3);
    assert_eq!(json_sids(&j_comp), vec!["ses_1", "ses_3", "ses_5"]);
    let je_comp = json_ev_sids(&j_comp);
    assert_eq!(je_comp.len(), 6);
    assert!(
        je_comp
            .iter()
            .all(|s| matches!(s.as_str(), "ses_1" | "ses_3" | "ses_5"))
    );
    let c_comp = export_agent_csv("comp.csv", &["--status", "completed"]);
    assert_eq!(csv_ev_sids(&c_comp), je_comp);

    // 3. `--offset` + `--limit` pagination
    let j_p1 = export_json("p1.json", &["--offset", "1", "--limit", "2"]);
    assert_eq!(j_p1["total_matching_sessions"], 5);
    assert_eq!(json_sids(&j_p1), vec!["ses_2", "ses_3"]);
    let je_p1 = json_ev_sids(&j_p1);
    assert_eq!(je_p1.len(), 4);
    assert!(
        je_p1
            .iter()
            .all(|s| matches!(s.as_str(), "ses_2" | "ses_3"))
    );
    let c_p1 = export_agent_csv("p1.csv", &["--offset", "1", "--limit", "2"]);
    assert_eq!(csv_ev_sids(&c_p1), je_p1);

    // 4. Combined `--status completed --since t=25 --offset 1 --limit 1` -> ONLY ses_5!
    let j_comb = export_json(
        "comb.json",
        &[
            "--status",
            "completed",
            "--since",
            &ts_s(25),
            "--offset",
            "1",
            "--limit",
            "1",
        ],
    );
    assert_eq!(j_comb["total_matching_sessions"], 2);
    assert_eq!(json_sids(&j_comb), vec!["ses_5"]);
    assert_eq!(json_ev_sids(&j_comb), vec!["ses_5", "ses_5"]);
    let c_comb = export_agent_csv(
        "comb.csv",
        &[
            "--status",
            "completed",
            "--since",
            &ts_s(25),
            "--offset",
            "1",
            "--limit",
            "1",
        ],
    );
    assert_eq!(csv_ev_sids(&c_comb), vec!["ses_5", "ses_5"]);

    // 5. Session-specific export (`--session ses_2`)
    let j_ses = export_json("ses2.json", &["--session", "ses_2"]);
    assert_eq!(j_ses["total_matching_sessions"], 1);
    assert_eq!(json_sids(&j_ses), vec!["ses_2"]);
    assert_eq!(json_ev_sids(&j_ses), vec!["ses_2", "ses_2"]);
    let c_ses = export_agent_csv("ses2.csv", &["--session", "ses_2"]);
    assert_eq!(csv_ev_sids(&c_ses), vec!["ses_2", "ses_2"]);

    // 6. Empty result sets: future `--since`, `--status cancelled`, `--offset 99`, unknown `--session`.
    for (name, args) in [
        ("empty_since", vec!["--since", &ts_s(59)]),
        ("empty_status", vec!["--status", "cancelled"]),
        ("empty_offset", vec!["--offset", "99"]),
        ("empty_session", vec!["--session", "does_not_exist"]),
    ] {
        let j_empty = export_json(&format!("{name}.json"), &args);
        assert_eq!(json_sids(&j_empty).len(), 0);
        assert!(
            j_empty.get("agent_events").is_none(),
            "empty export '{name}' leaked agent_events"
        );
        let c_empty = export_agent_csv(&format!("{name}.csv"), &args);
        assert_eq!(c_empty.len(), 1, "empty CSV '{name}' leaked rows");
    }

    // 7. Sub-microsecond `--since` MUST NOT leak ses_1 (started at 12:00:10.000000Z)
    //    across export_stats_filtered, export_agent_events_csv_filtered, OR build_stats_summary!
    let j_sub = export_json(
        "sub_us.json",
        &["--since", "2026-12-28T12:00:10.000000001Z"],
    );
    assert!(!json_sids(&j_sub).contains(&"ses_1".to_string()));
    assert!(!json_ev_sids(&j_sub).contains(&"ses_1".to_string()));
    assert_eq!(json_sids(&j_sub), vec!["ses_2", "ses_3", "ses_4", "ses_5"]);
    let c_sub = export_agent_csv("sub_us.csv", &["--since", "2026-12-28T12:00:10.000000001Z"]);
    assert!(!csv_ev_sids(&c_sub).contains(&"ses_1".to_string()));
    let sum_sub =
        engram::insights::build_stats_summary(repo.path(), Some("2026-12-28T12:00:10.000000001Z"))
            .unwrap();
    assert_eq!(sum_sub.sessions.total, 4);
    let sum_after =
        engram::insights::build_stats_summary(repo.path(), Some("2026-12-28T12:00:50.000000001Z"))
            .unwrap();
    assert_eq!(sum_after.sessions.total, 0);

    // Invalid `--status` on `export_agent_events_csv_filtered` fails closed even with missing DB.
    let empty_repo = TempRepo::new("empty_csv_status");
    let bad_csv = empty_repo.path().join("bad.csv");
    assert!(
        engram::insights::export_agent_events_csv_filtered(
            empty_repo.path(),
            &bad_csv,
            true,
            None,
            Some("bogus"),
            None,
            0,
            50,
        )
        .is_err()
    );

    // 8. Non-agent session-summary CSV export supports `--session`.
    let sum_csv = repo.path().join("sum_ses2.csv");
    assert!(
        run_cli(
            repo.path(),
            &[
                "--format",
                "csv",
                "stats",
                "export",
                "--session",
                "ses_2",
                "-o",
                &sum_csv.to_string_lossy(),
                "--force"
            ]
        )
        .status
        .success()
    );
    let sc_rows = parse_csv_rfc4180(&fs::read_to_string(&sum_csv).unwrap());
    assert_eq!(sc_rows.len(), 2); // header + ses_2
    assert_eq!(sc_rows[1][2], "ses_2");

    // 9. Backward-compatible Rust API wrappers preserve legacy semantics (`limit = 1` event row).
    let api_json = repo.path().join("api.json");
    let api_csv = repo.path().join("api.csv");
    export_stats(
        repo.path(),
        "json",
        &api_json,
        true,
        Some("partial"),
        None,
        0,
        50,
    )
    .unwrap();
    let aj: Value = serde_json::from_str(&fs::read_to_string(&api_json).unwrap()).unwrap();
    assert_eq!(json_sids(&aj), vec!["ses_2"]);
    assert_eq!(json_ev_sids(&aj), vec!["ses_2", "ses_2"]);
    export_agent_events_csv(repo.path(), &api_csv, true, Some("ses_4"), None, 1).unwrap();
    let ac = parse_csv_rfc4180(&fs::read_to_string(&api_csv).unwrap());
    assert_eq!(ac.len(), 2); // header + strictly 1 event row (legacy event-count limit)
    assert_eq!(csv_ev_sids(&ac), vec!["ses_4"]);
}

#[test]
fn test_p4_1_claude_code_compatibility_smoke_synthetic() {
    let repo = TempRepo::new("claude_smoke");
    enable_adapters(repo.path(), &["claude-code"]);

    let prompt_canary = "PROMPT_SECRET_CANARY_ALPHA";
    let thinking_canary = "THINKING_CANARY_BETA";
    let tool_arg_canary = "TOOL_ARG_CANARY_GAMMA";
    let tool_out_canary = "TOOL_OUT_CANARY_DELTA";
    let fake_key = "sk-ant-api03-SYNTHETIC1234567890ABCDEF";

    let fx = repo.path().join("claude_smoke.jsonl");
    write_jsonl(
        &fx,
        &[
            // 1. system/init -> SESSION_START
            mk(
                json!({"type":"system","subtype":"init","session_id":"cc_s1","timestamp":ts_s(1),"model":"claude-sonnet-4-20250514"}),
            ),
            // 2. unknown system subtype -> ignored cleanly
            mk(
                json!({"type":"system","subtype":"hook_response","session_id":"cc_s1","timestamp":ts_s(2),"stdout":tool_out_canary}),
            ),
            // 3. unknown top-level event -> ignored cleanly
            mk(
                json!({"type":"progress","session_id":"cc_s1","timestamp":ts_s(3),"data":prompt_canary}),
            ),
            // 4. malformed JSON -> rejected cleanly without aborting stream
            "{not valid json".to_string(),
            // 5. user prompt -> ignored cleanly (prompt discarded)
            mk(
                json!({"type":"user","session_id":"cc_s1","timestamp":ts_s(4),"message":{"content":[{"type":"text","text":prompt_canary}]}}),
            ),
            // 6. assistant with full usage + cache tokens + 3 tool_use blocks (engram_mcp, other_mcp, non_mcp)
            mk(json!({
                "type":"assistant","session_id":"cc_s1","timestamp":ts_s(5),
                "message":{
                    "id":"msg_1","model":"claude-sonnet-4-20250514",
                    "usage":{"input_tokens":120,"output_tokens":40,"cache_read_input_tokens":300,"cache_creation_input_tokens":50},
                    "content":[
                        {"type":"thinking","thinking":thinking_canary},
                        {"type":"text","text":prompt_canary},
                        {"type":"tool_use","id":"tu_engram","name":"mcp__engram__get_context","input":{"q":tool_arg_canary}},
                        {"type":"tool_use","id":"tu_other","name":"mcp__docs__search","input":{"q":tool_arg_canary}},
                        {"type":"tool_use","id":"tu_shell","name":"Bash","input":{"command":tool_arg_canary}}
                    ]
                }
            })),
            // 7. user tool_results (one error)
            mk(json!({
                "type":"user","session_id":"cc_s1","timestamp":ts_s(6),
                "message":{"content":[
                    {"type":"tool_result","tool_use_id":"tu_engram","is_error":false,"content":tool_out_canary},
                    {"type":"tool_result","tool_use_id":"tu_shell","is_error":true,"content":fake_key}
                ]}
            })),
            // 8. system/api_retry -> MODEL_RETRY (with secret in error_code to verify redaction)
            mk(
                json!({"type":"system","subtype":"api_retry","session_id":"cc_s1","request_id":"msg_2","retry_number":1,"timestamp":ts_s(7),"error_code":format!("RATE_LIMIT {fake_key}")}),
            ),
            // 9. error -> MODEL_ERROR
            mk(
                json!({"type":"error","session_id":"cc_s1","request_id":"msg_2","timestamp":ts_s(8),"error_code":"TIMEOUT"}),
            ),
            // 10. assistant WITHOUT usage metadata -> stays RUNTIME_MEASURED (never 0)
            mk(json!({
                "type":"assistant","session_id":"cc_s1","timestamp":ts_s(9),
                "message":{"id":"msg_3","model":"claude-sonnet-4-20250514","content":[{"type":"text","text":prompt_canary}]}
            })),
            // 11. result -> SESSION_END with exact decimal total_cost_usd estimate
            mk(
                json!({"type":"result","subtype":"success","is_error":false,"session_id":"cc_s1","timestamp":ts_s(10),"duration_ms":9000.0,"total_cost_usd":0.123456}),
            ),
        ],
    );

    let r1 = ingest_claude_expect_reject(repo.path(), &fx);
    assert_eq!(r1["ignored_lines"], 3); // hook_response, progress, text-only user
    assert_eq!(r1["rejected_lines"], 1); // malformed JSON
    assert_eq!(r1["accepted_events"], 11); // init, msg_1 resp, 3 tool_use, 2 tool_result, retry, error, msg_3 resp, result
    assert_eq!(r1["duplicate_events"], 0);

    // Replay same stream -> 100% idempotent on accepted events.
    let r2 = ingest_claude_expect_reject(repo.path(), &fx);
    assert_eq!(r2["accepted_events"], 0);
    assert_eq!(r2["duplicate_events"], 11);
    assert_eq!(r2["rejected_lines"], 1);

    let rep = build_agent_stats_report(repo.path(), Some("cc_s1"), None).unwrap();
    assert_eq!(rep.sessions_completed, 1);
    assert_eq!(rep.successful_model_requests, 2);
    assert_eq!(rep.failed_model_requests, 1);
    assert_eq!(rep.model_retries, 1);
    assert_eq!(rep.engram_mcp_calls, 1);
    assert_eq!(rep.other_mcp_calls, 1);
    assert_eq!(rep.non_mcp_tool_calls, 1);
    assert_eq!(rep.failed_tool_calls, 1);
    assert_eq!(
        rep.provider_verified_tokens.uncached_input_tokens,
        Some(120)
    );
    assert_eq!(rep.provider_verified_tokens.output_tokens, Some(40));
    assert_eq!(
        rep.provider_verified_tokens.cache_read_input_tokens,
        Some(300)
    );
    assert_eq!(
        rep.provider_verified_tokens.cache_write_input_tokens,
        Some(50)
    );
    assert_eq!(rep.provider_verified_tokens.cached_output_tokens, None);
    // Missing usage on msg_3 stays unavailable (never fabricated as 0, never counted in token totals)!
    assert_eq!(rep.provider_verified_tokens.response_count, 1);
    assert_eq!(rep.locally_tokenized_tokens.response_count, 0);
    assert_eq!(rep.unaggregated_runtime_token_events, 0);
    // total_cost_usd stays RUNTIME_MEASURED estimate in session_summary_costs_by_currency!
    let usd = &rep.session_summary_costs_by_currency["USD"];
    assert_eq!(usd.total_micros, 123_456);
    assert!(usd.is_estimate);
    assert_eq!(usd.trust_boundary, "HOST_OR_PRICING_ESTIMATE");
    assert!(rep.provider_reported_costs_by_currency.is_empty());
    assert!(rep.externally_asserted_costs_by_currency.is_empty());
    assert!(
        rep.telemetry_coverage
            .missing_dimensions
            .contains(&"provider_billed_cost".to_string())
    );

    // Zero leaks in JSON export, CSV export, and raw SQLite dump.
    let jp = repo.path().join("cc.json");
    let cp = repo.path().join("cc.csv");
    assert!(
        run_cli(
            repo.path(),
            &[
                "--format",
                "json",
                "stats",
                "export",
                "--session",
                "cc_s1",
                "-o",
                &jp.to_string_lossy(),
                "--force"
            ]
        )
        .status
        .success()
    );
    assert!(
        run_cli(
            repo.path(),
            &[
                "--format",
                "csv",
                "stats",
                "export",
                "--agent",
                "--session",
                "cc_s1",
                "-o",
                &cp.to_string_lossy(),
                "--force"
            ]
        )
        .status
        .success()
    );
    let jtxt = fs::read_to_string(&jp).unwrap();
    let ctxt = fs::read_to_string(&cp).unwrap();
    let db_bytes = fs::read(repo.path().join(".engram/insights.db")).unwrap();
    let db_lossy = String::from_utf8_lossy(&db_bytes);
    let wal_path = repo.path().join(".engram/insights.db-wal");
    let wal_bytes = if wal_path.is_file() {
        fs::read(&wal_path).unwrap()
    } else {
        Vec::new()
    };
    let wal_lossy = String::from_utf8_lossy(&wal_bytes);
    for needle in [
        prompt_canary,
        thinking_canary,
        tool_arg_canary,
        tool_out_canary,
        fake_key,
    ] {
        assert!(!jtxt.contains(needle), "leak in JSON: {needle}");
        assert!(!ctxt.contains(needle), "leak in CSV: {needle}");
        assert!(!db_lossy.contains(needle), "leak in insights.db: {needle}");
        assert!(
            !wal_lossy.contains(needle),
            "leak in insights.db-wal: {needle}"
        );
    }
    // Compatibility claim MUST remain PARTIALLY_SUPPORTED without live evidence.
    let ad = run_cli(
        repo.path(),
        &["insights", "adapter", "status", "claude-code", "--json"],
    );
    let adj: Value = serde_json::from_slice(&ad.stdout).unwrap();
    assert_eq!(
        adj["adapters"][0]["descriptor"]["support_status"],
        "PARTIALLY_SUPPORTED"
    );
}

#[test]
fn test_p4_1_evidence_level_and_provider_verified_cost_audit() {
    let repo = TempRepo::new("evidence_audit");
    enable_adapters(repo.path(), &["canonical"]);
    let ts = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 10).unwrap();

    // 1. Validation rejects smuggling invoice trust boundary onto PROVIDER_VERIFIED cost.
    let smuggled = AgentTelemetryEvent {
        schema_version: "1.0.0".into(),
        event_id: "smug_1".into(),
        session_id: "ev_s1".into(),
        parent_event_id: None,
        request_id: Some("r1".into()),
        provider: Some(ProviderKind::Anthropic),
        model: Some("claude-sonnet-4".into()),
        event_type: AgentEventType::ModelResponse,
        timestamp: ts,
        input_tokens: Some(100),
        output_tokens: Some(10),
        cached_input_tokens: None,
        cache_write_input_tokens: None,
        cached_output_tokens: None,
        tool_name: None,
        tool_origin: None,
        tool_success: None,
        retry_number: None,
        duration_ms: None,
        currency: Some("USD".into()),
        cost_micros: Some(500),
        cost_is_estimate: Some(false),
        cost_trust_boundary: Some(OFFLINE_INVOICE_TRUST_BOUNDARY.to_string()),
        error_code: None,
        evidence_level: AgentEventEvidence::ProviderVerified,
        source_adapter: "canonical".into(),
        idempotency_key: None,
        session_status: None,
    };
    assert!(smuggled.validate().is_err());

    // 2. PROVIDER_VERIFIED cost cannot set cost_is_estimate = true; RUNTIME_MEASURED cannot set false.
    let mut est_pv = smuggled.clone();
    est_pv.cost_trust_boundary = None;
    est_pv.cost_is_estimate = Some(true);
    assert!(est_pv.validate().is_err());

    let mut non_est_rt = est_pv.clone();
    non_est_rt.evidence_level = AgentEventEvidence::RuntimeMeasured;
    non_est_rt.cost_is_estimate = Some(false);
    assert!(non_est_rt.validate().is_err());

    // 3. ENGRAM_OPERATION cannot claim PROVIDER_VERIFIED.
    let eng_op = AgentTelemetryEvent {
        schema_version: "1.0.0".into(),
        event_id: "eng_1".into(),
        session_id: "ev_s1".into(),
        parent_event_id: None,
        request_id: None,
        provider: Some(ProviderKind::Anthropic),
        model: None,
        event_type: AgentEventType::EngramOperation,
        timestamp: ts,
        input_tokens: None,
        output_tokens: None,
        cached_input_tokens: None,
        cache_write_input_tokens: None,
        cached_output_tokens: None,
        tool_name: Some("engram_get_context".into()),
        tool_origin: Some("engram_mcp".into()),
        tool_success: Some(true),
        retry_number: None,
        duration_ms: Some(12.0),
        currency: None,
        cost_micros: None,
        cost_is_estimate: None,
        cost_trust_boundary: None,
        error_code: None,
        evidence_level: AgentEventEvidence::ProviderVerified,
        source_adapter: "canonical".into(),
        idempotency_key: None,
        session_status: None,
    };
    assert!(eng_op.validate().is_err());

    // 4. MeasurementSource rejects claiming invoice_verified = true without invoice_verified_billing kind.
    let fake_src = MeasurementSource {
        kind: "provider_response".into(),
        provider: Some("anthropic".into()),
        model_id: Some("claude-sonnet-4".into()),
        tokenizer_id: None,
        tokenizer_version: None,
        is_exact: Some(true),
        response_id: Some("resp_fake".into()),
        adapter_id: None,
        invoice_verified: true,
    };
    assert!(
        fake_src
            .validate_for_level(EvidenceLevel::ProviderVerified)
            .is_err()
    );

    // 5. Canonical PROVIDER_VERIFIED cost stays distinct from invoice-verified billing,
    //    AND mixing a RUNTIME_MEASURED estimate with PROVIDER_VERIFIED across sessions
    //    NEVER labels the combined summary cost `is_estimate = false`!
    let mut store = InsightsStore::open(repo.path()).unwrap();
    let mk_end = |sid: &str, eid: &str, ev_lvl: AgentEventEvidence, est: bool, micros: u64| {
        AgentTelemetryEvent {
            schema_version: "1.0.0".into(),
            event_id: eid.into(),
            session_id: sid.into(),
            parent_event_id: None,
            request_id: None,
            provider: Some(ProviderKind::Anthropic),
            model: None,
            event_type: AgentEventType::SessionEnd,
            timestamp: ts,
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
            currency: Some("USD".into()),
            cost_micros: Some(micros),
            cost_is_estimate: Some(est),
            cost_trust_boundary: None,
            error_code: None,
            evidence_level: ev_lvl,
            source_adapter: "canonical".into(),
            idempotency_key: None,
            session_status: Some(SessionStatus::Completed),
        }
    };
    store
        .record_agent_event(
            repo.path(),
            &mk_end(
                "mix_pv",
                "mp_e",
                AgentEventEvidence::ProviderVerified,
                false,
                400_000,
            ),
        )
        .unwrap();
    store
        .record_agent_event(
            repo.path(),
            &mk_end(
                "mix_rt",
                "mr_e",
                AgentEventEvidence::RuntimeMeasured,
                true,
                100_000,
            ),
        )
        .unwrap();
    drop(store);

    set_insights_enabled(repo.path(), true, Some(90)).unwrap();
    let pv_only = build_agent_stats_report(repo.path(), Some("mix_pv"), None).unwrap();
    assert_eq!(
        pv_only.session_summary_costs_by_currency["USD"].trust_boundary,
        "PROVIDER_REPORTED_NOT_INVOICE_VERIFIED"
    );
    assert!(pv_only.externally_asserted_costs_by_currency.is_empty());
    assert!(
        pv_only
            .telemetry_coverage
            .missing_dimensions
            .contains(&"provider_billed_cost".to_string())
    );

    let combined = build_agent_stats_report(repo.path(), None, None).unwrap();
    let comb_usd = &combined.session_summary_costs_by_currency["USD"];
    assert_eq!(comb_usd.total_micros, 500_000);
    assert!(
        comb_usd.is_estimate,
        "mixed summary cost MUST stay is_estimate=true"
    );
    assert_eq!(
        comb_usd.trust_boundary,
        "MIXED_SESSION_SUMMARY_COSTS_NOT_INVOICE_VERIFIED"
    );
}
