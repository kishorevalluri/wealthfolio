CREATE TABLE IF NOT EXISTS nps_trust_from_manual (asset_id TEXT PRIMARY KEY);

-- Schemes that were manual go back to manual and keep their prices: NPS
-- Trust's NAVs and the trade prices become manual prices.
UPDATE assets
SET quote_mode = 'MANUAL',
    provider_config = json_remove(provider_config, '$.preferred_provider'),
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE id IN (SELECT asset_id FROM nps_trust_from_manual)
  AND json_valid(provider_config)
  AND json_extract(provider_config, '$.preferred_provider') = 'NPS_TRUST';

UPDATE OR IGNORE quotes
SET source = 'MANUAL',
    id = asset_id || '_' || day || '_MANUAL'
WHERE asset_id IN (SELECT asset_id FROM nps_trust_from_manual)
  AND upper(source) = 'BROKER';
UPDATE OR IGNORE quotes
SET source = 'MANUAL',
    id = asset_id || '_' || day || '_MANUAL'
WHERE asset_id IN (SELECT asset_id FROM nps_trust_from_manual)
  AND source = 'NPS_TRUST';

UPDATE quote_sync_state
SET data_source = ''
WHERE asset_id IN (SELECT asset_id FROM nps_trust_from_manual);

DROP TABLE nps_trust_from_manual;

-- Schemes imported straight onto NPS Trust go back to manual pricing.
UPDATE assets
SET quote_mode = 'MANUAL',
    provider_config = json_remove(provider_config, '$.preferred_provider'),
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE json_valid(provider_config)
  AND json_extract(provider_config, '$.preferred_provider') = 'NPS_TRUST';

UPDATE OR IGNORE quotes
SET source = 'MANUAL',
    id = asset_id || '_' || day || '_MANUAL'
WHERE source = 'NPS_TRUST';
DELETE FROM quotes WHERE source = 'NPS_TRUST';

UPDATE quote_sync_state
SET data_source = ''
WHERE data_source = 'NPS_TRUST';

DELETE FROM market_data_providers WHERE id = 'NPS_TRUST';
