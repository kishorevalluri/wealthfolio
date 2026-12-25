use super::DbAccess;
use rusqlite::Connection;

const UP: &str = include_str!("../../migrations/2026-12-25-000001_nse_bhavcopy_provider/up.sql");

fn insert_asset(
    conn: &Connection,
    id: &str,
    mic: Option<&str>,
    isin: Option<&str>,
    provider_config: Option<&str>,
) {
    let metadata = isin.map(|isin| format!(r#"{{"identifiers":{{"isin":"{isin}"}}}}"#));
    conn.execute(
        "INSERT INTO assets (id, kind, name, quote_mode, quote_ccy, instrument_type,
                             instrument_symbol, instrument_exchange_mic, metadata, provider_config)
         VALUES (?1, 'INVESTMENT', ?1, 'MARKET', 'INR', 'EQUITY', ?1, ?2, ?3, ?4)",
        rusqlite::params![id, mic, metadata, provider_config],
    )
    .unwrap();
}

fn provider(conn: &Connection, id: &str) -> Option<String> {
    conn.query_row(
        "SELECT json_extract(provider_config, '$.preferred_provider') FROM assets WHERE id = ?1",
        [id],
        |row| row.get(0),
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

fn data_source(conn: &Connection, id: &str) -> String {
    conn.query_row(
        "SELECT data_source FROM quote_sync_state WHERE asset_id = ?1",
        [id],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn adds_nse_first_and_moves_listed_indian_shares_off_yahoo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nse.db");
    DbAccess::plaintext(path.to_str().unwrap())
        .run_migrations()
        .unwrap();
    let conn = Connection::open(path).unwrap();

    let (priority, enabled): (i64, bool) = conn
        .query_row(
            "SELECT priority, enabled FROM market_data_providers WHERE id = 'NSE_BHAVCOPY'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let yahoo: i64 = conn
        .query_row(
            "SELECT priority FROM market_data_providers WHERE id = 'YAHOO'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(enabled);
    assert!(priority < yahoo, "NSE ranks ahead of Yahoo");

    // Moved: NSE listings with no provider or Yahoo (overrides kept), and a
    // BSE listing with an ISIN.
    insert_asset(&conn, "RELIANCE", Some("XNSE"), None, None);
    insert_asset(
        &conn,
        "TCS",
        Some("XNSE"),
        Some("INE467B01029"),
        Some(r#"{"preferred_provider":"YAHOO","overrides":{"YAHOO":{"symbol":"TCS.NS"}}}"#),
    );
    insert_asset(&conn, "500325", Some("XBOM"), Some("INE002A01018"), None);
    // Left alone: a BSE listing without an ISIN, a chosen provider, another
    // exchange, a config that is not an object, and an unlisted share.
    insert_asset(&conn, "532540", Some("XBOM"), None, None);
    insert_asset(
        &conn,
        "INFY",
        Some("XNSE"),
        None,
        Some(r#"{"preferred_provider":"CUSTOM_SCRAPER"}"#),
    );
    insert_asset(&conn, "AAPL", Some("XNAS"), None, None);
    insert_asset(&conn, "WIPRO", Some("XNSE"), None, Some("[]"));
    insert_asset(&conn, "HDFC", None, Some("INE001A01036"), None);
    // A position closed long ago is no longer synced: it keeps Yahoo.
    insert_asset(&conn, "SOLD", Some("XNSE"), None, None);

    for (id, source) in [
        ("RELIANCE", "YAHOO"),
        ("RELIANCE", "MANUAL"),
        ("TCS", "YAHOO"),
        ("532540", "YAHOO"),
        ("INFY", "YAHOO"),
        ("SOLD", "YAHOO"),
    ] {
        conn.execute(
            "INSERT INTO quotes (id, asset_id, day, source, close, currency, created_at, timestamp)
             VALUES (?1 || ?2, ?1, '2026-12-01', ?2, '10', 'INR', '2026-12-01', '2026-12-01')",
            rusqlite::params![id, source],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO quote_sync_state (asset_id, data_source, position_closed_date)
         VALUES ('SOLD', 'YAHOO', '2025-01-10')",
        [],
    )
    .unwrap();
    for (id, source) in [("RELIANCE", "YAHOO"), ("INFY", "CUSTOM_SCRAPER")] {
        conn.execute(
            "INSERT INTO quote_sync_state (asset_id, data_source, error_count, last_error)
             VALUES (?1, ?2, 4, 'boom')",
            rusqlite::params![id, source],
        )
        .unwrap();
    }

    conn.execute_batch(UP).unwrap();

    for id in ["RELIANCE", "TCS", "500325"] {
        assert_eq!(provider(&conn, id).as_deref(), Some("NSE_BHAVCOPY"), "{id}");
    }
    let kept_override: String = conn
        .query_row(
            "SELECT json_extract(provider_config, '$.overrides.YAHOO.symbol') FROM assets WHERE id = 'TCS'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept_override, "TCS.NS");
    for id in ["532540", "AAPL", "WIPRO", "HDFC", "SOLD"] {
        assert_eq!(provider(&conn, id), None, "{id}");
    }
    assert_eq!(provider(&conn, "INFY").as_deref(), Some("CUSTOM_SCRAPER"));

    // Yahoo prices of moved shares go; manual prices and others' stay.
    assert_eq!(quote_sources(&conn, "RELIANCE"), vec!["MANUAL"]);
    assert!(quote_sources(&conn, "TCS").is_empty());
    assert_eq!(quote_sources(&conn, "532540"), vec!["YAHOO"]);
    assert_eq!(quote_sources(&conn, "INFY"), vec!["YAHOO"]);
    assert_eq!(quote_sources(&conn, "SOLD"), vec!["YAHOO"]);
    let backed_up: Vec<String> = conn
        .prepare("SELECT asset_id FROM quotes_yahoo_before_nse ORDER BY asset_id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(backed_up, vec!["RELIANCE", "TCS"]);

    assert_eq!(data_source(&conn, "RELIANCE"), "");
    assert_eq!(data_source(&conn, "INFY"), "CUSTOM_SCRAPER");
    let errors: (i64, Option<String>) = conn
        .query_row(
            "SELECT error_count, last_error FROM quote_sync_state WHERE asset_id = 'RELIANCE'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(errors, (0, None));

    // A second run leaves shares already on NSE, and their fallback prices, alone.
    conn.execute(
        "INSERT INTO quotes (id, asset_id, day, source, close, currency, created_at, timestamp)
         VALUES ('fallback', 'TCS', '2026-12-02', 'YAHOO', '11', 'INR', '2026-12-02', '2026-12-02')",
        [],
    )
    .unwrap();
    conn.execute_batch(UP).unwrap();
    assert_eq!(quote_sources(&conn, "TCS"), vec!["YAHOO"]);
}

#[test]
fn prices_delisted_manual_shares_from_nse_but_keeps_hand_priced_ones_manual() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nse-delisted.db");
    DbAccess::plaintext(path.to_str().unwrap())
        .run_migrations()
        .unwrap();
    let conn = Connection::open(path).unwrap();
    let manual = |id: &str, isin: Option<&str>, ccy: &str| {
        insert_asset(&conn, id, None, isin, None);
        conn.execute(
            "UPDATE assets SET quote_mode = 'MANUAL', quote_ccy = ?2 WHERE id = ?1",
            rusqlite::params![id, ccy],
        )
        .unwrap();
    };
    manual("HDFC", Some("INE001A01036"), "INR");
    manual("PREIPO", Some("INE999X01011"), "INR");
    manual("NOISIN", None, "INR");
    manual("USDCO", Some("INE043D01016"), "USD");
    conn.execute(
        "INSERT INTO quotes (id, asset_id, day, source, close, currency, created_at, timestamp)
         VALUES ('m1', 'PREIPO', '2026-12-01', 'MANUAL', '50', 'INR', '2026-12-01', '2026-12-01')",
        [],
    )
    .unwrap();

    conn.execute_batch(UP).unwrap();

    let mode = |id: &str| -> String {
        conn.query_row("SELECT quote_mode FROM assets WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap()
    };
    assert_eq!(mode("HDFC"), "MARKET");
    assert_eq!(provider(&conn, "HDFC").as_deref(), Some("NSE_BHAVCOPY"));
    for id in ["PREIPO", "NOISIN", "USDCO"] {
        assert_eq!(mode(id), "MANUAL", "{id}");
        assert_eq!(provider(&conn, id), None, "{id}");
    }
}
