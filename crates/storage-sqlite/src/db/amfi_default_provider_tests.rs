use super::DbAccess;
use rusqlite::Connection;

const UP: &str = include_str!("../../migrations/2026-12-17-000001_amfi_default_provider/up.sql");

const ISIN: &str = "INF879O01027";

/// A distinct fund ISIN for each asset, as an asset's symbol is unique.
fn isin(n: u32) -> String {
    format!("INF879O01{n:03}")
}

fn insert_asset(
    conn: &Connection,
    id: &str,
    symbol: &str,
    mic: Option<&str>,
    metadata: Option<&str>,
    provider_config: Option<&str>,
) {
    conn.execute(
        "INSERT INTO assets (id, kind, name, quote_mode, quote_ccy, instrument_type,
                             instrument_symbol, instrument_exchange_mic, metadata, provider_config)
         VALUES (?1, 'INVESTMENT', ?1, 'MARKET', 'INR', 'EQUITY', ?2, ?3, ?4, ?5)",
        rusqlite::params![id, symbol, mic, metadata, provider_config],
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

fn data_source(conn: &Connection, id: &str) -> String {
    conn.query_row(
        "SELECT data_source FROM quote_sync_state WHERE asset_id = ?1",
        [id],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn turns_amfi_on_and_moves_unlisted_funds_without_a_chosen_provider() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("amfi.db");
    DbAccess::plaintext(path.to_str().unwrap())
        .run_migrations()
        .unwrap();
    let conn = Connection::open(path).unwrap();
    let meta = format!(r#"{{"identifiers":{{"isin":"{ISIN}"}}}}"#);

    // Moved: no provider, an empty config, the ISIN in metadata, Yahoo with no
    // price, and a config that carries other settings.
    insert_asset(&conn, "no-config", &isin(1), None, None, None);
    insert_asset(
        &conn,
        "empty-config",
        &isin(50).to_lowercase(),
        Some(""),
        None,
        Some("{}"),
    );
    insert_asset(&conn, "by-metadata", "Some Fund", None, Some(&meta), None);
    insert_asset(
        &conn,
        "yahoo-no-quotes",
        &isin(11),
        None,
        None,
        Some(r#"{"preferred_provider":"YAHOO"}"#),
    );
    insert_asset(
        &conn,
        "keeps-overrides",
        &isin(12),
        None,
        None,
        Some(r#"{"overrides":{"x":1}}"#),
    );
    // Left alone: a listed ETF, a provider the user chose, Yahoo with prices,
    // another currency or ISIN, and a fund with no ISIN anywhere.
    insert_asset(&conn, "listed", &isin(2), Some("XBOM"), None, None);
    insert_asset(
        &conn,
        "manual-pick",
        &isin(13),
        None,
        None,
        Some(r#"{"preferred_provider":"CUSTOM_SCRAPER"}"#),
    );
    insert_asset(&conn, "unset-quoted", &isin(40), None, None, None);
    insert_asset(&conn, "array-config", &isin(41), None, None, Some("[]"));
    insert_asset(
        &conn,
        "string-config",
        &isin(42),
        None,
        None,
        Some(r#""x""#),
    );
    insert_asset(
        &conn,
        "yahoo-quoted",
        &isin(14),
        None,
        None,
        Some(r#"{"preferred_provider":"YAHOO"}"#),
    );
    insert_asset(&conn, "stock", "INE002A01018", None, None, None);
    insert_asset(&conn, "no-isin", "Some Fund Name", None, None, None);
    conn.execute("UPDATE assets SET quote_ccy = 'USD' WHERE id = 'stock'", [])
        .unwrap();
    insert_asset(&conn, "usd-fund", &isin(3), None, None, None);
    conn.execute(
        "UPDATE assets SET quote_ccy = 'USD' WHERE id = 'usd-fund'",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO quotes (id, asset_id, day, source, close, currency, created_at, timestamp)
         VALUES ('q1', 'yahoo-quoted', '2026-12-01', 'YAHOO', '10', 'INR', '2026-12-01', '2026-12-01'),
                ('q2', 'unset-quoted', '2026-12-01', 'YAHOO', '10', 'INR', '2026-12-01', '2026-12-01')",
        [],
    )
    .unwrap();
    for (id, source, errors) in [
        ("no-config", "YAHOO", 3),
        ("yahoo-no-quotes", "", 1),
        ("manual-pick", "CUSTOM_SCRAPER", 2),
        ("yahoo-quoted", "YAHOO", 0),
    ] {
        conn.execute(
            "INSERT INTO quote_sync_state (asset_id, data_source, error_count, last_error)
             VALUES (?1, ?2, ?3, 'boom')",
            rusqlite::params![id, source, errors],
        )
        .unwrap();
    }
    conn.execute(
        "UPDATE market_data_providers SET enabled = FALSE WHERE id = 'AMFI'",
        [],
    )
    .unwrap();

    conn.execute_batch(UP).unwrap();

    let enabled: bool = conn
        .query_row(
            "SELECT enabled FROM market_data_providers WHERE id = 'AMFI'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(enabled);
    for id in [
        "no-config",
        "empty-config",
        "by-metadata",
        "yahoo-no-quotes",
        "keeps-overrides",
        "usd-fund",
    ] {
        assert_eq!(provider(&conn, id).as_deref(), Some("AMFI"), "{id}");
    }
    let overrides: i64 = conn
        .query_row(
            "SELECT json_extract(provider_config, '$.overrides.x') FROM assets WHERE id = 'keeps-overrides'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(overrides, 1);
    assert_eq!(provider(&conn, "listed"), None);
    assert_eq!(
        provider(&conn, "manual-pick").as_deref(),
        Some("CUSTOM_SCRAPER")
    );
    assert_eq!(provider(&conn, "yahoo-quoted").as_deref(), Some("YAHOO"));
    for id in [
        "stock",
        "no-isin",
        "unset-quoted",
        "array-config",
        "string-config",
    ] {
        assert_eq!(provider(&conn, id), None, "{id}");
    }

    // Moved funds go back to their provider's choice; the others keep theirs.
    assert_eq!(data_source(&conn, "no-config"), "");
    assert_eq!(data_source(&conn, "yahoo-no-quotes"), "");
    assert_eq!(data_source(&conn, "manual-pick"), "CUSTOM_SCRAPER");
    assert_eq!(data_source(&conn, "yahoo-quoted"), "YAHOO");
    let errors: (i64, Option<String>) = conn
        .query_row(
            "SELECT error_count, last_error FROM quote_sync_state WHERE asset_id = 'no-config'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(errors, (0, None));
    let kept: i64 = conn
        .query_row(
            "SELECT error_count FROM quote_sync_state WHERE asset_id = 'manual-pick'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, 2);

    // A second run changes nothing.
    conn.execute_batch(UP).unwrap();
    assert_eq!(provider(&conn, "no-config").as_deref(), Some("AMFI"));
}

#[test]
fn leaves_amfi_off_and_funds_alone_when_it_was_turned_off_after_use() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("amfi-off.db");
    DbAccess::plaintext(path.to_str().unwrap())
        .run_migrations()
        .unwrap();
    let conn = Connection::open(path).unwrap();
    insert_asset(&conn, "fund", &isin(1), None, None, None);
    conn.execute(
        "UPDATE market_data_providers
         SET enabled = FALSE, last_synced_at = '2026-12-01T00:00:00Z', last_sync_status = 'OK'
         WHERE id = 'AMFI'",
        [],
    )
    .unwrap();

    conn.execute_batch(UP).unwrap();

    let enabled: bool = conn
        .query_row(
            "SELECT enabled FROM market_data_providers WHERE id = 'AMFI'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!enabled);
    assert_eq!(provider(&conn, "fund"), None);
}
