use super::DbAccess;
use rusqlite::Connection;

const UP: &str = include_str!("../../migrations/2026-12-26-000003_nps_trust_provider/up.sql");
const DOWN: &str = include_str!("../../migrations/2026-12-26-000003_nps_trust_provider/down.sql");

fn insert_asset(
    conn: &Connection,
    id: &str,
    symbol: &str,
    mic: Option<&str>,
    isin: Option<&str>,
    provider_config: Option<&str>,
) {
    let metadata = isin.map(|isin| format!(r#"{{"identifiers":{{"isin":"{isin}"}}}}"#));
    conn.execute(
        "INSERT INTO assets (id, kind, name, quote_mode, quote_ccy, instrument_type,
                             instrument_symbol, instrument_exchange_mic, metadata, provider_config)
         VALUES (?1, 'INVESTMENT', ?2, 'MANUAL', 'INR', 'EQUITY', ?2, ?3, ?4, ?5)",
        rusqlite::params![id, symbol, mic, metadata, provider_config],
    )
    .unwrap();
}

fn insert_quote(conn: &Connection, asset: &str, day: &str, source: &str) {
    conn.execute(
        "INSERT INTO quotes (id, asset_id, day, source, close, currency, created_at, timestamp)
         VALUES (?1 || '_' || ?2 || '_' || ?3, ?1, ?2, ?3, '10', 'INR', ?2, ?2)",
        rusqlite::params![asset, day, source],
    )
    .unwrap();
}

fn mode_and_provider(conn: &Connection, id: &str) -> (String, Option<String>) {
    conn.query_row(
        "SELECT quote_mode, json_extract(provider_config, '$.preferred_provider') FROM assets WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

fn quote_sources(conn: &Connection, id: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT source FROM quotes WHERE asset_id = ?1 ORDER BY source")
        .unwrap();
    stmt.query_map([id], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn adds_nps_trust_and_moves_manual_nps_schemes_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nps-trust.db");
    DbAccess::plaintext(path.to_str().unwrap())
        .run_migrations()
        .unwrap();
    let conn = Connection::open(path).unwrap();

    let enabled: bool = conn
        .query_row(
            "SELECT enabled FROM market_data_providers WHERE id = 'NPS_TRUST'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(enabled);

    insert_asset(
        &conn,
        "e",
        "ICICI PENSION FUND SCHEME E - TIER I",
        None,
        None,
        None,
    );
    // Names NPS Trust can't find a scheme by (no class, no manager) stay.
    insert_asset(
        &conn,
        "noclass",
        "HDFC PENSION FUND SCHEME - TIER I",
        None,
        None,
        None,
    );
    insert_asset(
        &conn,
        "nomanager",
        "SAMPLE PENSION FUND SCHEME E - TIER I",
        None,
        None,
        None,
    );
    insert_asset(
        &conn,
        "govt",
        "UTI PENSION FUND SCHEME - CENTRAL GOVT",
        None,
        None,
        Some("{}"),
    );
    insert_asset(
        &conn,
        "raw",
        "NPS TRUST- A/C HDFC PENSIONFUND MANAGEMENT LIMITEDSCHEME C - TIER I POP",
        None,
        None,
        None,
    );
    // Left alone: a fund with an ISIN, a listed share, a provider the user
    // picked, and an unrelated manual asset.
    insert_asset(
        &conn,
        "fund",
        "SAMPLE PENSION FUND SCHEME - TIER I",
        None,
        Some("INF000000001"),
        None,
    );
    insert_asset(
        &conn,
        "listed",
        "SAMPLE PENSION FUND SCHEME C - TIER I",
        Some("XNSE"),
        None,
        None,
    );
    insert_asset(
        &conn,
        "picked",
        "LIC PENSION FUND SCHEME G - TIER I",
        None,
        None,
        Some(r#"{"preferred_provider":"CUSTOM_SCRAPER"}"#),
    );
    insert_asset(&conn, "other", "SAMPLE UNLISTED SHARE", None, None, None);

    insert_quote(&conn, "e", "2026-11-03", "MANUAL");
    insert_quote(&conn, "other", "2026-11-03", "MANUAL");
    conn.execute(
        "INSERT INTO quote_sync_state (asset_id, data_source, error_count, last_error)
         VALUES ('e', 'MANUAL', 3, 'boom')",
        [],
    )
    .unwrap();

    conn.execute_batch(UP).unwrap();

    for id in ["e", "govt", "raw"] {
        assert_eq!(
            mode_and_provider(&conn, id),
            ("MARKET".to_string(), Some("NPS_TRUST".to_string())),
            "{id}"
        );
    }
    for id in ["fund", "listed", "other", "noclass", "nomanager"] {
        assert_eq!(
            mode_and_provider(&conn, id),
            ("MANUAL".to_string(), None),
            "{id}"
        );
    }
    assert_eq!(
        mode_and_provider(&conn, "picked"),
        ("MANUAL".to_string(), Some("CUSTOM_SCRAPER".to_string()))
    );
    assert_eq!(quote_sources(&conn, "e"), vec!["BROKER"]);
    assert_eq!(quote_sources(&conn, "other"), vec!["MANUAL"]);
    let (source, errors): (String, i64) = conn
        .query_row(
            "SELECT data_source, error_count FROM quote_sync_state WHERE asset_id = 'e'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((source.as_str(), errors), ("", 0));

    // NPS Trust prices arrive; going back keeps every price as manual.
    insert_quote(&conn, "e", "2026-11-04", "NPS_TRUST");
    conn.execute_batch(DOWN).unwrap();
    assert_eq!(mode_and_provider(&conn, "e"), ("MANUAL".to_string(), None));
    assert_eq!(
        mode_and_provider(&conn, "govt"),
        ("MANUAL".to_string(), None)
    );
    assert_eq!(quote_sources(&conn, "e"), vec!["MANUAL", "MANUAL"]);
    let providers: i64 = conn
        .query_row(
            "SELECT count(*) FROM market_data_providers WHERE id = 'NPS_TRUST'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(providers, 0);
}
