-- The columns come back empty: the dropped fallback settings are not restored.
ALTER TABLE gate_gateways
    ADD COLUMN IF NOT EXISTS api_fallback_url varchar(255) NULL,
    ADD COLUMN IF NOT EXISTS access_client_id varchar(255) NULL,
    ADD COLUMN IF NOT EXISTS access_client_secret text NULL,
    ADD COLUMN IF NOT EXISTS api_channel varchar(8) NULL,
    ADD COLUMN IF NOT EXISTS fallback_enabled boolean NOT NULL DEFAULT true;
