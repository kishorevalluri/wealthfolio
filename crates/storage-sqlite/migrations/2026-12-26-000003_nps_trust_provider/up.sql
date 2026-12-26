-- NPS Trust publishes the official daily NAV of every NPS scheme. NPS
-- schemes have no ISIN or exchange listing, so no other provider prices them.
INSERT OR IGNORE INTO market_data_providers (id, name, description, url, priority, enabled, logo_filename, last_synced_at, last_sync_status, last_sync_error)
VALUES
    ('NPS_TRUST', 'NPS Trust', 'Daily NAVs of National Pension System (NPS) schemes from NPS Trust''s published NAV reports, matched by scheme name. History back to 2009. No API key required. Used only for NPS schemes.', 'https://npstrust.org.in/scheme-wise-nav', 15, TRUE, 'nps.svg', NULL, NULL, NULL);

-- NPS schemes the statement imports kept as manual assets: an INR scheme
-- with no exchange and no fund ISIN, named "... PENSION FUND SCHEME ..."
-- with a tier, or a Govt or Corporate CG sector. They move to NPS Trust;
-- a provider the user picked stays. The ids are kept for down.sql.
CREATE TABLE IF NOT EXISTS nps_trust_from_manual (asset_id TEXT PRIMARY KEY);
INSERT OR IGNORE INTO nps_trust_from_manual (asset_id)
SELECT id
FROM (
    SELECT id, provider_config, metadata,
           replace(replace(replace(replace(upper(coalesce(instrument_symbol, '')),
               ' ', ''), '-', ''), '/', ''), '.', '') AS letters,
           ' ' || replace(replace(replace(replace(upper(coalesce(instrument_symbol, '')),
               '-', ' '), '/', ' '), '.', ' '), ',', ' ') || ' ' AS words
    FROM assets
    WHERE kind = 'INVESTMENT'
      AND quote_mode = 'MANUAL'
      AND instrument_type = 'EQUITY'
      AND upper(coalesce(quote_ccy, '')) = 'INR'
      AND (instrument_exchange_mic IS NULL OR trim(instrument_exchange_mic) = '')
)
WHERE instr(letters, 'PENSIONFUND') > 0
  -- Only names NPS Trust's scheme can be found by: a class and tier, or a
  -- Govt or Corporate CG sector, and a fund manager named as a whole word.
  AND (letters GLOB '*SCHEME[ACEG]TIER[I12]*'
       OR letters GLOB '*SCHEME*CENTRALGOVT*'
       OR letters GLOB '*SCHEME*STATEGOVT*'
       OR letters GLOB '*SCHEME*CORPORATECG*')
  AND (instr(words, ' ADITYA BIRLA ') > 0
       OR instr(words, ' KOTAK ') > 0
       OR instr(words, ' ICICI ') > 0
       OR instr(words, ' HDFC ') > 0
       OR instr(words, ' TATA ') > 0
       OR instr(words, ' AXIS ') > 0
       OR instr(words, ' SBI ') > 0
       OR instr(words, ' UTI ') > 0
       OR instr(words, ' LIC ') > 0
       OR instr(words, ' MAX ') > 0
       OR instr(words, ' DSP ') > 0)
  AND upper(coalesce(
        CASE WHEN json_valid(metadata) THEN json_extract(metadata, '$.identifiers.isin') END,
        '')) NOT LIKE 'INF%'
  AND (provider_config IS NULL
       OR ((CASE WHEN json_valid(provider_config) THEN json_type(provider_config) END) = 'object'
           AND json_extract(provider_config, '$.preferred_provider') IS NULL));

UPDATE assets
SET quote_mode = 'MARKET',
    provider_config = json_set(coalesce(provider_config, '{}'), '$.preferred_provider', 'NPS_TRUST'),
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE id IN (SELECT asset_id FROM nps_trust_from_manual)
  AND quote_mode = 'MANUAL';

-- Their manual prices (the NAVs of their own trades and statements) become
-- broker prices, which rank below NPS Trust's.
UPDATE OR IGNORE quotes
SET source = 'BROKER',
    id = asset_id || '_' || day || '_BROKER'
WHERE asset_id IN (SELECT asset_id FROM nps_trust_from_manual)
  AND upper(source) = 'MANUAL';
DELETE FROM quotes
WHERE asset_id IN (SELECT asset_id FROM nps_trust_from_manual)
  AND upper(source) = 'MANUAL';

-- An empty source sends the next sync to NPS Trust for the whole history.
UPDATE quote_sync_state
SET data_source = '',
    error_count = 0,
    last_error = NULL,
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE asset_id IN (SELECT asset_id FROM nps_trust_from_manual);
