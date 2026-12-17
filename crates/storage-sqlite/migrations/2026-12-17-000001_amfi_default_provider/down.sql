-- Funds moved to AMFI cannot be told from funds that chose it, so they stay.
-- Only the provider's default state goes back.
UPDATE market_data_providers SET enabled = FALSE WHERE id = 'AMFI';
