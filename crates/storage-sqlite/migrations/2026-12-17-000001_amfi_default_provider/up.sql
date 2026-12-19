-- AMFI is the default price source for unlisted Indian mutual funds, so it is
-- switched on, and funds that were left on Yahoo move over to it. A provider
-- that has synced, or has prices stored, was in use, so one that is off now was
-- turned off on purpose: it stays off and no fund moves to it.
UPDATE market_data_providers
SET enabled = TRUE
WHERE id = 'AMFI'
  AND last_synced_at IS NULL
  AND last_sync_status IS NULL
  AND NOT EXISTS (SELECT 1 FROM quotes WHERE quotes.source = 'AMFI');

-- An unlisted fund has an ISIN starting INF, in its symbol or its identifiers,
-- and no exchange; an INF ISIN is an Indian fund whatever its currency is set
-- to. Funds that name a provider other than Yahoo keep it, and so does any fund
-- that already has a price from Yahoo.
CREATE TEMP TABLE amfi_default_funds AS
SELECT id
FROM assets
WHERE EXISTS (SELECT 1 FROM market_data_providers WHERE id = 'AMFI' AND enabled)
  AND kind = 'INVESTMENT'
  AND quote_mode = 'MARKET'
  AND instrument_type = 'EQUITY'
  AND (instrument_exchange_mic IS NULL OR trim(instrument_exchange_mic) = '')
  AND (
        upper(trim(coalesce(instrument_symbol, '')))
            GLOB 'INF[0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z]'
     OR upper(trim(coalesce(
            CASE WHEN json_valid(metadata) THEN json_extract(metadata, '$.identifiers.isin') END, '')))
            GLOB 'INF[0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z][0-9A-Z]'
      )
  -- No provider, or Yahoo, which is where a fund lands when none was chosen.
  -- A config that is not a JSON object is left as it is.
  AND (
        provider_config IS NULL
     OR (CASE WHEN json_valid(provider_config) THEN json_type(provider_config) END) = 'object'
      )
  AND coalesce(upper(CASE WHEN json_valid(provider_config)
                          THEN json_extract(provider_config, '$.preferred_provider') END), 'YAHOO')
      = 'YAHOO'
  AND NOT EXISTS (
        SELECT 1 FROM quotes
        WHERE quotes.asset_id = assets.id AND quotes.source = 'YAHOO');

UPDATE assets
SET provider_config = json_set(coalesce(provider_config, '{}'), '$.preferred_provider', 'AMFI'),
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE id IN (SELECT id FROM amfi_default_funds);

-- A sync state names the provider it last used and wins over the asset's
-- choice; an empty name sends the next sync to the asset's provider.
UPDATE quote_sync_state
SET data_source = '',
    error_count = 0,
    last_error = NULL,
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE asset_id IN (SELECT id FROM amfi_default_funds)
  AND upper(data_source) IN ('', 'YAHOO');

DROP TABLE amfi_default_funds;
