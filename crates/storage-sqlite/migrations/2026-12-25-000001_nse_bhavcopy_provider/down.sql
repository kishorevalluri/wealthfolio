CREATE TABLE IF NOT EXISTS nse_bhavcopy_from_manual (asset_id TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS quotes_yahoo_before_nse AS SELECT * FROM quotes WHERE 0;

-- Delisted shares that were manual go back to manual and keep their prices:
-- NSE's and the trade prices become manual prices.
UPDATE assets
SET quote_mode = 'MANUAL',
    provider_config = json_remove(provider_config, '$.preferred_provider'),
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE id IN (SELECT asset_id FROM nse_bhavcopy_from_manual)
  AND json_valid(provider_config)
  AND json_extract(provider_config, '$.preferred_provider') = 'NSE_BHAVCOPY';

UPDATE OR IGNORE quotes
SET source = 'MANUAL',
    id = asset_id || '_' || day || '_MANUAL'
WHERE asset_id IN (SELECT asset_id FROM nse_bhavcopy_from_manual)
  AND upper(source) = 'BROKER';
UPDATE OR IGNORE quotes
SET source = 'MANUAL',
    id = asset_id || '_' || day || '_MANUAL'
WHERE asset_id IN (SELECT asset_id FROM nse_bhavcopy_from_manual)
  AND source = 'NSE_BHAVCOPY';

UPDATE quote_sync_state
SET data_source = ''
WHERE asset_id IN (SELECT asset_id FROM nse_bhavcopy_from_manual);

DROP TABLE nse_bhavcopy_from_manual;

-- Shares that moved to NSE go back to Yahoo with the history they had.
UPDATE assets
SET provider_config = json_remove(provider_config, '$.preferred_provider'),
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE json_valid(provider_config)
  AND json_extract(provider_config, '$.preferred_provider') = 'NSE_BHAVCOPY';

DELETE FROM quotes WHERE source = 'NSE_BHAVCOPY';

-- Foreign keys are off during migrations: skip shares deleted since.
INSERT OR IGNORE INTO quotes
SELECT * FROM quotes_yahoo_before_nse
WHERE asset_id IN (SELECT id FROM assets);
DROP TABLE quotes_yahoo_before_nse;

UPDATE quote_sync_state
SET data_source = ''
WHERE data_source = 'NSE_BHAVCOPY';

DELETE FROM market_data_providers WHERE id = 'NSE_BHAVCOPY';
