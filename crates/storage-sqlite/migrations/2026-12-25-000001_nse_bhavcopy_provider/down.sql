-- Shares that moved to NSE go back to Yahoo, which refetches their history.
UPDATE assets
SET provider_config = json_remove(provider_config, '$.preferred_provider'),
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE json_valid(provider_config)
  AND json_extract(provider_config, '$.preferred_provider') = 'NSE_BHAVCOPY';

DELETE FROM quotes WHERE source = 'NSE_BHAVCOPY';

UPDATE quote_sync_state
SET data_source = ''
WHERE data_source = 'NSE_BHAVCOPY';

DELETE FROM market_data_providers WHERE id = 'NSE_BHAVCOPY';
