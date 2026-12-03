ALTER TABLE gate_gateways
    DROP COLUMN IF EXISTS api_fallback_url,
    DROP COLUMN IF EXISTS access_client_id,
    DROP COLUMN IF EXISTS access_client_secret,
    DROP COLUMN IF EXISTS api_channel;
