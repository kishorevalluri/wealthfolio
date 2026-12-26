-- NPS government and corporate default schemes used to keep the name the
-- statement gave them ("NPS TRUST- A/C - UTI PENSION FUND SCHEME - CENTRAL
-- GOVT"); imports now name them "{manager} PENSION FUND SCHEME - {sector}",
-- as for the other schemes. Assets saved under the old spelling take the new
-- one, so the next import finds them instead of adding a second asset. An
-- asset whose new name another asset already has is left as it is. The old
-- names are kept so down.sql can put them back.
CREATE TABLE IF NOT EXISTS nps_scheme_names_before (
    asset_id TEXT PRIMARY KEY,
    instrument_symbol TEXT,
    name TEXT
);

CREATE TEMP TABLE nps_managers (manager TEXT);
INSERT INTO nps_managers (manager) VALUES
    ('ADITYA BIRLA'), ('AXIS'), ('DSP'), ('HDFC'), ('ICICI'), ('KOTAK'),
    ('LIC'), ('MAX'), ('SBI'), ('TATA'), ('UTI');

CREATE TEMP TABLE nps_sectors (sector TEXT, spelling TEXT);
INSERT INTO nps_sectors (sector, spelling) VALUES
    ('CENTRAL GOVT', 'CENTRAL GOVT'), ('STATE GOVT', 'STATE GOVT'),
    ('CORPORATE CG', 'CORPORATE CG'), ('CORPORATE CG', 'CORPORATE-CG');

CREATE TEMP TABLE nps_candidates AS
SELECT id AS asset_id, instrument_symbol AS old_symbol, name AS old_name
FROM assets
WHERE kind = 'INVESTMENT'
  AND instrument_type = 'EQUITY'
  AND upper(coalesce(quote_ccy, '')) = 'INR'
  AND (instrument_exchange_mic IS NULL OR trim(instrument_exchange_mic) = '')
  AND instr(upper(instrument_symbol), 'PENSION FUND SCHEME') > 0
  AND instr(upper(instrument_symbol), 'TIER') = 0
  AND upper(coalesce(
        CASE WHEN json_valid(metadata) THEN json_extract(metadata, '$.identifiers.isin') END,
        '')) NOT LIKE 'INF%';

-- The manager named first, and the sector.
CREATE TEMP TABLE nps_renames AS
SELECT c.asset_id, c.old_symbol, c.old_name,
       (SELECT m.manager || ' PENSION FUND SCHEME - ' || s.sector
        FROM nps_managers m, nps_sectors s
        WHERE instr(upper(c.old_symbol), m.manager) > 0
          AND instr(upper(c.old_symbol), s.spelling) > 0
          AND NOT EXISTS (
                SELECT 1 FROM nps_managers earlier
                WHERE instr(upper(c.old_symbol), earlier.manager) > 0
                  AND instr(upper(c.old_symbol), earlier.manager)
                      < instr(upper(c.old_symbol), m.manager))
        LIMIT 1) AS new_symbol
FROM nps_candidates c;
DROP TABLE nps_candidates;

DELETE FROM nps_renames
WHERE new_symbol IS NULL
   OR new_symbol = upper(old_symbol)
   OR EXISTS (SELECT 1 FROM assets b
              WHERE b.instrument_type = 'EQUITY'
                AND upper(b.instrument_symbol) = nps_renames.new_symbol
                AND (b.instrument_exchange_mic IS NULL OR trim(b.instrument_exchange_mic) = ''));

-- Two old spellings of one scheme: only the first takes the new name.
DELETE FROM nps_renames
WHERE rowid NOT IN (SELECT min(rowid) FROM nps_renames GROUP BY new_symbol);

INSERT OR IGNORE INTO nps_scheme_names_before (asset_id, instrument_symbol, name)
SELECT asset_id, old_symbol, old_name FROM nps_renames;

UPDATE assets
SET instrument_symbol = (SELECT new_symbol FROM nps_renames r WHERE r.asset_id = assets.id),
    name = CASE
        WHEN name IS NULL OR upper(trim(name)) = upper(trim(instrument_symbol))
            THEN (SELECT new_symbol FROM nps_renames r WHERE r.asset_id = assets.id)
        ELSE name END,
    display_code = CASE
        WHEN display_code IS NOT NULL AND upper(trim(display_code)) = upper(trim(instrument_symbol))
            THEN (SELECT new_symbol FROM nps_renames r WHERE r.asset_id = assets.id)
        ELSE display_code END,
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE id IN (SELECT asset_id FROM nps_renames);

DROP TABLE nps_renames;
DROP TABLE nps_sectors;
DROP TABLE nps_managers;
