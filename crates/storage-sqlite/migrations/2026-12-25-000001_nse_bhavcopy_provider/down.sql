-- Shares that moved to NSE go back to Yahoo with the history they had.
UPDATE assets
SET provider_config = json_remove(provider_config, '$.preferred_provider'),
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE json_valid(provider_config)
  AND json_extract(provider_config, '$.preferred_provider') = 'NSE_BHAVCOPY';

DELETE FROM quotes WHERE source = 'NSE_BHAVCOPY';

CREATE TABLE IF NOT EXISTS quotes_yahoo_before_nse AS SELECT * FROM quotes WHERE 0;
INSERT OR IGNORE INTO quotes SELECT * FROM quotes_yahoo_before_nse;
DROP TABLE quotes_yahoo_before_nse;

UPDATE quote_sync_state
SET data_source = ''
WHERE data_source = 'NSE_BHAVCOPY';

DELETE FROM market_data_providers WHERE id = 'NSE_BHAVCOPY';
