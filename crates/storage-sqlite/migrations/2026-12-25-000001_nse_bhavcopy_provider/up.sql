-- NSE's daily price files (bhavcopy) price Indian shares and ETFs ahead of
-- Yahoo: official closing prices, found by ISIN, delisted shares included, and
-- not adjusted for bonuses, which this app records as buys at price 0.
INSERT OR IGNORE INTO market_data_providers (id, name, description, url, priority, enabled, logo_filename, last_synced_at, last_sync_status, last_sync_error)
VALUES
    ('NSE_BHAVCOPY', 'NSE (bhavcopy)', 'End-of-day prices of Indian shares and ETFs from the National Stock Exchange''s daily bhavcopy files, matched by ISIN, delisted shares included. Prices are as traded (not adjusted for splits or bonuses). No API key required. Falls back to the next provider when NSE has no price.', 'https://www.nseindia.com/all-reports', 0, TRUE, 'nse.svg', NULL, NULL, NULL);

-- Listed Indian shares that NSE can place: NSE listings, and BSE listings with
-- an ISIN. Shares whose provider is unset or Yahoo (which search sets on its
-- own) move over; another provider the user picked stays. Only shares still
-- synced move: a position closed a while ago is no longer synced, so it keeps
-- its Yahoo history. A config that is not a JSON object is left alone.
CREATE TEMP TABLE nse_bhavcopy_shares AS
SELECT id
FROM assets
WHERE kind = 'INVESTMENT'
  AND quote_mode = 'MARKET'
  AND instrument_type = 'EQUITY'
  AND (
        upper(trim(coalesce(instrument_exchange_mic, ''))) = 'XNSE'
     OR (
            upper(trim(coalesce(instrument_exchange_mic, ''))) = 'XBOM'
        AND upper(trim(coalesce(
                CASE WHEN json_valid(metadata) THEN json_extract(metadata, '$.identifiers.isin') END, '')))
                GLOB 'IN[EF][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z]'
        )
      )
  AND (
        provider_config IS NULL
     OR (CASE WHEN json_valid(provider_config) THEN json_type(provider_config) END) = 'object'
      )
  AND coalesce(upper(CASE WHEN json_valid(provider_config)
                          THEN json_extract(provider_config, '$.preferred_provider') END), 'YAHOO')
      = 'YAHOO'
  AND NOT EXISTS (
        SELECT 1 FROM quote_sync_state s
        WHERE s.asset_id = assets.id AND s.position_closed_date IS NOT NULL);

UPDATE assets
SET provider_config = json_set(coalesce(provider_config, '{}'), '$.preferred_provider', 'NSE_BHAVCOPY'),
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE id IN (SELECT id FROM nse_bhavcopy_shares);

-- Yahoo's history of these shares is adjusted for splits and bonuses, so it
-- would not line up with NSE's prices on the same days. It moves to a backup
-- table (down.sql puts it back) and the next sync fetches the whole history
-- from NSE (or Yahoo again where NSE has none). Manual and broker prices stay.
CREATE TABLE IF NOT EXISTS quotes_yahoo_before_nse AS SELECT * FROM quotes WHERE 0;
INSERT INTO quotes_yahoo_before_nse
SELECT * FROM quotes
WHERE asset_id IN (SELECT id FROM nse_bhavcopy_shares)
  AND upper(source) = 'YAHOO';

DELETE FROM quotes
WHERE asset_id IN (SELECT id FROM nse_bhavcopy_shares)
  AND upper(source) = 'YAHOO';

-- A sync state names the provider whose prices bound the next fetch; an empty
-- name sends the next sync to the asset's provider for its whole history.
UPDATE quote_sync_state
SET data_source = '',
    error_count = 0,
    last_error = NULL,
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE asset_id IN (SELECT id FROM nse_bhavcopy_shares);

DROP TABLE nse_bhavcopy_shares;

-- Delisted Indian shares the import kept as manual assets (no exchange, an
-- INE ISIN, no prices entered by hand) are priced from NSE's files too. A
-- manual share with hand-entered prices, such as an unlisted one, stays manual.
UPDATE assets
SET quote_mode = 'MARKET',
    provider_config = json_set(coalesce(provider_config, '{}'), '$.preferred_provider', 'NSE_BHAVCOPY'),
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE kind = 'INVESTMENT'
  AND quote_mode = 'MANUAL'
  AND instrument_type = 'EQUITY'
  AND upper(coalesce(quote_ccy, '')) = 'INR'
  AND (instrument_exchange_mic IS NULL OR trim(instrument_exchange_mic) = '')
  AND upper(trim(coalesce(
        CASE WHEN json_valid(metadata) THEN json_extract(metadata, '$.identifiers.isin') END,
        instrument_symbol, '')))
      GLOB 'INE[0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z]'
  AND (provider_config IS NULL
       OR (CASE WHEN json_valid(provider_config) THEN json_type(provider_config) END) = 'object')
  AND NOT EXISTS (SELECT 1 FROM quotes WHERE quotes.asset_id = assets.id);
