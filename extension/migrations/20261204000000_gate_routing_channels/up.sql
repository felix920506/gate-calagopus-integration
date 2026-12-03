-- Control channels (STUDY D15): the primary API URL (normally on the
-- tailnet), an optional HTTPS fallback, an optional Cloudflare Access service
-- token sent only to the fallback, and which channel answered last.
ALTER TABLE gate_gateways
    ADD COLUMN IF NOT EXISTS api_fallback_url varchar(255) NULL,
    ADD COLUMN IF NOT EXISTS access_client_id varchar(255) NULL,
    ADD COLUMN IF NOT EXISTS access_client_secret text NULL,  -- encrypted with the panel key (base64)
    ADD COLUMN IF NOT EXISTS api_channel varchar(8) NULL;     -- primary | fallback
