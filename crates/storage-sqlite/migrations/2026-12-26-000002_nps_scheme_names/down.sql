CREATE TABLE IF NOT EXISTS nps_scheme_names_before (
    asset_id TEXT PRIMARY KEY,
    instrument_symbol TEXT,
    name TEXT
);

UPDATE assets
SET name = CASE
        WHEN upper(trim(coalesce(name, ''))) = upper(trim(instrument_symbol))
            THEN (SELECT b.name FROM nps_scheme_names_before b WHERE b.asset_id = assets.id)
        ELSE name END,
    display_code = CASE
        WHEN display_code IS NOT NULL AND upper(trim(display_code)) = upper(trim(instrument_symbol))
            THEN (SELECT b.instrument_symbol FROM nps_scheme_names_before b WHERE b.asset_id = assets.id)
        ELSE display_code END,
    instrument_symbol = (SELECT b.instrument_symbol FROM nps_scheme_names_before b
                         WHERE b.asset_id = assets.id),
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE id IN (SELECT asset_id FROM nps_scheme_names_before);

DROP TABLE nps_scheme_names_before;
