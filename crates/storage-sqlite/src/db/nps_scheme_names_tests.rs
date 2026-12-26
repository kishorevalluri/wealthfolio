use super::DbAccess;
use rusqlite::Connection;

const UP: &str = include_str!("../../migrations/2026-12-26-000002_nps_scheme_names/up.sql");
const DOWN: &str = include_str!("../../migrations/2026-12-26-000002_nps_scheme_names/down.sql");

fn insert_asset(conn: &Connection, id: &str, symbol: &str, mic: Option<&str>, isin: Option<&str>) {
    let metadata = isin.map(|isin| format!(r#"{{"identifiers":{{"isin":"{isin}"}}}}"#));
    conn.execute(
        "INSERT INTO assets (id, kind, name, display_code, quote_mode, quote_ccy, instrument_type,
                             instrument_symbol, instrument_exchange_mic, metadata)
         VALUES (?1, 'INVESTMENT', ?2, ?2, 'MANUAL', 'INR', 'EQUITY', ?2, ?3, ?4)",
        rusqlite::params![id, symbol, mic, metadata],
    )
    .unwrap();
}

fn symbol_and_name(conn: &Connection, id: &str) -> (String, String, String) {
    conn.query_row(
        "SELECT instrument_symbol, name, display_code FROM assets WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

#[test]
fn old_spellings_of_govt_nps_schemes_take_the_new_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nps.db");
    DbAccess::plaintext(path.to_str().unwrap())
        .run_migrations()
        .unwrap();
    let conn = Connection::open(path).unwrap();

    let old_uti = "NPS TRUST- A/C - UTI PENSION FUND SCHEME - CENTRAL GOVT";
    insert_asset(&conn, "uti", old_uti, None, None);
    insert_asset(
        &conn,
        "sbi",
        "SBI PENSION FUND SCHEME - STATE GOVT",
        None,
        None,
    );
    insert_asset(
        &conn,
        "corp",
        "NPS TRUST A/C LIC PENSION FUND SCHEME - CORPORATE-CG",
        None,
        None,
    );
    // Left alone: a class/tier scheme, a fund with an ISIN, a listed share,
    // and an old spelling whose new name another asset already has.
    insert_asset(
        &conn,
        "tier",
        "NPS TRUST- A/C HDFC PENSION FUND SCHEME C - TIER I",
        None,
        None,
    );
    insert_asset(
        &conn,
        "fund",
        "ICICI PENSION FUND SCHEME - CENTRAL GOVT",
        None,
        Some("INF000000001"),
    );
    insert_asset(
        &conn,
        "listed",
        "KOTAK PENSION FUND SCHEME - CENTRAL GOVT",
        Some("XNSE"),
        None,
    );
    insert_asset(
        &conn,
        "new",
        "SBI PENSION FUND SCHEME - CENTRAL GOVT",
        None,
        None,
    );
    insert_asset(
        &conn,
        "dup",
        "NPS TRUST- A/C - SBI PENSION FUND SCHEME - CENTRAL GOVT",
        None,
        None,
    );

    conn.execute_batch(UP).unwrap();

    let renamed = "UTI PENSION FUND SCHEME - CENTRAL GOVT".to_string();
    assert_eq!(
        symbol_and_name(&conn, "uti"),
        (renamed.clone(), renamed.clone(), renamed)
    );
    assert_eq!(
        symbol_and_name(&conn, "corp").0,
        "LIC PENSION FUND SCHEME - CORPORATE CG"
    );
    assert_eq!(
        symbol_and_name(&conn, "sbi").0,
        "SBI PENSION FUND SCHEME - STATE GOVT"
    );
    for (id, symbol) in [
        ("tier", "NPS TRUST- A/C HDFC PENSION FUND SCHEME C - TIER I"),
        ("fund", "ICICI PENSION FUND SCHEME - CENTRAL GOVT"),
        ("listed", "KOTAK PENSION FUND SCHEME - CENTRAL GOVT"),
        (
            "dup",
            "NPS TRUST- A/C - SBI PENSION FUND SCHEME - CENTRAL GOVT",
        ),
    ] {
        assert_eq!(symbol_and_name(&conn, id).0, symbol, "{id}");
    }

    conn.execute_batch(DOWN).unwrap();
    let old = old_uti.to_string();
    assert_eq!(
        symbol_and_name(&conn, "uti"),
        (old.clone(), old.clone(), old)
    );
    assert_eq!(
        symbol_and_name(&conn, "corp").0,
        "NPS TRUST A/C LIC PENSION FUND SCHEME - CORPORATE-CG"
    );
}
