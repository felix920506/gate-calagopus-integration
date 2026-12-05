-- The HTTPS fallback channels (Cloudflare Tunnel, public HTTPS; STUDY D15,
-- D18) were removed: a gateway is reached over a tailnet or the LAN only.
ALTER TABLE gate_gateways
    DROP COLUMN IF EXISTS api_fallback_url,
    DROP COLUMN IF EXISTS access_client_id,
    DROP COLUMN IF EXISTS access_client_secret,
    DROP COLUMN IF EXISTS api_channel,
    DROP COLUMN IF EXISTS fallback_enabled;
