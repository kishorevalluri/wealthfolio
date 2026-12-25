-- Mutual funds an import placed on Yahoo's BSE fund codes (0P0000XXXX, a
-- Morningstar id with an INF ISIN) were then moved to NSE's share prices as
-- "BSE listings", but NSE's files have no funds: each sync read every file
-- for nothing and some funds were left with no price. They move to AMFI,
-- which publishes every scheme's NAV (to Yahoo if AMFI was turned off), and
-- get back the Yahoo prices the NSE move set aside. Funds whose provider the
-- user picked as something else are left alone.
CREATE TEMP TABLE yahoo_fund_codes AS
SELECT id
FROM assets
WHERE kind = 'INVESTMENT'
  AND quote_mode = 'MARKET'
  AND instrument_type = 'EQUITY'
  AND upper(trim(coalesce(instrument_symbol, '')))
      GLOB '0P[0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z]'
  AND upper(trim(coalesce(
        CASE WHEN json_valid(metadata) THEN json_extract(metadata, '$.identifiers.isin') END, '')))
      GLOB 'INF[0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z]'
  AND (CASE WHEN json_valid(provider_config) THEN json_type(provider_config) END) = 'object'
  AND upper(coalesce(json_extract(provider_config, '$.preferred_provider'), '')) = 'NSE_BHAVCOPY';

UPDATE assets
SET provider_config = CASE
        WHEN EXISTS (SELECT 1 FROM market_data_providers WHERE id = 'AMFI' AND enabled)
        THEN json_set(provider_config, '$.preferred_provider', 'AMFI')
        ELSE json_remove(provider_config, '$.preferred_provider')
    END,
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE id IN (SELECT id FROM yahoo_fund_codes);

INSERT OR IGNORE INTO quotes
SELECT * FROM quotes_yahoo_before_nse
WHERE asset_id IN (SELECT id FROM yahoo_fund_codes);

DELETE FROM quotes_yahoo_before_nse
WHERE asset_id IN (SELECT id FROM yahoo_fund_codes);

-- NSE's attempts left errors and its name on the sync state; an empty name
-- sends the next sync to the fund's provider for its whole history.
UPDATE quote_sync_state
SET data_source = '',
    error_count = 0,
    last_error = NULL,
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE asset_id IN (SELECT id FROM yahoo_fund_codes);

DROP TABLE yahoo_fund_codes;
