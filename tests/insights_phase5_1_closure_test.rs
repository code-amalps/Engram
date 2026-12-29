//! Independent-oracle regression tests for Efficiency Insights Phase 5.1:
//! - Scope A: canonical UTC nanosecond `insights_sessions.started_at` & chronological pagination
//! - Scope B: trust-tier isolation on `SESSION_END` summary costs + legacy compatibility view
//! - Scope C: efficiency delta sign conventions and corrected disclaimer text

use chrono::{TimeZone, Utc};
use engram::insights::{
    AgentEventEvidence, AgentEventType, AgentTelemetryEvent, InsightsStore, MetricValue,
    ProviderKind, SessionStatus, build_agent_stats_report, build_efficiency_report,
    format_agent_stats_report, list_sessions, report::OFFLINE_INVOICE_TRUST_BOUNDARY,
    session_detail, set_insights_enabled,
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
            std::env::temp_dir().join(format!("engram_insights_p5_1_{tag}_{}", Uuid::new_v4()));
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

fn enable_canonical(root: &Path) {
    assert!(run_cli(root, &["insights", "enable"]).status.success());
    assert!(
        run_cli(root, &["insights", "adapter", "enable", "canonical"])
            .status
            .success()
    );
}

#[test]
fn test_p5_1_mixed_format_session_pagination_and_since() {
    let repo = TempRepo::new("mixed_pagination");
    enable_canonical(repo.path());

    let mut store = InsightsStore::open(repo.path()).unwrap();
    // Newly written core session and agent session MUST both use fixed 30-char UTC `Nanos Z`.
    let t_core =
        Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 10).unwrap() + chrono::Duration::nanoseconds(1);
    store
        .start_session(
            "new_core_ns",
            repo.path(),
            None,
            "engram-context",
            "standalone",
            None,
            t_core,
        )
        .unwrap();
    let t_agent = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 10).unwrap();
    store
        .record_agent_event(
            repo.path(),
            &AgentTelemetryEvent {
                schema_version: "1.0.0".into(),
                event_id: "ag_ev_1".into(),
                session_id: "new_agent_ns".into(),
                parent_event_id: None,
                request_id: None,
                provider: Some(ProviderKind::Anthropic),
                model: None,
                event_type: AgentEventType::SessionStart,
                timestamp: t_agent,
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
    // Verify SessionStart backfill also compares parsed instants accurately across mixed rows.
    let t_earlier = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 9).unwrap();
    store
        .record_agent_event(
            repo.path(),
            &AgentTelemetryEvent {
                schema_version: "1.0.0".into(),
                event_id: "ag_ev_0".into(),
                session_id: "new_agent_ns".into(),
                parent_event_id: None,
                request_id: None,
                provider: Some(ProviderKind::Anthropic),
                model: None,
                event_type: AgentEventType::SessionStart,
                timestamp: t_earlier,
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

    let db_path = repo.path().join(".engram/insights.db");
    let conn = Connection::open(&db_path).unwrap();
    let core_ts_s: String = conn
        .query_row(
            "SELECT started_at FROM insights_sessions WHERE session_id = 'new_core_ns'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let agent_ts_s: String = conn
        .query_row(
            "SELECT started_at FROM insights_sessions WHERE session_id = 'new_agent_ns'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(core_ts_s, "2026-12-28T12:00:10.000000001Z");
    assert_eq!(agent_ts_s, "2026-12-28T12:00:09.000000000Z");

    // Seed mixed legacy pre-existing rows mirroring the exact Phase 5 reproduction:
    // - aaa_offset_same_instant: +05:30 equivalent of 12:00:10Z
    // - ag_at_10_000000: Micros Z at 12:00:10Z
    // - zzz_core_same_instant: AutoSi +00:00 at 12:00:10Z (same instant, tie-break last)
    // - core_at_10_000000001: +00:00 strictly 1 ns later
    // - core_at_10_000001: Micros Z strictly 1 us later
    // Plus one strictly older legacy row in +00:00 to verify purge_expired instant math.
    for (sid, ts) in [
        ("aaa_offset_same_instant", "2026-12-28T17:30:10+05:30"),
        ("ag_at_10_000000", "2026-12-28T12:00:10.000000Z"),
        ("zzz_core_same_instant", "2026-12-28T12:00:10+00:00"),
        (
            "core_at_10_000000001",
            "2026-12-28T12:00:10.000000001+00:00",
        ),
        ("core_at_10_000001", "2026-12-28T12:00:10.000001Z"),
        ("expired_legacy_plus00", "2020-01-01T00:00:00+00:00"),
    ] {
        conn.execute(
            "INSERT INTO insights_sessions VALUES (?1,'repo','r','cli','standalone',NULL,'completed',NULL,?2,NULL,NULL,0)",
            params![sid, ts],
        )
        .unwrap();
    }
    drop(conn);

    // True chronological order with deterministic session_id tie-break:
    let expected = vec![
        "expired_legacy_plus00",
        "new_agent_ns",
        "aaa_offset_same_instant",
        "ag_at_10_000000",
        "zzz_core_same_instant",
        "core_at_10_000000001",
        "new_core_ns",
        "core_at_10_000001",
    ];
    let no_since: Vec<String> = list_sessions(repo.path(), None, None, 0, 50)
        .unwrap()
        .sessions
        .into_iter()
        .map(|s| s.session_id)
        .collect();
    assert_eq!(no_since, expected);

    // Must match identically WITH `--since` covering all rows!
    let with_since: Vec<String> =
        list_sessions(repo.path(), None, Some("2019-01-01T00:00:00Z"), 0, 50)
            .unwrap()
            .sessions
            .into_iter()
            .map(|s| s.session_id)
            .collect();
    assert_eq!(with_since, expected);

    // Pagination pages (`limit = 2`, offsets 0, 2, 4, 6) partition cleanly with zero drift.
    let mut paged = Vec::new();
    for off in [0usize, 2, 4, 6] {
        let p = list_sessions(repo.path(), None, None, off, 2).unwrap();
        assert_eq!(p.total_matching, 8);
        paged.extend(p.sessions.into_iter().map(|s| s.session_id));
    }
    assert_eq!(paged, expected);

    // Single-item page 1 without `--since` (the exact case that failed in Phase 5!)
    let p_at_10 = list_sessions(repo.path(), None, None, 2, 1).unwrap();
    assert_eq!(p_at_10.sessions[0].session_id, "aaa_offset_same_instant");

    // `session_detail(None)` picks the true chronologically latest session.
    let latest = session_detail(repo.path(), None, 100).unwrap();
    assert_eq!(latest.session.session_id, "core_at_10_000001");

    // Sub-nanosecond / exact boundary `--since 2026-12-28T12:00:10.000000001Z` excludes all 12:00:10.000000Z rows.
    let sub: Vec<String> = list_sessions(
        repo.path(),
        None,
        Some("2026-12-28T12:00:10.000000001Z"),
        0,
        50,
    )
    .unwrap()
    .sessions
    .into_iter()
    .map(|s| s.session_id)
    .collect();
    assert_eq!(
        sub,
        vec!["core_at_10_000000001", "new_core_ns", "core_at_10_000001"]
    );

    // `purge_expired` deletes only truly expired rows without mis-purging mixed formats
    // (including `insights_recorder_diagnostics.recorded_at`). Atomic rollback on
    // corruption is verified separately in `test_p5_1_purge_expired_atomic_rollback_on_corruption`.
    let diag_conn = Connection::open(&db_path).unwrap();
    diag_conn
        .execute(
            "INSERT INTO insights_recorder_diagnostics (recorded_at, session_id, error_kind, detail)
             VALUES ('2020-01-01T00:00:00+00:00', NULL, 'old', 'old'),
                    ('2026-12-28T17:30:10+05:30', NULL, 'fresh', 'fresh')",
            [],
        )
        .unwrap();
    // Pre-existing non-UTC offset active session for SessionStart backfill verification.
    diag_conn
        .execute(
            "INSERT INTO insights_sessions VALUES ('bf_offset','repo','r','canonical','standalone',NULL,'active',NULL,'2026-12-28T17:30:10+05:30',NULL,NULL,0)",
            [],
        )
        .unwrap();
    drop(diag_conn);

    let mut store2 = InsightsStore::open(repo.path()).unwrap();
    // Backfill 1 second earlier (12:00:09Z < 17:30:10+05:30 == 12:00:10Z).
    store2
        .record_agent_event(
            repo.path(),
            &AgentTelemetryEvent {
                schema_version: "1.0.0".into(),
                event_id: "bf_ev".into(),
                session_id: "bf_offset".into(),
                parent_event_id: None,
                request_id: None,
                provider: Some(ProviderKind::Anthropic),
                model: None,
                event_type: AgentEventType::SessionStart,
                timestamp: t_earlier,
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
    let pr = store2
        .purge_expired(90, Utc.with_ymd_and_hms(2026, 12, 29, 0, 0, 0).unwrap())
        .unwrap();
    assert_eq!(pr.deleted_sessions, 1);
    drop(store2);
    let check_conn = Connection::open(&db_path).unwrap();
    let bf_ts: String = check_conn
        .query_row(
            "SELECT started_at FROM insights_sessions WHERE session_id = 'bf_offset'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(bf_ts, "2026-12-28T12:00:09.000000000Z");
    let diag_left: i64 = check_conn
        .query_row(
            "SELECT COUNT(*) FROM insights_recorder_diagnostics",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(diag_left, 1);
}

#[test]
fn test_p5_1_purge_expired_atomic_rollback_on_corruption() {
    use engram::insights::store::InsightsStoreError;

    let now = Utc.with_ymd_and_hms(2026, 12, 29, 0, 0, 0).unwrap();

    // Case A: Corrupt `insights_recorder_diagnostics.recorded_at` AFTER valid expired
    // session deletion has already executed inside the IMMEDIATE transaction.
    // Must return `CorruptedDatabase` and roll back the expired session + cascading span.
    let repo_diag = TempRepo::new("purge_rollback_diag");
    let db_diag = repo_diag.path().join(".engram/insights.db");
    let mut store = InsightsStore::open(repo_diag.path()).unwrap();
    drop(store);
    {
        let conn = Connection::open(&db_diag).unwrap();
        conn.execute(
            "INSERT INTO insights_sessions VALUES ('expired_s','repo','r','cli','standalone',NULL,'completed',NULL,'2020-01-01T00:00:00Z',NULL,NULL,0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO insights_sessions VALUES ('fresh_s','repo','r','cli','standalone',NULL,'completed',NULL,'2026-12-28T12:00:00Z',NULL,NULL,0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO insights_spans (span_id, session_id, parent_span_id, span_kind, logical_request_id, attempt_number, tool_name, origin, status, error_code, started_at, ended_at, duration_ms, is_engram_overhead, payload_bytes, evidence_level, source_kind, idempotency_key, metadata_json)
             VALUES ('sp_exp','expired_s',NULL,'mcp_call',NULL,NULL,'engram_get_context','engram_mcp','ok',NULL,'2020-01-01T00:00:00Z',NULL,1.0,1,10,'RUNTIME_MEASURED','local',NULL,NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO insights_recorder_diagnostics (recorded_at, session_id, error_kind, detail)
             VALUES ('2020-01-01T00:00:00Z', NULL, 'old', 'old'),
                    ('NOT_AN_RFC3339_TIMESTAMP', NULL, 'corrupt', 'corrupt')",
            [],
        )
        .unwrap();
    }

    store = InsightsStore::open(repo_diag.path()).unwrap();
    let err = store.purge_expired(90, now).unwrap_err();
    match err {
        InsightsStoreError::CorruptedDatabase(msg) => {
            assert!(
                msg.contains("recorded_at"),
                "expected recorded_at context, got: {msg}"
            );
        }
        other => panic!("expected CorruptedDatabase, got {other:?}"),
    }
    drop(store);

    let verify_diag = Connection::open(&db_diag).unwrap();
    let sessions_after: i64 = verify_diag
        .query_row("SELECT COUNT(*) FROM insights_sessions", [], |r| r.get(0))
        .unwrap();
    let spans_after: i64 = verify_diag
        .query_row("SELECT COUNT(*) FROM insights_spans", [], |r| r.get(0))
        .unwrap();
    let diags_after: i64 = verify_diag
        .query_row(
            "SELECT COUNT(*) FROM insights_recorder_diagnostics",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        sessions_after, 2,
        "expired session deletion must be rolled back"
    );
    assert_eq!(
        spans_after, 1,
        "cascading span deletion must be rolled back"
    );
    assert_eq!(diags_after, 2, "diagnostics rows must remain intact");

    // Case B: Corrupt `insights_sessions.started_at` alongside valid expired rows.
    // Must return `CorruptedDatabase` and leave both tables unchanged.
    let repo_ses = TempRepo::new("purge_rollback_ses");
    let db_ses = repo_ses.path().join(".engram/insights.db");
    let mut store_ses = InsightsStore::open(repo_ses.path()).unwrap();
    drop(store_ses);
    {
        let conn = Connection::open(&db_ses).unwrap();
        conn.execute(
            "INSERT INTO insights_sessions VALUES ('expired_ok','repo','r','cli','standalone',NULL,'completed',NULL,'2020-01-01T00:00:00Z',NULL,NULL,0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO insights_sessions VALUES ('corrupt_ses','repo','r','cli','standalone',NULL,'completed',NULL,'BAD_TIMESTAMP',NULL,NULL,0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO insights_recorder_diagnostics (recorded_at, session_id, error_kind, detail)
             VALUES ('2020-01-01T00:00:00Z', NULL, 'old', 'old')",
            [],
        )
        .unwrap();
    }

    store_ses = InsightsStore::open(repo_ses.path()).unwrap();
    let err_ses = store_ses.purge_expired(90, now).unwrap_err();
    match err_ses {
        InsightsStoreError::CorruptedDatabase(msg) => {
            assert!(
                msg.contains("started_at"),
                "expected started_at context, got: {msg}"
            );
        }
        other => panic!("expected CorruptedDatabase, got {other:?}"),
    }
    drop(store_ses);

    let verify_ses = Connection::open(&db_ses).unwrap();
    let ses_after_b: i64 = verify_ses
        .query_row("SELECT COUNT(*) FROM insights_sessions", [], |r| r.get(0))
        .unwrap();
    let diag_after_b: i64 = verify_ses
        .query_row(
            "SELECT COUNT(*) FROM insights_recorder_diagnostics",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ses_after_b, 2);
    assert_eq!(diag_after_b, 1);
}

#[test]
fn test_p5_1_session_summary_cost_trust_tier_isolation() {
    let repo = TempRepo::new("trust_tiers");
    enable_canonical(repo.path());
    let ts = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 10).unwrap();
    let mk_end = |sid: &str,
                  eid: &str,
                  ev_lvl: AgentEventEvidence,
                  cur: Option<&str>,
                  micros: Option<u64>,
                  est: Option<bool>,
                  tb: Option<&str>| AgentTelemetryEvent {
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
        currency: cur.map(String::from),
        cost_micros: micros,
        cost_is_estimate: est,
        cost_trust_boundary: tb.map(String::from),
        error_code: None,
        evidence_level: ev_lvl,
        source_adapter: "canonical".into(),
        idempotency_key: None,
        session_status: Some(SessionStatus::Completed),
    };

    let mut store = InsightsStore::open(repo.path()).unwrap();
    for ev in [
        // USD across all 3 trust tiers:
        mk_end(
            "s_usd_est",
            "e1",
            AgentEventEvidence::RuntimeMeasured,
            Some("USD"),
            Some(100_000),
            Some(true),
            None,
        ),
        mk_end(
            "s_usd_prov",
            "e2",
            AgentEventEvidence::ProviderVerified,
            Some("USD"),
            Some(250_000),
            Some(false),
            None,
        ),
        mk_end(
            "s_usd_ext",
            "e3",
            AgentEventEvidence::ExternallyAssertedStructurallyValidatedOffline,
            Some("USD"),
            Some(400_000),
            Some(false),
            Some(OFFLINE_INVOICE_TRUST_BOUNDARY),
        ),
        // EUR across 2 trust tiers:
        mk_end(
            "s_eur_est",
            "e4",
            AgentEventEvidence::RuntimeMeasured,
            Some("EUR"),
            Some(50_000),
            Some(true),
            None,
        ),
        mk_end(
            "s_eur_prov",
            "e5",
            AgentEventEvidence::ProviderVerified,
            Some("EUR"),
            Some(75_000),
            Some(false),
            None,
        ),
        // Duplicate identical SESSION_END + conflicting amount on s_usd_dup:
        mk_end(
            "s_usd_dup",
            "e6a",
            AgentEventEvidence::RuntimeMeasured,
            Some("USD"),
            Some(20_000),
            Some(true),
            None,
        ),
        mk_end(
            "s_usd_dup",
            "e6b",
            AgentEventEvidence::RuntimeMeasured,
            Some("USD"),
            Some(20_000),
            Some(true),
            None,
        ),
        mk_end(
            "s_usd_dup",
            "e6c",
            AgentEventEvidence::RuntimeMeasured,
            Some("USD"),
            Some(999_000),
            Some(true),
            None,
        ),
        // GBP mixing ONLY ProviderVerified + ExternallyAsserted (no estimate tier!)
        // MUST still set legacy `is_estimate = true` + `MIXED_SESSION_SUMMARY_COSTS_NOT_INVOICE_VERIFIED`!
        mk_end(
            "s_gbp_prov",
            "eg1",
            AgentEventEvidence::ProviderVerified,
            Some("GBP"),
            Some(100_000),
            Some(false),
            None,
        ),
        mk_end(
            "s_gbp_ext",
            "eg2",
            AgentEventEvidence::ExternallyAssertedStructurallyValidatedOffline,
            Some("GBP"),
            Some(200_000),
            Some(false),
            Some(OFFLINE_INVOICE_TRUST_BOUNDARY),
        ),
        // Missing cost evidence (must not inject 0):
        mk_end(
            "s_nocost",
            "e7",
            AgentEventEvidence::RuntimeMeasured,
            None,
            None,
            None,
            None,
        ),
    ] {
        store.record_agent_event(repo.path(), &ev).unwrap();
    }
    drop(store);
    set_insights_enabled(repo.path(), true, Some(90)).unwrap();

    // Independent numerical oracle:
    // - estimated: USD = 100_000 + 20_000 = 120_000 (n=2), EUR = 50_000 (n=1)
    // - provider_reported: USD = 250_000 (n=1), EUR = 75_000 (n=1)
    // - externally_asserted: USD = 400_000 (n=1), EUR = absent
    // - legacy mixed summary view: USD = 770_000 (n=4, is_estimate=true), EUR = 125_000 (n=2, is_estimate=true)
    let rep = build_agent_stats_report(repo.path(), None, None).unwrap();
    assert_eq!(rep.reconciliation.invalid_token_accounting, 1);
    assert!(rep.estimated_costs_by_currency.is_empty());
    assert!(rep.provider_reported_costs_by_currency.is_empty());
    assert!(rep.externally_asserted_costs_by_currency.is_empty());

    let se = &rep.session_summary_estimated_costs_by_currency;
    assert_eq!(se["USD"].total_micros, 120_000);
    assert_eq!(se["USD"].record_count, 2);
    assert!(se["USD"].is_estimate);
    assert_eq!(se["USD"].trust_boundary, "HOST_OR_PRICING_ESTIMATE");
    assert_eq!(se["EUR"].total_micros, 50_000);
    assert_eq!(se["EUR"].record_count, 1);
    assert!(se["EUR"].is_estimate);

    let sp = &rep.session_summary_provider_reported_costs_by_currency;
    assert_eq!(sp["USD"].total_micros, 250_000);
    assert_eq!(sp["USD"].record_count, 1);
    assert!(!sp["USD"].is_estimate);
    assert_eq!(
        sp["USD"].trust_boundary,
        "PROVIDER_REPORTED_NOT_INVOICE_VERIFIED"
    );
    assert_eq!(sp["EUR"].total_micros, 75_000);
    assert_eq!(sp["EUR"].record_count, 1);
    assert!(!sp["EUR"].is_estimate);

    let sx = &rep.session_summary_externally_asserted_costs_by_currency;
    assert_eq!(sx["USD"].total_micros, 400_000);
    assert_eq!(sx["USD"].record_count, 1);
    assert!(!sx["USD"].is_estimate);
    assert_eq!(sx["USD"].trust_boundary, OFFLINE_INVOICE_TRUST_BOUNDARY);
    assert!(!sx.contains_key("EUR"));

    let leg = &rep.session_summary_costs_by_currency;
    assert_eq!(leg["USD"].total_micros, 770_000);
    assert_eq!(leg["USD"].record_count, 4);
    assert!(leg["USD"].is_estimate);
    assert_eq!(
        leg["USD"].trust_boundary,
        "MIXED_SESSION_SUMMARY_COSTS_NOT_INVOICE_VERIFIED"
    );
    assert_eq!(leg["EUR"].total_micros, 125_000);
    assert_eq!(leg["EUR"].record_count, 2);
    assert!(leg["EUR"].is_estimate);
    assert_eq!(
        leg["EUR"].trust_boundary,
        "MIXED_SESSION_SUMMARY_COSTS_NOT_INVOICE_VERIFIED"
    );
    // Critical regression check: ProviderVerified + ExternallyAsserted ONLY (no estimate tier)
    // MUST still set legacy `is_estimate = true` and stay separate in the 3 trust-tier maps!
    assert_eq!(sp["GBP"].total_micros, 100_000);
    assert!(!sp["GBP"].is_estimate);
    assert_eq!(sx["GBP"].total_micros, 200_000);
    assert!(!sx["GBP"].is_estimate);
    assert!(!se.contains_key("GBP"));
    assert_eq!(leg["GBP"].total_micros, 300_000);
    assert!(leg["GBP"].is_estimate);
    assert_eq!(
        leg["GBP"].trust_boundary,
        "MIXED_SESSION_SUMMARY_COSTS_NOT_INVOICE_VERIFIED"
    );
    assert!(
        rep.telemetry_coverage
            .missing_dimensions
            .contains(&"provider_billed_cost".to_string())
    );
    assert!(!rep.telemetry_coverage.is_complete_telemetry);

    // Pre-Phase-5.1 JSON without the 3 new `session_summary_*_costs_by_currency` keys
    // MUST deserialize cleanly via `#[serde(default)]`.
    let mut old_json = serde_json::to_value(&rep).unwrap();
    let obj = old_json.as_object_mut().unwrap();
    obj.remove("session_summary_estimated_costs_by_currency");
    obj.remove("session_summary_provider_reported_costs_by_currency");
    obj.remove("session_summary_externally_asserted_costs_by_currency");
    let deser: engram::insights::AgentStatsReport = serde_json::from_value(old_json).unwrap();
    assert!(deser.session_summary_estimated_costs_by_currency.is_empty());
    assert!(
        deser
            .session_summary_provider_reported_costs_by_currency
            .is_empty()
    );
    assert!(
        deser
            .session_summary_externally_asserted_costs_by_currency
            .is_empty()
    );

    // Human CLI rendering and JSON CLI output expose isolated tiers and mark billing unavailable.
    let txt = format_agent_stats_report(&rep);
    assert!(txt.contains("Summary est cost:"));
    assert!(txt.contains("Summary prov cost:"));
    assert!(txt.contains("Summary ext asserted:"));
    assert!(txt.contains("Provider billed cost:  UNAVAILABLE"));
    let cli_j: Value =
        serde_json::from_slice(&run_cli(repo.path(), &["stats", "agent", "--json"]).stdout)
            .unwrap();
    assert_eq!(
        cli_j["session_summary_estimated_costs_by_currency"]["USD"]["total_micros"],
        120_000
    );
    assert_eq!(
        cli_j["session_summary_provider_reported_costs_by_currency"]["USD"]["total_micros"],
        250_000
    );
    assert_eq!(
        cli_j["session_summary_externally_asserted_costs_by_currency"]["USD"]["total_micros"],
        400_000
    );
    assert_eq!(
        cli_j["session_summary_costs_by_currency"]["USD"]["is_estimate"],
        true
    );

    // JSON export & CSV export keep all 3 trust-tier events intact with distinct evidence_level.
    let jp = repo.path().join("tiers.json");
    let cp = repo.path().join("tiers.csv");
    assert!(
        run_cli(
            repo.path(),
            &[
                "--format",
                "json",
                "stats",
                "export",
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
                "-o",
                &cp.to_string_lossy(),
                "--force"
            ]
        )
        .status
        .success()
    );
    let ej: Value = serde_json::from_str(&fs::read_to_string(&jp).unwrap()).unwrap();
    assert_eq!(ej["agent_events"].as_array().unwrap().len(), 11);
    let csv_lines = fs::read_to_string(&cp).unwrap();
    assert!(csv_lines.contains("RUNTIME_MEASURED"));
    assert!(csv_lines.contains("PROVIDER_VERIFIED"));
    assert!(csv_lines.contains(OFFLINE_INVOICE_TRUST_BOUNDARY));
}

#[test]
fn test_p5_1_efficiency_delta_disclaimer_and_signs() {
    let repo = TempRepo::new("delta_disclaimer");
    enable_canonical(repo.path());
    let ts = |s: u32| {
        Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, s)
            .unwrap()
            .to_rfc3339()
    };
    let mk = |v: Value| serde_json::to_string(&v).unwrap();
    let fx = repo.path().join("pairs.jsonl");
    let lines = vec![
        // Baseline: 2 requests, 2 tool calls, 1000 input, 200 output
        mk(
            json!({"schema_version":"1.0.0","event_id":"bs","session_id":"b1","event_type":"SESSION_START","timestamp":ts(1),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"bq1","session_id":"b1","request_id":"br1","provider":"anthropic","model":"m1","event_type":"MODEL_REQUEST","timestamp":ts(2),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"bp1","session_id":"b1","request_id":"br1","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts(3),"input_tokens":600,"output_tokens":100,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"bt1","session_id":"b1","parent_event_id":"bp1","tool_name":"Read","tool_origin":"non_mcp","event_type":"AGENT_TOOL_CALL","timestamp":ts(4),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"bq2","session_id":"b1","request_id":"br2","provider":"anthropic","model":"m1","event_type":"MODEL_REQUEST","timestamp":ts(5),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"bp2","session_id":"b1","request_id":"br2","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts(6),"input_tokens":400,"output_tokens":100,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"bt2","session_id":"b1","parent_event_id":"bp2","tool_name":"Grep","tool_origin":"non_mcp","event_type":"AGENT_TOOL_CALL","timestamp":ts(7),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"be","session_id":"b1","event_type":"SESSION_END","timestamp":ts(8),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        // Treatment: 1 request, 1 tool call, 600 input, 120 output (improvement!)
        mk(
            json!({"schema_version":"1.0.0","event_id":"ts","session_id":"t1","event_type":"SESSION_START","timestamp":ts(10),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"tq1","session_id":"t1","request_id":"tr1","provider":"anthropic","model":"m1","event_type":"MODEL_REQUEST","timestamp":ts(11),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"tp1","session_id":"t1","request_id":"tr1","provider":"anthropic","model":"m1","event_type":"MODEL_RESPONSE","timestamp":ts(12),"input_tokens":600,"output_tokens":120,"evidence_level":"PROVIDER_VERIFIED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"tt1","session_id":"t1","parent_event_id":"tp1","tool_name":"mcp__engram__get_context","tool_origin":"engram_mcp","event_type":"AGENT_TOOL_CALL","timestamp":ts(13),"evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
        mk(
            json!({"schema_version":"1.0.0","event_id":"te","session_id":"t1","event_type":"SESSION_END","timestamp":ts(14),"session_status":"completed","evidence_level":"RUNTIME_MEASURED","source_adapter":"canonical"}),
        ),
    ];
    fs::write(&fx, format!("{}\n", lines.join("\n"))).unwrap();
    assert!(
        run_cli(
            repo.path(),
            &[
                "insights",
                "adapter",
                "ingest",
                "canonical",
                "--input",
                &fx.to_string_lossy()
            ]
        )
        .status
        .success()
    );

    // Improvement direction (b1 -> t1): tokens saved = +400 (+40%), request delta = -1, tool delta = -1.
    let imp = build_efficiency_report(repo.path(), Some("t1"), None, Some("b1"), None)
        .unwrap()
        .agent_comparison
        .unwrap();
    let imp_tok = imp.provider_verified_delta.as_ref().unwrap();
    assert_eq!(imp_tok.net_input_tokens_saved, MetricValue::available(400));
    assert_eq!(imp_tok.net_output_tokens_saved, MetricValue::available(80));
    assert_eq!(
        imp_tok.input_token_savings_percent.percent,
        MetricValue::available(40.0)
    );
    assert_eq!(imp.model_request_delta, Some(-1));
    assert_eq!(imp.tool_call_delta, Some(-1));
    assert!(imp.disclaimer.contains("baseline - treatment"));
    assert!(imp.disclaimer.contains("treatment - baseline"));
    assert!(
        imp.disclaimer
            .contains("positive = savings, negative = overhead")
    );
    assert!(
        imp.disclaimer
            .contains("negative = reduction, positive = overhead")
    );
    assert!(
        !imp.disclaimer
            .contains("Negative values indicate overhead.")
    );

    // Regression direction (t1 -> b1): tokens saved = -400 (-66.67%), request delta = +1, tool delta = +1.
    let reg = build_efficiency_report(repo.path(), Some("b1"), None, Some("t1"), None)
        .unwrap()
        .agent_comparison
        .unwrap();
    let reg_tok = reg.provider_verified_delta.as_ref().unwrap();
    assert_eq!(reg_tok.net_input_tokens_saved, MetricValue::available(-400));
    assert_eq!(reg_tok.net_output_tokens_saved, MetricValue::available(-80));
    match &reg_tok.input_token_savings_percent.percent {
        MetricValue::Available { value } => assert!((value + 200.0 / 3.0).abs() < 1e-9),
        other => panic!("expected available negative percent, got {other:?}"),
    }
    assert_eq!(reg.model_request_delta, Some(1));
    assert_eq!(reg.tool_call_delta, Some(1));
}
